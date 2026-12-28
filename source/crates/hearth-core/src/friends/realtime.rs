//! Клиент Supabase Realtime: один приватный канал `user:<id>`, только приём.
//!
//! Протокол Phoenix (vsn 1.0.0, JSON): вход в канал `phx_join` с ключом доступа,
//! сердцебиение `heartbeat` каждые 25 секунд, свежий ключ доступа — сообщением
//! `access_token`. Любая неувязка (нет ответа на сердцебиение, канал закрыт, ключ
//! отвергнут, обрыв сокета) — переподключение с нарастающей паузой. Первый вход
//! после настройки проекта бывает `Unauthorized` и проходит со второго раза, так что
//! ошибка входа — тоже повод повторить, а не сдаться.

use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;

const HEARTBEAT: Duration = Duration::from_secs(25);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const JOIN_TIMEOUT: Duration = Duration::from_secs(10);
/// Как часто проверять, не сменился ли ключ доступа.
const TOKEN_CHECK: Duration = Duration::from_secs(30);
/// Соединение, прожившее столько, сбрасывает паузу переподключения.
const STABLE: Duration = Duration::from_secs(60);

/// Что нужно каналу от владельца: ключ доступа и куда девать события.
pub(crate) trait Host: Send + Sync {
    fn token(&self) -> impl std::future::Future<Output = crate::Result<String>> + Send;
    /// Вошли в канал (в том числе после переподключения): пора перечитать данные.
    fn joined(&self) -> impl std::future::Future<Output = ()> + Send;
    fn left(&self);
    fn event(&self, name: &str, payload: Value) -> impl std::future::Future<Output = ()> + Send;
}

/// Почему соединение закончилось.
#[derive(Debug, PartialEq)]
pub(crate) enum End {
    /// Попросили остановиться (выход, удаление аккаунта, `reconnect`).
    Stopped,
    /// Обрыв или отказ: подождать и подключиться снова.
    Retry(String),
    /// Аккаунта больше нет: ждать нового входа.
    SignedOut,
}

pub(crate) fn socket_url(project_url: &str, api_key: &str) -> String {
    let base = project_url.replacen("https://", "wss://", 1).replacen("http://", "ws://", 1);
    format!("{base}/realtime/v1/websocket?apikey={api_key}&vsn=1.0.0")
}

pub(crate) fn topic(user_id: &str) -> String {
    format!("realtime:user:{user_id}")
}

fn join_message(topic: &str, token: &str, r: &str) -> String {
    json!({
        "topic": topic,
        "event": "phx_join",
        "payload": {
            "config": {
                "broadcast": { "ack": false, "self": false },
                "presence": { "enabled": false, "key": "" },
                "postgres_changes": [],
                "private": true
            },
            "access_token": token
        },
        "ref": r,
        "join_ref": r
    })
    .to_string()
}

fn heartbeat_message(r: &str) -> String {
    json!({ "topic": "phoenix", "event": "heartbeat", "payload": {}, "ref": r }).to_string()
}

fn token_message(topic: &str, token: &str, r: &str, join_ref: &str) -> String {
    json!({ "topic": topic, "event": "access_token", "payload": { "access_token": token }, "ref": r, "join_ref": join_ref })
        .to_string()
}

fn leave_message(topic: &str, r: &str, join_ref: &str) -> String {
    json!({ "topic": topic, "event": "phx_leave", "payload": {}, "ref": r, "join_ref": join_ref }).to_string()
}

/// Разобранное входящее сообщение.
#[derive(Debug, PartialEq)]
pub(crate) enum Frame {
    /// Ответ на наш запрос с номером `r`.
    Reply { r: String, ok: bool, reason: String },
    /// Событие из базы: имя и данные.
    Broadcast { event: String, payload: Value },
    /// Сервер закрыл канал или сообщил об ошибке в нём (например, истёк ключ).
    ChannelDown(String),
    Ignore,
}

pub(crate) fn parse_frame(text: &str, our_topic: &str) -> Frame {
    let Ok(v) = serde_json::from_str::<Value>(text) else {
        return Frame::Ignore;
    };
    let event = v.get("event").and_then(Value::as_str).unwrap_or("");
    let topic = v.get("topic").and_then(Value::as_str).unwrap_or("");
    let payload = v.get("payload").cloned().unwrap_or(Value::Null);
    match event {
        "phx_reply" => {
            let r = match v.get("ref") {
                Some(Value::String(s)) => s.clone(),
                Some(Value::Number(n)) => n.to_string(),
                _ => return Frame::Ignore,
            };
            let ok = payload.get("status").and_then(Value::as_str) == Some("ok");
            let reason = payload
                .get("response")
                .and_then(|r| r.get("reason").or_else(|| r.get("message")))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            Frame::Reply { r, ok, reason }
        }
        _ if topic != our_topic => Frame::Ignore,
        "broadcast" => {
            let name = payload.get("event").and_then(Value::as_str).unwrap_or("").to_string();
            if name.is_empty() {
                return Frame::Ignore;
            }
            let data = payload.get("payload").cloned().unwrap_or(Value::Null);
            Frame::Broadcast { event: name, payload: data }
        }
        "phx_close" => Frame::ChannelDown("канал закрыт сервером".into()),
        "phx_error" => Frame::ChannelDown("ошибка канала".into()),
        "system" => {
            if payload.get("status").and_then(Value::as_str) == Some("error") {
                let msg = payload.get("message").and_then(Value::as_str).unwrap_or("ошибка канала");
                Frame::ChannelDown(msg.to_string())
            } else {
                Frame::Ignore
            }
        }
        _ => Frame::Ignore,
    }
}

/// Пауза перед попыткой номер `attempt` (с нуля): 1, 2, 5, 10, 20, 30, 30… секунд,
/// плюс до секунды случайно, чтобы все лаунчеры не ломились разом после сбоя.
pub(crate) fn backoff(attempt: u32) -> Duration {
    const STEPS: [u64; 6] = [1, 2, 5, 10, 20, 30];
    let base = STEPS[(attempt as usize).min(STEPS.len() - 1)];
    let jitter = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_millis() as u64)
        .unwrap_or(0);
    Duration::from_secs(base) + Duration::from_millis(jitter)
}

/// Держит канал, пока `stop` не скажет `true`; переподключается сам.
/// Возвращается, когда попросили остановиться или аккаунта больше нет.
pub(crate) async fn run<H: Host>(
    host: &H,
    url: &str,
    user_id: &str,
    stop: &mut tokio::sync::watch::Receiver<bool>,
) -> End {
    let mut attempt = 0u32;
    loop {
        if *stop.borrow() {
            return End::Stopped;
        }
        let started = Instant::now();
        let end = session(host, url, user_id, stop).await;
        host.left();
        match end {
            End::Retry(why) => {
                if started.elapsed() >= STABLE {
                    attempt = 0;
                }
                let pause = backoff(attempt);
                attempt = attempt.saturating_add(1);
                if attempt <= 2 {
                    tracing::info!("Realtime: {why}; повтор через {} с", pause.as_secs());
                } else {
                    tracing::debug!("Realtime: {why}; повтор через {} с", pause.as_secs());
                }
                tokio::select! {
                    _ = tokio::time::sleep(pause) => {}
                    _ = stop.changed() => {}
                }
            }
            other => return other,
        }
    }
}

/// Одно соединение: подключиться, войти в канал, принимать события до обрыва.
async fn session<H: Host>(host: &H, url: &str, user_id: &str, stop: &mut tokio::sync::watch::Receiver<bool>) -> End {
    let token = match host.token().await {
        Ok(t) => t,
        Err(crate::Error::FriendsSignedOut) => return End::SignedOut,
        Err(e) => return End::Retry(format!("нет ключа доступа: {e}")),
    };
    let ws = match tokio::time::timeout(CONNECT_TIMEOUT, tokio_tungstenite::connect_async(url)).await {
        Ok(Ok((ws, _))) => ws,
        Ok(Err(e)) => return End::Retry(format!("не удалось подключиться: {e}")),
        Err(_) => return End::Retry("подключение не ответило вовремя".into()),
    };
    let (mut tx, mut rx) = ws.split();
    let topic = topic(user_id);
    let mut next_ref = 1u64;
    let mut new_ref = || {
        next_ref += 1;
        next_ref.to_string()
    };

    // ── вход в канал ──
    let join_ref = new_ref();
    if let Err(e) = tx.send(Message::text(join_message(&topic, &token, &join_ref))).await {
        return End::Retry(format!("обрыв при входе в канал: {e}"));
    }
    let joined = tokio::time::timeout(JOIN_TIMEOUT, async {
        while let Some(msg) = rx.next().await {
            let text = match msg {
                Ok(Message::Text(t)) => t,
                Ok(Message::Close(_)) => return Err("сокет закрыт".to_string()),
                Ok(_) => continue,
                Err(e) => return Err(format!("обрыв: {e}")),
            };
            if let Frame::Reply { r, ok, reason } = parse_frame(&text, &topic) {
                if r == join_ref {
                    return if ok { Ok(()) } else { Err(format!("канал не пустил: {reason}")) };
                }
            }
        }
        Err("сокет закрыт".to_string())
    })
    .await;
    match joined {
        Ok(Ok(())) => {}
        Ok(Err(why)) => return End::Retry(why),
        Err(_) => return End::Retry("канал не ответил на вход".into()),
    }
    tracing::info!("Realtime: канал друзей подключён");
    host.joined().await;

    // ── приём ──
    let mut sent_token = token;
    let mut heartbeat = tokio::time::interval_at(tokio::time::Instant::now() + HEARTBEAT, HEARTBEAT);
    let mut token_check = tokio::time::interval_at(tokio::time::Instant::now() + TOKEN_CHECK, TOKEN_CHECK);
    let mut pending_heartbeat: Option<String> = None;
    loop {
        tokio::select! {
            msg = rx.next() => {
                let text = match msg {
                    Some(Ok(Message::Text(t))) => t,
                    Some(Ok(Message::Close(_))) | None => return End::Retry("сокет закрыт".into()),
                    Some(Ok(_)) => continue,
                    Some(Err(e)) => return End::Retry(format!("обрыв: {e}")),
                };
                match parse_frame(&text, &topic) {
                    Frame::Reply { r, ok, reason } => {
                        if pending_heartbeat.as_deref() == Some(r.as_str()) {
                            pending_heartbeat = None;
                        } else if !ok && !reason.is_empty() {
                            tracing::debug!("Realtime: отказ на запрос {r}: {reason}");
                        }
                    }
                    Frame::Broadcast { event, payload } => host.event(&event, payload).await,
                    Frame::ChannelDown(why) => return End::Retry(why),
                    Frame::Ignore => {}
                }
            }
            _ = heartbeat.tick() => {
                if pending_heartbeat.is_some() {
                    return End::Retry("сервер не ответил на сердцебиение".into());
                }
                let r = new_ref();
                if let Err(e) = tx.send(Message::text(heartbeat_message(&r))).await {
                    return End::Retry(format!("обрыв: {e}"));
                }
                pending_heartbeat = Some(r);
            }
            _ = token_check.tick() => {
                match host.token().await {
                    Ok(t) if t != sent_token => {
                        let r = new_ref();
                        if let Err(e) = tx.send(Message::text(token_message(&topic, &t, &r, &join_ref))).await {
                            return End::Retry(format!("обрыв: {e}"));
                        }
                        sent_token = t;
                    }
                    Ok(_) => {}
                    Err(crate::Error::FriendsSignedOut) => {
                        let _ = tx.send(Message::text(leave_message(&topic, &new_ref(), &join_ref))).await;
                        let _ = tx.close().await;
                        return End::SignedOut;
                    }
                    // Сеть: старый ключ ещё жив, сервер сам закроет канал, если он истечёт.
                    Err(e) => tracing::debug!("Realtime: не удалось обновить ключ: {e}"),
                }
            }
            _ = stop.changed() => {
                let _ = tx.send(Message::text(leave_message(&topic, &new_ref(), &join_ref))).await;
                let _ = tx.close().await;
                return End::Stopped;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const T: &str = "realtime:user:0b9c1f43-2f7e-4d0a-9a1e-3c5b8f6d7e21";

    #[test]
    fn url_and_topic() {
        assert_eq!(
            socket_url("https://abc.supabase.co", "sb_publishable_x"),
            "wss://abc.supabase.co/realtime/v1/websocket?apikey=sb_publishable_x&vsn=1.0.0"
        );
        assert_eq!(topic("0b9c1f43-2f7e-4d0a-9a1e-3c5b8f6d7e21"), T);
    }

    #[test]
    fn join_is_private_with_token() {
        let v: Value = serde_json::from_str(&join_message(T, "jwt", "2")).unwrap();
        assert_eq!(v["event"], "phx_join");
        assert_eq!(v["payload"]["config"]["private"], true);
        assert_eq!(v["payload"]["access_token"], "jwt");
        assert_eq!(v["ref"], "2");
        assert_eq!(v["join_ref"], "2");
    }

    #[test]
    fn replies() {
        let ok = r#"{"event":"phx_reply","payload":{"response":{"postgres_changes":[]},"status":"ok"},"ref":"2","topic":"realtime:user:x"}"#;
        assert_eq!(parse_frame(ok, T), Frame::Reply { r: "2".into(), ok: true, reason: String::new() });
        let err = r#"{"event":"phx_reply","payload":{"response":{"reason":"Unauthorized: You do not have permissions to read from this Channel topic: user:x"},"status":"error"},"ref":"2","topic":"realtime:user:x"}"#;
        match parse_frame(err, T) {
            Frame::Reply { ok: false, reason, .. } => assert!(reason.starts_with("Unauthorized")),
            f => panic!("{f:?}"),
        }
        // ответ на сердцебиение приходит в топик phoenix
        let hb = r#"{"event":"phx_reply","payload":{"response":{},"status":"ok"},"ref":"7","topic":"phoenix"}"#;
        assert_eq!(parse_frame(hb, T), Frame::Reply { r: "7".into(), ok: true, reason: String::new() });
    }

    #[test]
    fn broadcasts_only_from_our_topic() {
        let msg = format!(
            r#"{{"event":"broadcast","payload":{{"event":"status","payload":{{"user_id":"a","online":true}},"type":"broadcast","meta":{{"id":"m"}}}},"ref":null,"topic":"{T}"}}"#
        );
        match parse_frame(&msg, T) {
            Frame::Broadcast { event, payload } => {
                assert_eq!(event, "status");
                assert_eq!(payload["online"], true);
            }
            f => panic!("{f:?}"),
        }
        let other = msg.replace(T, "realtime:user:someone-else");
        assert_eq!(parse_frame(&other, T), Frame::Ignore);
    }

    #[test]
    fn channel_down() {
        let sys = format!(
            r#"{{"event":"system","payload":{{"channel":"user:x","extension":"system","message":"Token has expired 3 seconds ago","status":"error"}},"ref":null,"topic":"{T}"}}"#
        );
        assert!(matches!(parse_frame(&sys, T), Frame::ChannelDown(m) if m.contains("expired")));
        let ok = sys.replace(r#""status":"error""#, r#""status":"ok""#);
        assert_eq!(parse_frame(&ok, T), Frame::Ignore);
        let close = format!(r#"{{"event":"phx_close","payload":{{}},"ref":"2","topic":"{T}"}}"#);
        assert!(matches!(parse_frame(&close, T), Frame::ChannelDown(_)));
        assert_eq!(parse_frame("not json", T), Frame::Ignore);
    }

    #[test]
    fn backoff_grows_and_caps() {
        assert_eq!(backoff(0).as_secs(), 1);
        assert_eq!(backoff(2).as_secs(), 5);
        assert_eq!(backoff(5).as_secs(), 30);
        assert_eq!(backoff(50).as_secs(), 30);
        assert!(backoff(0) < Duration::from_secs(2));
    }
}

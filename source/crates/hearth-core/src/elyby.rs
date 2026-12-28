//! Аккаунт Ely.by: вход по логину и паролю (официальный authserver Ely.by),
//! продление и проверка ключа входа, запуск игры через authlib-injector.
//!
//! Пароль никуда не сохраняется: после входа остаётся только ключ входа
//! (`accessToken` + `clientToken`), его хранит приложение (диспетчер учётных
//! данных Windows). authlib-injector подменяет в игре сервер аккаунтов Mojang
//! на Ely.by: так игра показывает скин аккаунта, а серверы с Ely.by пускают
//! игрока под его ником.

use std::path::PathBuf;
use std::time::Duration;

use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::account::{Account, AccountKind};
use crate::error::{Error, Result};
use crate::net::Checksum;
use crate::Launcher;

const AUTHSERVER: &str = "https://authserver.ely.by";
/// Адрес Ely.by для authlib-injector (то же, что сокращение `ely.by`).
const YGGDRASIL_API: &str = "https://account.ely.by/api/authlib-injector";
/// Сессионный сервер Ely.by (старый `sessionserver.ely.by/session/...` отвечает 404).
const SESSION_JOIN: &str = "https://account.ely.by/api/minecraft/session/join";
const AUTHLIB_LATEST: &str = "https://authlib-injector.yushi.moe/artifact/latest.json";

/// Вход в Ely.by. Хранится приложением; пароля здесь нет.
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ElySession {
    pub access_token: String,
    pub client_token: String,
    /// UUID без дефисов.
    pub uuid: String,
    pub name: String,
}

impl ElySession {
    pub fn account(&self) -> Account {
        Account {
            kind: AccountKind::ElyBy,
            name: self.name.clone(),
            uuid: self.uuid.clone(),
            access_token: self.access_token.clone(),
            xuid: None,
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AuthResponse {
    access_token: String,
    client_token: String,
    selected_profile: Option<Profile>,
}

#[derive(Deserialize)]
struct Profile {
    id: String,
    name: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AuthError {
    #[serde(default)]
    error_message: String,
}

/// Человеческое сообщение вместо ответа authserver.
fn auth_error(message: &str, with_code: bool) -> Error {
    if message.contains("two factor") {
        return Error::TwoFactorRequired;
    }
    if message.contains("Invalid credentials") {
        let what = if with_code { "логин, пароль или код" } else { "логин или пароль" };
        return Error::InvalidInput(format!("Неверный {what}"));
    }
    if message.contains("suspended") || message.contains("banned") {
        return Error::InvalidInput("Аккаунт Ely.by заблокирован".into());
    }
    if message.contains("Token") || message.contains("token") {
        return Error::LoginExpired;
    }
    Error::Api { service: "Ely.by".into(), status: 401, message: message.to_string() }
}

/// Что именно ответил Ely.by. Сбой на его стороне и чужая страница (Cloudflare,
/// заглушка провайдера) — не отказ: по ним нельзя забывать вход.
fn refusal(status: u16, body: &str) -> Result<String> {
    if !(status == 429 || status >= 500) {
        if let Ok(e) = serde_json::from_str::<AuthError>(body) {
            return Ok(e.error_message);
        }
    }
    Err(Error::Network(format!("Ely.by временно не отвечает (код {status})")))
}

impl Launcher {
    async fn ely_post(&self, path: &str, body: serde_json::Value) -> Result<Option<String>> {
        let resp = self
            .http
            .client()
            .post(format!("{AUTHSERVER}{path}"))
            .json(&body)
            .timeout(Duration::from_secs(20))
            .send()
            .await?;
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        if status.is_success() {
            return Ok(Some(text));
        }
        let message = refusal(status.as_u16(), &text)?;
        Err(auth_error(&message, body.get("password").and_then(|p| p.as_str()).is_some_and(|p| p.contains(':'))))
    }

    /// Вход по логину (или почте) и паролю. `code` — код двухфакторной проверки,
    /// если Ely.by его попросил ([`Error::TwoFactorRequired`]).
    pub async fn ely_login(&self, login: &str, password: &str, code: Option<&str>) -> Result<ElySession> {
        let password = match code.map(str::trim).filter(|c| !c.is_empty()) {
            Some(c) => format!("{password}:{c}"),
            None => password.to_string(),
        };
        let client_token = random_token();
        let text = self
            .ely_post(
                "/auth/authenticate",
                json!({ "username": login.trim(), "password": password, "clientToken": client_token, "requestUser": true }),
            )
            .await?
            .unwrap_or_default();
        session_from(&text)
    }

    /// Продлевает ключ входа. [`Error::LoginExpired`] — нужно войти заново.
    pub async fn ely_refresh(&self, s: &ElySession) -> Result<ElySession> {
        let text = self
            .ely_post(
                "/auth/refresh",
                json!({ "accessToken": s.access_token, "clientToken": s.client_token, "requestUser": true }),
            )
            .await
            .map_err(|e| if e.is_unavailable() { e } else { Error::LoginExpired })?
            .unwrap_or_default();
        let mut next = session_from(&text)?;
        // В ответе на refresh профиль может не прийти: берём прежний.
        if next.uuid.is_empty() {
            next.uuid = s.uuid.clone();
            next.name = s.name.clone();
        }
        Ok(next)
    }

    /// Готовит вход перед запуском: действующий ключ возвращает как есть,
    /// просроченный продлевает. Без интернета отдаёт прежний (одиночная игра
    /// работает и так).
    pub async fn ely_ready(&self, s: &ElySession) -> Result<ElySession> {
        match self.ely_post("/auth/validate", json!({ "accessToken": s.access_token })).await {
            Ok(_) => Ok(s.clone()),
            Err(e) if e.is_unavailable() => {
                tracing::warn!("Ely.by недоступен ({e}), запускаю с прежним ключом");
                Ok(s.clone())
            }
            Err(_) => match self.ely_refresh(s).await {
                Err(e) if e.is_unavailable() => {
                    tracing::warn!("Ely.by недоступен ({e}), запускаю с прежним ключом");
                    Ok(s.clone())
                }
                other => other,
            },
        }
    }

    /// Вход «на сервер» `server_id` через сессионный сервер Ely.by, как это делает игра.
    /// Так база «Друзей» убеждается, что аккаунт Ely.by наш: она сама спрашивает у Ely.by
    /// `hasJoined` с этим `server_id`. Ключ входа никуда, кроме Ely.by, не уходит.
    pub async fn ely_join(&self, s: &ElySession, server_id: &str) -> Result<()> {
        let resp = self
            .http
            .client()
            .post(SESSION_JOIN)
            .json(&json!({ "accessToken": s.access_token, "selectedProfile": s.uuid, "serverId": server_id }))
            .timeout(Duration::from_secs(20))
            .send()
            .await?;
        let status = resp.status();
        if status.is_success() {
            return Ok(());
        }
        let text = resp.text().await.unwrap_or_default();
        let message = refusal(status.as_u16(), &text)?;
        if status.as_u16() == 401 || status.as_u16() == 403 {
            tracing::warn!("Ely.by join: {message}");
            return Err(Error::LoginExpired);
        }
        Err(Error::Api { service: "Ely.by".into(), status: status.as_u16(), message })
    }

    /// Выход: ключ перестаёт действовать на стороне Ely.by.
    pub async fn ely_logout(&self, s: &ElySession) {
        let body = json!({ "accessToken": s.access_token, "clientToken": s.client_token });
        if let Err(e) = self.ely_post("/auth/invalidate", body).await {
            tracing::warn!("Не удалось отозвать ключ Ely.by: {e}");
        }
    }

    /// Аргументы JVM для запуска через Ely.by: authlib-injector и заранее
    /// сохранённые данные сервера (без них игра без интернета не стартует).
    pub async fn ely_jvm_args(&self) -> Result<Vec<String>> {
        let jar = self.ensure_authlib_injector().await?;
        let meta = self
            .http
            .get_text_cached("Ely.by", YGGDRASIL_API, "ely-authlib-injector.json", Duration::from_secs(24 * 60 * 60))
            .await?;
        let prefetched = base64::engine::general_purpose::STANDARD.encode(meta.as_bytes());
        Ok(vec![
            format!("-javaagent:{}={YGGDRASIL_API}", jar.display()),
            format!("-Dauthlibinjector.yggdrasil.prefetched={prefetched}"),
        ])
    }

    /// authlib-injector: последняя версия, а без интернета — уже скачанная.
    async fn ensure_authlib_injector(&self) -> Result<PathBuf> {
        #[derive(Deserialize)]
        struct Latest {
            version: String,
            download_url: String,
            checksums: Checksums,
        }
        #[derive(Deserialize)]
        struct Checksums {
            sha256: String,
        }
        let dir = self.paths.root().join("authlib-injector");
        let latest: Result<Latest> = self
            .http
            .get_json_cached("authlib-injector", AUTHLIB_LATEST, "authlib-injector.json", Some(Duration::from_secs(24 * 60 * 60)))
            .await;
        let found = match latest {
            Ok(l) => {
                let jar = dir.join(format!("authlib-injector-{}.jar", l.version));
                let sum = Checksum::Sha256(l.checksums.sha256.clone());
                match jar.is_file() {
                    true => Ok(jar),
                    false => self.http.download(&l.download_url, &jar, Some(&sum), |_, _| {}).await.map(|()| jar),
                }
            }
            Err(e) => Err(e),
        };
        match found {
            Err(e) if e.is_unavailable() => std::fs::read_dir(&dir)
                .ok()
                .and_then(|it| it.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "jar")).max())
                .ok_or(e),
            other => other,
        }
    }
}

fn session_from(text: &str) -> Result<ElySession> {
    let r: AuthResponse = serde_json::from_str(text).map_err(|e| Error::Parse {
        service: "Ely.by".into(),
        message: e.to_string(),
    })?;
    let (uuid, name) = r.selected_profile.map(|p| (p.id.replace('-', ""), p.name)).unwrap_or_default();
    Ok(ElySession { access_token: r.access_token, client_token: r.client_token, uuid, name })
}

/// Случайный clientToken: по нему Ely.by отличает этот компьютер.
fn random_token() -> String {
    use sha2::{Digest, Sha256};
    let seed = format!(
        "{:?}{:?}{}",
        std::time::SystemTime::now(),
        std::thread::current().id(),
        std::process::id()
    );
    hex::encode(&Sha256::digest(seed.as_bytes())[..16])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Скачивает authlib-injector и данные Ely.by во временную папку.
    /// Нужен интернет: `cargo test -p hearth-core -- --ignored ely`.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore]
    async fn ely_jvm_args_download() {
        let root = std::env::temp_dir().join(format!("hearth-ely-test-{}", std::process::id()));
        let launcher = Launcher::new(crate::Paths::new(root.clone())).unwrap();
        let args = launcher.ely_jvm_args().await.unwrap();
        assert!(args[0].starts_with("-javaagent:") && args[0].ends_with("=https://account.ely.by/api/authlib-injector"));
        let jar = args[0].trim_start_matches("-javaagent:").split("=https").next().unwrap().to_string();
        assert!(std::path::Path::new(&jar).is_file(), "jar скачан: {jar}");
        let b64 = args[1].trim_start_matches("-Dauthlibinjector.yggdrasil.prefetched=");
        let meta = String::from_utf8(base64::engine::general_purpose::STANDARD.decode(b64).unwrap()).unwrap();
        assert!(meta.contains("Ely.by"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn auth_errors_are_human() {
        assert!(matches!(auth_error("Account protected with two factor auth.", false), Error::TwoFactorRequired));
        assert!(auth_error("Invalid credentials. Invalid email or password.", false).to_string().contains("логин или пароль"));
        assert!(auth_error("Invalid credentials. Invalid email or password.", true).to_string().contains("код"));
        assert!(matches!(auth_error("Token expired.", false), Error::LoginExpired));
    }

    #[test]
    fn outage_is_not_a_refusal() {
        assert_eq!(refusal(401, r#"{"error":"ForbiddenOperationException","errorMessage":"Token expired."}"#).unwrap(), "Token expired.");
        for (status, body) in [(503, "{}"), (429, r#"{"errorMessage":"x"}"#), (403, "<html>Just a moment...</html>")] {
            assert!(refusal(status, body).unwrap_err().is_unavailable(), "{status}");
        }
    }

    #[test]
    fn parses_authenticate_response() {
        let s = session_from(
            r#"{"accessToken":"a.b.c","clientToken":"ct","selectedProfile":{"id":"ffc8fdc95824509e8a57c99b940fb996","name":"ErickSkrauch"}}"#,
        )
        .unwrap();
        assert_eq!(s.name, "ErickSkrauch");
        assert_eq!(s.uuid, "ffc8fdc95824509e8a57c99b940fb996");
        assert_eq!(s.account().user_type(), "mojang");
    }
}

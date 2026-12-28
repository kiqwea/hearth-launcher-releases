//! Supabase: анонимный вход, обновление ключа доступа, вызовы функций и чтение таблиц.
//!
//! Сессия — это пара «ключ доступа (JWT на час) + ключ обновления». Хранится только
//! ключ обновления и id пользователя ([`StoredSession`]), ключ доступа живёт в памяти.
//!
//! Ключ обновления одноразовый: Supabase выдаёт новый при каждом обновлении, а старый
//! через 10 секунд становится недействительным; повторное использование старого после
//! этого отзывает всю сессию (аккаунт без пароля пропал бы навсегда). Поэтому:
//! обновляет один вызов за раз (замок), новый ключ сохраняется сразу, а при обрыве
//! связи повтор идёт с тем же ключом в пределах этих 10 секунд.

use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::{Error, Result};

/// Проект Supabase. Ключ публичный по замыслу: вся защита — правила в базе.
pub const URL: &str = "https://wctavwzowoalqqqgjyns.supabase.co";
pub const KEY: &str = "sb_publishable_ncdRCQos5ujxZySVnz2rXQ_8eSqkKm8";

/// Ключ доступа обновляем заранее, за столько до конца его жизни.
const REFRESH_MARGIN: Duration = Duration::from_secs(5 * 60);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
const RETRY_PAUSE: Duration = Duration::from_secs(5);

/// Что лежит в хранилище (диспетчер учётных данных Windows, связка ключей на Mac).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct StoredSession {
    pub user_id: String,
    pub refresh_token: String,
}

/// Где хранится сессия. Приложение даёт свою реализацию (keyring), тесты — в памяти.
pub trait SessionStore: Send + Sync {
    fn load(&self) -> Option<StoredSession>;
    fn save(&self, session: &StoredSession) -> Result<()>;
    fn clear(&self);
    /// Можно ли заводить новый аккаунт. Ошибка — хранилище не читается: прежний
    /// вход может лежать там, и новый стёр бы его навсегда.
    fn check(&self) -> Result<()> {
        Ok(())
    }
}

/// Хранилище в памяти: для тестов и примеров.
#[derive(Default)]
pub struct MemoryStore(std::sync::Mutex<Option<StoredSession>>);

impl SessionStore for MemoryStore {
    fn load(&self) -> Option<StoredSession> {
        self.0.lock().unwrap().clone()
    }
    fn save(&self, session: &StoredSession) -> Result<()> {
        *self.0.lock().unwrap() = Some(session.clone());
        Ok(())
    }
    fn clear(&self) {
        *self.0.lock().unwrap() = None;
    }
}

struct Live {
    user_id: String,
    refresh_token: String,
    /// Пусто, пока ключ доступа не получен (после запуска лаунчера).
    access_token: String,
    valid_until: Instant,
    /// После неудачного обновления ключа до этого момента сразу отвечаем «нет
    /// связи»: иначе запросы ждали бы друг друга по 20 секунд каждый.
    retry_at: Option<Instant>,
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
    refresh_token: String,
    expires_in: u64,
    user: TokenUser,
}

#[derive(Deserialize)]
struct TokenUser {
    id: String,
}

/// Отказ при обновлении ключа.
enum RefreshFail {
    /// Сессия отозвана или пользователь удалён: войти заново.
    Dead,
    /// Сеть, сбой сервиса: ключ обновления сохраняем и пробуем позже.
    Other(Error),
}

pub struct Supabase {
    url: String,
    key: String,
    client: reqwest::Client,
    store: Arc<dyn SessionStore>,
    /// `None` — не вошли. Асинхронный замок: обновление ключа идёт под ним, по одному.
    session: tokio::sync::Mutex<Option<Live>>,
}

impl Supabase {
    pub fn new(client: reqwest::Client, store: Arc<dyn SessionStore>) -> Self {
        Self::with_project(URL, KEY, client, store)
    }

    pub fn with_project(url: &str, key: &str, client: reqwest::Client, store: Arc<dyn SessionStore>) -> Self {
        let session = store.load().filter(|s| is_uuid(&s.user_id) && !s.refresh_token.is_empty()).map(|s| Live {
            user_id: s.user_id,
            refresh_token: s.refresh_token,
            access_token: String::new(),
            valid_until: Instant::now(),
            retry_at: None,
        });
        Self {
            url: url.trim_end_matches('/').to_string(),
            key: key.to_string(),
            client,
            store,
            session: tokio::sync::Mutex::new(session),
        }
    }

    pub fn project_url(&self) -> &str {
        &self.url
    }

    pub fn api_key(&self) -> &str {
        &self.key
    }

    /// id пользователя из хранилища на момент создания (до любых запросов).
    pub fn stored_user_id(&self) -> Option<String> {
        self.session.try_lock().ok().and_then(|s| s.as_ref().map(|l| l.user_id.clone()))
    }

    /// id пользователя, если вошли.
    pub async fn user_id(&self) -> Option<String> {
        self.session.lock().await.as_ref().map(|s| s.user_id.clone())
    }

    /// Новый анонимный аккаунт. Имя попадает в профиль (его создаёт триггер в базе).
    pub async fn sign_up(&self, name: &str) -> Result<String> {
        let mut guard = self.session.lock().await;
        if let Some(s) = guard.as_ref() {
            return Ok(s.user_id.clone());
        }
        self.store.check()?;
        let resp = self
            .client
            .post(format!("{}/auth/v1/signup", self.url))
            .header("apikey", &self.key)
            .json(&serde_json::json!({ "data": { "name": name } }))
            .timeout(REQUEST_TIMEOUT)
            .send()
            .await?;
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err(auth_error(status.as_u16(), &text));
        }
        let t: TokenResponse = parse("Supabase Auth", &text)?;
        if !is_uuid(&t.user.id) {
            return Err(Error::other("Supabase вернул неверный id пользователя"));
        }
        let live = Live {
            user_id: t.user.id.clone(),
            refresh_token: t.refresh_token,
            access_token: t.access_token,
            valid_until: Instant::now() + Duration::from_secs(t.expires_in),
            retry_at: None,
        };
        // Без сохранения аккаунт пропадёт при следующем запуске: лучше сказать сразу.
        self.store.save(&StoredSession { user_id: live.user_id.clone(), refresh_token: live.refresh_token.clone() })?;
        *guard = Some(live);
        Ok(t.user.id)
    }

    /// Забыть сессию (после удаления аккаунта или если её отозвали).
    pub async fn forget(&self) {
        *self.session.lock().await = None;
        self.store.clear();
    }

    /// Действующий ключ доступа; обновляет его, если пора.
    pub async fn access_token(&self) -> Result<String> {
        let mut guard = self.session.lock().await;
        let Some(live) = guard.as_mut() else {
            return Err(Error::FriendsSignedOut);
        };
        let now = Instant::now();
        if !live.access_token.is_empty() && live.valid_until > now + REFRESH_MARGIN {
            return Ok(live.access_token.clone());
        }
        if live.retry_at.is_some_and(|t| t > now) {
            return Err(Error::Network("сервис «Друзья» не отвечает".into()));
        }
        match self.refresh(&live.refresh_token).await {
            Ok(t) => {
                live.retry_at = None;
                if t.user.id != live.user_id {
                    tracing::warn!("Supabase: после обновления ключа сменился пользователь");
                }
                live.refresh_token = t.refresh_token;
                live.access_token = t.access_token;
                live.valid_until = Instant::now() + Duration::from_secs(t.expires_in);
                let stored = StoredSession { user_id: live.user_id.clone(), refresh_token: live.refresh_token.clone() };
                if let Err(e) = self.store.save(&stored) {
                    // Ключ в памяти рабочий; при следующем обновлении попробуем сохранить снова.
                    tracing::error!("Supabase: не удалось сохранить новый ключ обновления: {e}");
                }
                Ok(live.access_token.clone())
            }
            Err(RefreshFail::Dead) => {
                tracing::warn!("Supabase: сессия больше не действует, вход в «Друзья» сброшен");
                *guard = None;
                self.store.clear();
                Err(Error::FriendsSignedOut)
            }
            // Старый ключ доступа ещё жив — пользуемся им, обновим позже.
            Err(RefreshFail::Other(_)) if !live.access_token.is_empty() && live.valid_until > now => {
                Ok(live.access_token.clone())
            }
            Err(RefreshFail::Other(e)) => {
                live.retry_at = Some(Instant::now() + RETRY_PAUSE);
                Err(e)
            }
        }
    }

    /// Считать ключ доступа просроченным (сервер ответил 401): следующий вызов обновит его.
    /// `used` — ключ, который не приняли: пока ответ шёл, его могли уже обновить.
    pub async fn expire_access(&self, used: &str) {
        if let Some(live) = self.session.lock().await.as_mut().filter(|l| l.access_token == used) {
            live.valid_until = Instant::now();
        }
    }

    async fn refresh(&self, refresh_token: &str) -> std::result::Result<TokenResponse, RefreshFail> {
        // Повторы — только при обрыве связи и с тем же ключом: Supabase принимает его
        // повторно 10 секунд, так что потерянный ответ не губит сессию.
        let mut last = None;
        for (attempt, pause) in [0u64, 1, 3].into_iter().enumerate() {
            if pause > 0 {
                tokio::time::sleep(Duration::from_secs(pause)).await;
            }
            let sent = self
                .client
                .post(format!("{}/auth/v1/token?grant_type=refresh_token", self.url))
                .header("apikey", &self.key)
                .json(&serde_json::json!({ "refresh_token": refresh_token }))
                .timeout(Duration::from_secs(5))
                .send()
                .await;
            let resp = match sent {
                Ok(r) => r,
                Err(e) => {
                    tracing::debug!("Supabase: обновление ключа, попытка {}: {e}", attempt + 1);
                    last = Some(Error::from(e));
                    continue;
                }
            };
            let status = resp.status().as_u16();
            let text = match resp.text().await {
                Ok(t) => t,
                Err(e) => {
                    last = Some(Error::from(e));
                    continue;
                }
            };
            if (200..300).contains(&status) {
                return parse::<TokenResponse>("Supabase Auth", &text).map_err(RefreshFail::Other);
            }
            if session_is_dead(status, &text) {
                return Err(RefreshFail::Dead);
            }
            if status >= 500 {
                last = Some(auth_error(status, &text));
                continue;
            }
            return Err(RefreshFail::Other(auth_error(status, &text)));
        }
        Err(RefreshFail::Other(last.unwrap_or_else(|| Error::Network("Supabase не отвечает".into()))))
    }

    /// Вызов функции `public.<name>` с именованными аргументами.
    pub async fn rpc<T: DeserializeOwned>(&self, name: &str, args: Value) -> Result<T> {
        let text = self.request(reqwest::Method::POST, &format!("rpc/{name}"), Some(&args)).await?;
        parse("Supabase", if text.trim().is_empty() { "null" } else { &text })
    }

    /// Чтение таблицы или вида: `path` — например `friend_list?select=*`.
    pub async fn select<T: DeserializeOwned>(&self, path: &str) -> Result<T> {
        let text = self.request(reqwest::Method::GET, path, None).await?;
        parse("Supabase", &text)
    }

    async fn request(&self, method: reqwest::Method, path: &str, body: Option<&Value>) -> Result<String> {
        let url = format!("{}/rest/v1/{path}", self.url);
        for attempt in 0..2 {
            let token = self.access_token().await?;
            let mut req = self
                .client
                .request(method.clone(), &url)
                .header("apikey", &self.key)
                .bearer_auth(&token)
                .timeout(REQUEST_TIMEOUT);
            if let Some(body) = body {
                req = req.json(body);
            }
            let resp = req.send().await?;
            let status = resp.status().as_u16();
            let text = resp.text().await?;
            if status == 401 && attempt == 0 {
                // Ключ доступа истёк раньше, чем мы думали (сон компьютера): обновить и повторить.
                self.expire_access(&token).await;
                continue;
            }
            if !(200..300).contains(&status) {
                return Err(rest_error(status, &text));
            }
            return Ok(text);
        }
        Err(Error::FriendsSignedOut)
    }
}

/// Сессию отозвали или пользователя удалили — по коду ошибки Supabase Auth.
/// Только по известным кодам: неверный ключ проекта (401) или сбой не должны стирать аккаунт.
fn session_is_dead(status: u16, body: &str) -> bool {
    if !(400..500).contains(&status) || status == 429 || status == 408 {
        return false;
    }
    let code = serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| v.get("error_code").and_then(Value::as_str).map(str::to_string))
        .unwrap_or_default();
    matches!(
        code.as_str(),
        "refresh_token_not_found"
            | "refresh_token_already_used"
            | "session_not_found"
            | "session_expired"
            | "user_not_found"
            | "user_banned"
    )
}

fn auth_error(status: u16, body: &str) -> Error {
    let v = serde_json::from_str::<Value>(body).ok();
    let code = v.as_ref().and_then(|v| v.get("error_code")).and_then(Value::as_str).unwrap_or("");
    if status == 429 || code == "over_request_rate_limit" {
        return Error::Friends("rate_limited");
    }
    let message = v
        .as_ref()
        .and_then(|v| ["msg", "message", "error_description", "error"].iter().find_map(|k| v.get(*k)?.as_str()))
        .map(str::to_string)
        .unwrap_or_else(|| body.chars().take(200).collect());
    Error::Api { service: "Supabase Auth".into(), status, message }
}

/// Ошибка PostgREST: исключение из функции (`P0001` + ключ) или что-то иное.
fn rest_error(status: u16, body: &str) -> Error {
    let v = serde_json::from_str::<Value>(body).ok();
    let code = v.as_ref().and_then(|v| v.get("code")).and_then(Value::as_str).unwrap_or("");
    let message = v.as_ref().and_then(|v| v.get("message")).and_then(Value::as_str).unwrap_or("");
    if code == "P0001" {
        if let Some(key) = super::known_fail(message) {
            if key == "not_signed_in" {
                return Error::FriendsSignedOut;
            }
            return Error::Friends(key);
        }
    }
    if status == 429 {
        return Error::Friends("rate_limited");
    }
    let message = if message.is_empty() { body.chars().take(200).collect() } else { message.to_string() };
    Error::Api { service: "Supabase".into(), status, message }
}

fn parse<T: DeserializeOwned>(service: &str, text: &str) -> Result<T> {
    serde_json::from_str(text).map_err(|e| Error::Parse { service: service.into(), message: e.to_string() })
}

/// UUID в обычной записи (8-4-4-4-12): то, что можно класть в адрес запроса.
pub fn is_uuid(s: &str) -> bool {
    s.len() == 36
        && s.char_indices().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => c == '-',
            _ => c.is_ascii_hexdigit(),
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uuid_shape() {
        assert!(is_uuid("0b9c1f43-2f7e-4d0a-9a1e-3c5b8f6d7e21"));
        assert!(!is_uuid("0b9c1f43-2f7e-4d0a-9a1e-3c5b8f6d7e2"));
        assert!(!is_uuid("0b9c1f43-2f7e-4d0a-9a1e-3c5b8f6d7e2&"));
        assert!(!is_uuid("0b9c1f43x2f7e-4d0a-9a1e-3c5b8f6d7e21"));
    }

    #[test]
    fn dead_session_only_by_known_codes() {
        assert!(session_is_dead(
            400,
            r#"{"code":400,"error_code":"refresh_token_not_found","msg":"Invalid Refresh Token: Refresh Token Not Found"}"#
        ));
        assert!(session_is_dead(400, r#"{"error_code":"refresh_token_already_used"}"#));
        // неверный ключ проекта, лимит, сбой — сессию не трогаем
        assert!(!session_is_dead(401, r#"{"message":"Invalid API key"}"#));
        assert!(!session_is_dead(429, r#"{"error_code":"over_request_rate_limit"}"#));
        assert!(!session_is_dead(500, r#"{"error_code":"refresh_token_not_found"}"#));
        assert!(!session_is_dead(400, "not json"));
    }

    #[test]
    fn rest_errors_map_to_keys() {
        let e = rest_error(400, r#"{"code":"P0001","details":null,"hint":null,"message":"rate_limited"}"#);
        assert!(matches!(e, Error::Friends("rate_limited")));
        let e = rest_error(400, r#"{"code":"P0001","message":"not_signed_in"}"#);
        assert!(matches!(e, Error::FriendsSignedOut));
        // незнакомое сообщение не выдаём за ключ
        let e = rest_error(400, r#"{"code":"P0001","message":"something else"}"#);
        assert!(matches!(e, Error::Api { status: 400, .. }));
        let e = rest_error(404, r#"{"code":"PGRST202","message":"Could not find the function"}"#);
        assert!(matches!(e, Error::Api { status: 404, .. }));
    }
}

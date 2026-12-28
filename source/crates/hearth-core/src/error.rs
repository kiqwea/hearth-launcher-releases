//! Единый тип ошибок ядра.
//!
//! Сообщения пишутся для пользователя (по-русски). Во фронтенд ошибка уходит
//! как `{ kind, message }`: `kind` нужен интерфейсу, чтобы показать нужную
//! подсказку, `message` показывается как есть.

use serde::ser::{Serialize, SerializeStruct, Serializer};

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("Нет связи с интернетом или сервис недоступен: {0}")]
    Network(String),

    #[error("{service} ответил ошибкой ({status}): {message}")]
    Api {
        service: String,
        status: u16,
        message: String,
    },

    #[error("Файл {file} скачался повреждённым (не совпала контрольная сумма). Попробуйте ещё раз.")]
    Checksum { file: String },

    #[error("Ошибка работы с файлами: {0}")]
    Io(#[from] std::io::Error),

    #[error("Не удалось разобрать ответ {service}: {message}")]
    Parse { service: String, message: String },

    #[error("Версия {0} не найдена")]
    VersionNotFound(String),

    #[error("Не удалось найти Java {0} для этого компьютера у Eclipse Adoptium")]
    JavaUnavailable(u32),

    #[error("Ник должен быть от 3 до 16 символов: латинские буквы, цифры и «_»")]
    InvalidNickname,

    #[error("{0}")]
    InvalidInput(String),

    #[error("{0}")]
    Other(String),

    /// Ely.by просит код двухфакторной проверки: интерфейс покажет поле для кода.
    #[error("Введите код из приложения для двухфакторной проверки")]
    TwoFactorRequired,

    /// Ключ входа в Ely.by больше не действует: нужно войти заново.
    #[error("Вход в Ely.by устарел: войдите снова в настройках")]
    LoginExpired,

    /// Отказ сервиса «Друзья» (ключ из базы: `rate_limited`, `not_found`…).
    #[error("{}", crate::friends::fail_message(.0))]
    Friends(&'static str),

    /// Аккаунта для «Друзей» нет или он больше не действует: нужно войти заново.
    #[error("Вход в «Друзья» не выполнен")]
    FriendsSignedOut,

    /// Нажали «Отменить». Интерфейс не показывает это как ошибку.
    #[error("Отменено")]
    Cancelled,
}

impl Error {
    pub fn other(message: impl Into<String>) -> Self {
        Error::Other(message.into())
    }

    /// Короткий машинный код для фронтенда.
    pub fn kind(&self) -> &'static str {
        match self {
            Error::Network(_) => "network",
            Error::Api { .. } => "api",
            Error::Checksum { .. } => "checksum",
            Error::Io(_) => "io",
            Error::Parse { .. } => "parse",
            Error::VersionNotFound(_) => "versionNotFound",
            Error::JavaUnavailable(_) => "javaUnavailable",
            Error::InvalidNickname => "invalidNickname",
            Error::InvalidInput(_) => "invalidInput",
            Error::Cancelled => "cancelled",
            Error::TwoFactorRequired => "twoFactor",
            Error::LoginExpired => "loginExpired",
            Error::Friends(_) => "friends",
            Error::FriendsSignedOut => "friendsSignedOut",
            Error::Other(_) => "other",
        }
    }

    /// Сервис сейчас не отвечает: нет сети, перегружен или сломан. Повторить
    /// или обойтись тем, что уже есть, а не считать это отказом.
    pub fn is_unavailable(&self) -> bool {
        matches!(self, Error::Network(_) | Error::Api { status: 408 | 429 | 500..=599, .. })
    }

    pub fn is_not_found(&self) -> bool {
        matches!(self, Error::Api { status: 404, .. })
    }
}

impl From<reqwest::Error> for Error {
    fn from(e: reqwest::Error) -> Self {
        let reason = if e.is_timeout() {
            "сервер не ответил вовремя".to_string()
        } else if e.is_connect() {
            "не удалось подключиться".to_string()
        } else {
            // Цепочка причин даёт больше, чем верхнее сообщение reqwest.
            let mut text = e.to_string();
            let mut source = std::error::Error::source(&e);
            while let Some(s) = source {
                text.push_str(": ");
                text.push_str(&s.to_string());
                source = s.source();
            }
            text
        };
        let host = e
            .url()
            .and_then(|u| u.host_str())
            .map(|h| format!(" ({h})"))
            .unwrap_or_default();
        Error::Network(format!("{reason}{host}"))
    }
}

impl From<zip::result::ZipError> for Error {
    fn from(e: zip::result::ZipError) -> Self {
        Error::Other(format!("Не удалось распаковать архив: {e}"))
    }
}

impl From<tokio::task::JoinError> for Error {
    fn from(e: tokio::task::JoinError) -> Self {
        Error::Other(format!("Внутренняя ошибка фоновой задачи: {e}"))
    }
}

impl Serialize for Error {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        let mut st = serializer.serialize_struct("Error", 2)?;
        st.serialize_field("kind", self.kind())?;
        st.serialize_field("message", &self.to_string())?;
        st.end()
    }
}

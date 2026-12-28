//! Аккаунты, от имени которых запускается игра.
//!
//! Offline-профиль: произвольный ник, UUID считается так же, как это делает
//! сама игра и серверы в offline-режиме (`OfflinePlayer:<ник>`). Такой профиль
//! не выдаёт себя за лицензионный: токена Mojang у него нет, и на серверы с
//! проверкой лицензии он не пустит. Вход через Microsoft добавим позже, он
//! заполнит те же поля настоящими данными.

use md5::{Digest, Md5};
use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum AccountKind {
    Offline,
    Microsoft,
    /// Аккаунт Ely.by: игра запускается через authlib-injector.
    ElyBy,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Account {
    pub kind: AccountKind,
    pub name: String,
    /// UUID без дефисов, как его ждёт игра.
    pub uuid: String,
    pub access_token: String,
    pub xuid: Option<String>,
}

impl Account {
    pub fn offline(name: &str) -> Result<Self> {
        let name = name.trim();
        if !is_valid_nickname(name) {
            return Err(Error::InvalidNickname);
        }
        Ok(Self {
            kind: AccountKind::Offline,
            name: name.to_string(),
            uuid: offline_uuid(name),
            // Игре нужен непустой токен. «0» ничего не даёт на серверах Mojang.
            access_token: "0".to_string(),
            xuid: None,
        })
    }

    /// Значение `${user_type}` для игры.
    pub fn user_type(&self) -> &'static str {
        match self.kind {
            AccountKind::Offline => "legacy",
            AccountKind::Microsoft => "msa",
            AccountKind::ElyBy => "mojang",
        }
    }
}

/// Ник как в ванильной игре: 3–16 символов, латиница, цифры и `_`.
pub fn is_valid_nickname(name: &str) -> bool {
    (3..=16).contains(&name.len()) && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// То же, что Java `UUID.nameUUIDFromBytes("OfflinePlayer:" + name)`:
/// MD5 с выставленными версией 3 и вариантом RFC 4122.
pub fn offline_uuid(name: &str) -> String {
    let mut hash: [u8; 16] = Md5::digest(format!("OfflinePlayer:{name}").as_bytes()).into();
    hash[6] = (hash[6] & 0x0f) | 0x30;
    hash[8] = (hash[8] & 0x3f) | 0x80;
    hex::encode(hash)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offline_uuid_matches_java() {
        // Значение, которое даёт Java для `OfflinePlayer:Notch`.
        assert_eq!(offline_uuid("Notch"), "b50ad385829d3141a2167e7d7539ba7f");
    }

    #[test]
    fn nickname_validation() {
        assert!(is_valid_nickname("Steve"));
        assert!(is_valid_nickname("a_b_9"));
        assert!(!is_valid_nickname("ab"));
        assert!(!is_valid_nickname("Привет"));
        assert!(!is_valid_nickname("with space"));
        assert!(!is_valid_nickname("seventeen_chars_x"));
        assert!(Account::offline("  Steve ").is_ok());
    }
}

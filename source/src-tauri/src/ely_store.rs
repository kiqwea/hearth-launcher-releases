//! Где лежит вход в Ely.by: в диспетчере учётных данных Windows (на Mac —
//! в связке ключей), а не в `launcher.json`. Пароля там нет, только ключ входа.

use hearth_core::{ElySession, Error};

const SERVICE: &str = "Hearth Launcher";
const USER: &str = "ely.by";

fn entry() -> Result<keyring::Entry, Error> {
    keyring::Entry::new(SERVICE, USER).map_err(|e| Error::other(format!("Хранилище входа недоступно: {e}")))
}

pub fn load() -> Option<ElySession> {
    let text = entry().ok()?.get_password().ok()?;
    serde_json::from_str(&text).ok()
}

pub fn save(s: &ElySession) -> Result<(), Error> {
    let json = serde_json::to_string(s).expect("session serializes");
    entry()?
        .set_password(&json)
        .map_err(|e| Error::other(format!("Не удалось сохранить вход: {e}")))
}

pub fn clear() {
    if let Ok(e) = entry() {
        let _ = e.delete_credential();
    }
}

//! Где лежит вход в «Друзья»: в диспетчере учётных данных Windows (на Mac — в связке
//! ключей), рядом со входом Ely.by. Там только id пользователя и ключ обновления сессии.
//! Потерять его — потерять аккаунт и код друга: пароля у аккаунта нет.

use hearth_core::Error;
use hearth_core::friends::{SessionStore, StoredSession};

const SERVICE: &str = "Hearth Launcher";
const USER: &str = "friends";

fn entry() -> Result<keyring::Entry, Error> {
    keyring::Entry::new(SERVICE, USER).map_err(|e| Error::other(format!("Хранилище входа недоступно: {e}")))
}

pub struct KeyringStore;

impl SessionStore for KeyringStore {
    fn load(&self) -> Option<StoredSession> {
        let text = entry().ok()?.get_password().ok()?;
        serde_json::from_str(&text).ok()
    }

    fn check(&self) -> Result<(), Error> {
        match entry()?.get_password() {
            Ok(_) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(Error::other(format!(
                "Хранилище входа недоступно ({e}). Перезапустите лаунчер и разрешите доступ, иначе прежний аккаунт «Друзей» пропадёт"
            ))),
        }
    }

    fn save(&self, s: &StoredSession) -> Result<(), Error> {
        let json = serde_json::to_string(s).expect("session serializes");
        entry()?
            .set_password(&json)
            .map_err(|e| Error::other(format!("Не удалось сохранить вход в «Друзья»: {e}")))
    }

    fn clear(&self) {
        if let Ok(e) = entry() {
            let _ = e.delete_credential();
        }
    }
}

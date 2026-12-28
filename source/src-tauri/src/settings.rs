//! Настройки лаунчера: `launcher.json` в папке данных (`%APPDATA%\.hearth` на Windows).
//!
//! Память и разрешение экрана — не здесь, а у каждой сборки: модпаку на Forge
//! нужно больше памяти, чем ванильной игре.

use std::path::Path;

use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    pub nick: String,
    /// `offline` или `microsoft` (вход через Microsoft появится позже).
    pub account_mode: String,
    /// Выбранная сборка.
    pub selected: Option<String>,
    /// Что делать с лаунчером, когда игра запущена: `minimize`, `close`, `keep`.
    pub on_play: String,
    /// Язык игры при первом запуске сборки (`ru_ru`, `en_us`).
    pub game_language: String,
    pub show_snapshots: bool,
    /// Переносить настройки игры и список серверов в новые сборки.
    pub carry_settings: bool,
    /// Порядок сборок слева (id), как их расставили перетаскиванием.
    /// Сборок, которых здесь нет (новые), показываем сверху.
    pub instance_order: Vec<String>,
    /// Показывать друзьям в статусе адрес сервера, на котором играешь.
    pub share_server: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            nick: String::new(),
            account_mode: "offline".into(),
            selected: None,
            on_play: "minimize".into(),
            game_language: "ru_ru".into(),
            show_snapshots: false,
            carry_settings: true,
            instance_order: Vec::new(),
            share_server: true,
        }
    }
}

impl Settings {
    pub fn load(path: &Path) -> Self {
        let Ok(text) = std::fs::read_to_string(path) else { return Self::default() };
        serde_json::from_str(&text).unwrap_or_else(|e| {
            // Не затираем: по этому файлу настройки ещё можно восстановить.
            tracing::warn!("launcher.json не читается ({e}), настройки по умолчанию");
            let _ = std::fs::copy(path, path.with_extension("json.bad"));
            Self::default()
        })
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(self).expect("settings serialize"))?;
        // Антивирус может на мгновение занять файл.
        for _ in 0..5 {
            if std::fs::rename(&tmp, path).is_ok() {
                return Ok(());
            }
            std::thread::sleep(std::time::Duration::from_millis(60));
        }
        std::fs::rename(&tmp, path)
    }
}

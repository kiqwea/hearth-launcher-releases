//! Где лаунчер хранит данные.
//!
//! Всё лежит в одной папке (по аналогии с папкой Minecraft): на Windows
//! `%APPDATA%\.hearth`, на macOS `~/Library/Application Support/hearth`
//! (там скрытые папки не приняты, официальная игра тоже лежит в `minecraft`).
//!
//! - `versions\<id>\`: JSON версии, `client.jar`, распакованные нативные библиотеки;
//! - `libraries\`: общие библиотеки (одна копия на все версии);
//! - `assets\`: звуки, языки, текстуры (тоже общие);
//! - `java\<major>\`: скачанные Java;
//! - `instances\<имя>\`: папки игры (миры, моды, настройки);
//! - `cache\`: кэш ответов API и временные загрузки.

use std::path::{Path, PathBuf};

use crate::error::{Error, Result};

pub const ROOT_DIR: &str = if cfg!(target_os = "macos") { "hearth" } else { ".hearth" };

#[derive(Clone, Debug)]
pub struct Paths {
    root: PathBuf,
}

impl Paths {
    pub fn from_system() -> Result<Self> {
        let appdata =
            dirs::config_dir().ok_or_else(|| Error::other("Не удалось определить папку данных пользователя"))?;
        Ok(Self::new(appdata.join(ROOT_DIR)))
    }

    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn versions_dir(&self) -> PathBuf {
        self.root.join("versions")
    }

    pub fn version_dir(&self, id: &str) -> PathBuf {
        self.versions_dir().join(id)
    }

    pub fn version_json(&self, id: &str) -> PathBuf {
        self.version_dir(id).join(format!("{id}.json"))
    }

    pub fn client_jar(&self, id: &str) -> PathBuf {
        self.version_dir(id).join(format!("{id}.jar"))
    }

    pub fn natives_dir(&self, id: &str) -> PathBuf {
        self.version_dir(id).join("natives")
    }

    pub fn libraries_dir(&self) -> PathBuf {
        self.root.join("libraries")
    }

    pub fn assets_dir(&self) -> PathBuf {
        self.root.join("assets")
    }

    pub fn java_dir(&self) -> PathBuf {
        self.root.join("java")
    }

    pub fn instances_dir(&self) -> PathBuf {
        self.root.join("instances")
    }

    pub fn cache_dir(&self) -> PathBuf {
        self.root.join("cache")
    }
}

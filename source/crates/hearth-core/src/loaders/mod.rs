//! Загрузчики модов: Fabric, Forge, NeoForge.
//!
//! Каждый загрузчик в итоге кладёт в `versions/<id>/<id>.json` версию с
//! `inheritsFrom` на ванильную, после чего она запускается как обычная.

mod fabric;
mod forge;

use serde::{Deserialize, Serialize};

use crate::error::Result;
use crate::install::ProgressFn;
use crate::Launcher;

pub use forge::{forge_index, neoforge_game_version, neoforge_index};

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
#[serde(rename_all = "camelCase")]
pub enum Loader {
    #[default]
    Vanilla,
    Fabric,
    Forge,
    NeoForge,
}

impl Loader {
    pub fn title(self) -> &'static str {
        match self {
            Loader::Vanilla => "Ванилла",
            Loader::Fabric => "Fabric",
            Loader::Forge => "Forge",
            Loader::NeoForge => "NeoForge",
        }
    }

    /// Имя загрузчика в Modrinth (для поиска модов).
    pub fn modrinth(self) -> Option<&'static str> {
        match self {
            Loader::Vanilla => None,
            Loader::Fabric => Some("fabric"),
            Loader::Forge => Some("forge"),
            Loader::NeoForge => Some("neoforge"),
        }
    }

    /// Есть ли под загрузчик Sodium и Iris.
    pub fn supports_optimization(self) -> bool {
        matches!(self, Loader::Fabric | Loader::NeoForge)
    }
}

impl Launcher {
    /// Ставит загрузчик для версии игры и возвращает id версии для запуска.
    /// Для ванили это сама версия игры.
    /// `version` — точная версия загрузчика (её задаёт модпак); `None` — последняя стабильная.
    pub async fn install_loader(
        &self,
        game: &str,
        loader: Loader,
        version: Option<&str>,
        progress: ProgressFn<'_>,
    ) -> Result<String> {
        let result = match loader {
            Loader::Vanilla => Ok(game.to_string()),
            Loader::Fabric => self.install_fabric(game, version).await,
            Loader::Forge => self.install_forge(game, version, progress).await,
            Loader::NeoForge => self.install_neoforge(game, version, progress).await,
        };
        // Без интернета не узнать последнюю версию загрузчика, но если он под
        // эту игру уже скачан (для другой сборки), играть можно на нём.
        match result {
            Err(e) if e.is_unavailable() && version.is_none() => match self.installed_loader(game, loader) {
                Some(id) => {
                    tracing::warn!("{e}; запускаю уже скачанный {id}");
                    Ok(id)
                }
                None => Err(e),
            },
            other => other,
        }
    }

    /// Установлена ли версия до конца. Установщик Forge пишет JSON первым делом,
    /// поэтому для него нужна ещё и отметка, что он закончил.
    pub(crate) fn version_ready(&self, id: &str) -> bool {
        let by_installer = id.starts_with("neoforge-") || id.contains("-forge-");
        self.paths.version_json(id).is_file() && (!by_installer || self.paths.version_dir(id).join(forge::DONE).is_file())
    }

    /// Уже установленная версия загрузчика под `game` (самая свежая по дате).
    fn installed_loader(&self, game: &str, loader: Loader) -> Option<String> {
        let entries = std::fs::read_dir(self.paths.versions_dir()).ok()?;
        entries
            .flatten()
            .filter_map(|e| {
                let id = e.file_name().to_string_lossy().into_owned();
                let ours = match loader {
                    Loader::Vanilla => false,
                    Loader::Fabric => id.starts_with("fabric-loader-") && id.ends_with(&format!("-{game}")),
                    // Под 1.20.1 так же назывались первые NeoForge (47.1.x).
                    Loader::Forge => id.starts_with(&format!("{game}-forge-")),
                    Loader::NeoForge => id.starts_with("neoforge-") || id.starts_with(&format!("{game}-forge-47.1.")),
                };
                let json = self.paths.version_json(&id);
                if !ours || !self.version_ready(&id) {
                    return None;
                }
                // У NeoForge в id нет версии игры: она в `inheritsFrom`.
                if loader == Loader::NeoForge {
                    let text = std::fs::read_to_string(&json).ok()?;
                    let v: serde_json::Value = serde_json::from_str(&text).ok()?;
                    if v.get("inheritsFrom").and_then(|p| p.as_str()) != Some(game) {
                        return None;
                    }
                }
                let modified = json.metadata().and_then(|m| m.modified()).ok()?;
                Some((modified, id))
            })
            .max()
            .map(|(_, id)| id)
    }

    /// Версии игры, для которых есть загрузчик (для ванили — `None`: подходят все).
    pub async fn loader_game_versions(&self, loader: Loader) -> Result<Option<Vec<String>>> {
        match loader {
            Loader::Vanilla => Ok(None),
            Loader::Fabric => self.fabric_game_versions().await.map(Some),
            Loader::Forge => Ok(Some(self.forge_versions().await?.into_keys().collect())),
            Loader::NeoForge => Ok(Some(self.neoforge_versions().await?.into_keys().collect())),
        }
    }
}

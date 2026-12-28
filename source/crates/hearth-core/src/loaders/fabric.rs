//! Fabric через meta.fabricmc.net: готовый JSON версии, установщик не нужен.

use std::time::Duration;

use serde::Deserialize;

use crate::error::{Error, Result};
use crate::fsx;
use crate::Launcher;

const SERVICE: &str = "FabricMC";
const META: &str = "https://meta.fabricmc.net/v2";
const TTL: Duration = Duration::from_secs(60 * 60);

#[derive(Deserialize, Debug)]
struct GameEntry {
    version: String,
}

#[derive(Deserialize, Debug)]
struct LoaderForGame {
    loader: VersionEntry,
}

#[derive(Deserialize, Debug)]
struct VersionEntry {
    version: String,
    stable: bool,
}

impl Launcher {
    pub(super) async fn fabric_game_versions(&self) -> Result<Vec<String>> {
        let games: Vec<GameEntry> = self
            .http
            .get_json_cached(SERVICE, &format!("{META}/versions/game"), "fabric-game.json", Some(TTL))
            .await?;
        Ok(games.into_iter().map(|g| g.version).collect())
    }

    /// Последняя стабильная версия Fabric Loader для этой игры.
    pub(crate) async fn latest_fabric(&self, game: &str) -> Result<String> {
        let loaders: Vec<LoaderForGame> =
            self.http.get_json(SERVICE, &format!("{META}/versions/loader/{game}")).await?;
        loaders
            .iter()
            .find(|l| l.loader.stable)
            .or_else(|| loaders.first())
            .map(|l| l.loader.version.clone())
            .ok_or_else(|| Error::VersionNotFound(format!("Fabric для {game}")))
    }

    pub(super) async fn install_fabric(&self, game: &str, version: Option<&str>) -> Result<String> {
        let loader = match version {
            Some(v) => v.to_string(),
            None => self.latest_fabric(game).await?,
        };

        let id = format!("fabric-loader-{loader}-{game}");
        let path = self.paths.version_json(&id);
        if !path.is_file() {
            let text = self
                .http
                .get_text(SERVICE, &format!("{META}/versions/loader/{game}/{loader}/profile/json"))
                .await?;
            fsx::write_atomic(&path, text.as_bytes()).await?;
        }
        Ok(id)
    }
}

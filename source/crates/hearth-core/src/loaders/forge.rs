//! Forge и NeoForge: скачиваем официальный установщик и запускаем его с
//! `--installClient` в папке лаунчера. Он сам собирает пропатченный клиент,
//! кладёт библиотеки и JSON версии в `versions/`.
//!
//! Версии: NeoForge — из maven-metadata.xml (под 26.x номер вида `26.3.0.115`,
//! раньше `21.1.77` для 1.21.1); Forge — из promotions_slim.json
//! (рекомендованная сборка, иначе последняя).

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::process::Stdio;
use std::time::Duration;

use serde::Deserialize;
use tokio::io::{AsyncBufReadExt, BufReader};

use crate::error::{Error, Result};
use crate::install::{Progress, ProgressFn, Stage};
use crate::modpacks::RemoveOnDrop;
use crate::net::Checksum;
use crate::Launcher;

const NEO_MAVEN: &str = "https://maven.neoforged.net/releases/net/neoforged/neoforge";
const NEO_OLD_MAVEN: &str = "https://maven.neoforged.net/releases/net/neoforged/forge";
const FORGE_MAVEN: &str = "https://maven.minecraftforge.net/net/minecraftforge/forge";
const FORGE_PROMOS: &str = "https://files.minecraftforge.net/net/minecraftforge/forge/promotions_slim.json";
const TTL: Duration = Duration::from_secs(60 * 60);

/// Отметка в папке версии: установщик доработал до конца.
pub(super) const DONE: &str = ".hearth-installed";

/// Старше этой версии установщик Forge не умеет ставить клиент без окна.
const FORGE_MIN: [u32; 3] = [1, 13, 0];

/// `1.21.1` → [1, 21, 1]; для сравнения версий игры.
fn version_key(v: &str) -> Vec<u32> {
    v.split('.').map(|p| p.parse().unwrap_or(0)).collect()
}

/// Версия игры по номеру NeoForge и стабильность.
/// `26.3.0.115` → 26.3, `26.1.2.128` → 26.1.2, `21.1.77` → 1.21.1,
/// `21.0.5-beta` → 1.21 (бета).
pub fn neoforge_game_version(v: &str) -> Option<(String, bool)> {
    let stable = !v.contains('-');
    let base = v.split('-').next()?;
    let parts: Vec<u32> = base.split('.').map(|p| p.parse().ok()).collect::<Option<_>>()?;
    let game = match parts.as_slice() {
        // Новая нумерация Mojang: номер NeoForge начинается с версии игры.
        [major, minor, patch, _build] if *major >= 25 => {
            if *patch == 0 { format!("{major}.{minor}") } else { format!("{major}.{minor}.{patch}") }
        }
        [major, minor, _build] if (20..25).contains(major) => {
            if *minor == 0 { format!("1.{major}") } else { format!("1.{major}.{minor}") }
        }
        _ => return None,
    };
    Some((game, stable))
}

/// Для каждой версии игры — последний номер NeoForge (стабильный, если есть).
pub fn neoforge_index(versions: &[String]) -> BTreeMap<String, (String, bool)> {
    let mut best: HashMap<String, (String, bool)> = HashMap::new();
    for v in versions {
        let Some((game, stable)) = neoforge_game_version(v) else { continue };
        let replace = match best.get(&game) {
            None => true,
            Some((_, cur_stable)) if stable && !cur_stable => true,
            Some((cur, cur_stable)) => {
                stable == *cur_stable
                    && version_key(v.split('-').next().unwrap_or(v))
                        > version_key(cur.split('-').next().unwrap_or(cur))
            }
        };
        if replace {
            best.insert(game, (v.clone(), stable));
        }
    }
    best.into_iter().collect()
}

/// Список версий из maven-metadata.xml (простой разбор `<version>…</version>`).
fn parse_maven_versions(xml: &str) -> Vec<String> {
    xml.split("<version>")
        .skip(1)
        .filter_map(|chunk| chunk.split("</version>").next())
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .collect()
}

#[derive(Deserialize, Debug)]
pub struct Promotions {
    pub promos: HashMap<String, String>,
}

/// Для каждой версии игры — сборка Forge: рекомендованная, иначе последняя.
pub fn forge_index(promos: &Promotions) -> BTreeMap<String, String> {
    let mut out: BTreeMap<String, String> = BTreeMap::new();
    for (key, build) in &promos.promos {
        let Some((game, kind)) = key.rsplit_once('-') else { continue };
        if version_key(game) < FORGE_MIN.to_vec() {
            continue;
        }
        match kind {
            "recommended" => {
                out.insert(game.to_string(), build.clone());
            }
            "latest" => {
                out.entry(game.to_string()).or_insert_with(|| build.clone());
            }
            _ => {}
        }
    }
    out
}

impl Launcher {
    pub(super) async fn neoforge_versions(&self) -> Result<BTreeMap<String, (String, bool)>> {
        let xml = self
            .http
            .get_text_cached("NeoForge", &format!("{NEO_MAVEN}/maven-metadata.xml"), "neoforge-maven.xml", TTL)
            .await?;
        Ok(neoforge_index(&parse_maven_versions(&xml)))
    }

    pub(super) async fn forge_versions(&self) -> Result<BTreeMap<String, String>> {
        let promos: Promotions = self
            .http
            .get_json_cached("Forge", FORGE_PROMOS, "forge-promotions.json", Some(TTL))
            .await?;
        Ok(forge_index(&promos))
    }

    pub(super) async fn install_forge(&self, game: &str, version: Option<&str>, progress: ProgressFn<'_>) -> Result<String> {
        let build = match version {
            // Модпаки пишут версию Forge и как `47.2.0`, и как `1.20.1-47.2.0`.
            Some(v) => v.strip_prefix(&format!("{game}-")).unwrap_or(v).to_string(),
            None => self
                .forge_versions()
                .await?
                .remove(game)
                .ok_or_else(|| Error::VersionNotFound(format!("Forge для {game}")))?,
        };
        let full = format!("{game}-{build}");
        let id = format!("{game}-forge-{build}");
        let url = format!("{FORGE_MAVEN}/{full}/forge-{full}-installer.jar");
        self.run_installer("Forge", game, &id, &url, progress).await?;
        Ok(id)
    }

    pub(super) async fn install_neoforge(
        &self,
        game: &str,
        version: Option<&str>,
        progress: ProgressFn<'_>,
    ) -> Result<String> {
        let version = match version {
            Some(v) => v.to_string(),
            None => {
                self.neoforge_versions()
                    .await?
                    .remove(game)
                    .ok_or_else(|| Error::VersionNotFound(format!("NeoForge для {game}")))?
                    .0
            }
        };
        // Под 1.20.1 NeoForge ещё выходил как форк Forge: другой адрес и id.
        let (id, url) = if version_key(&version).first() == Some(&47) {
            let full = format!("{game}-{version}");
            (format!("{game}-forge-{version}"), format!("{NEO_OLD_MAVEN}/{full}/forge-{full}-installer.jar"))
        } else {
            (format!("neoforge-{version}"), format!("{NEO_MAVEN}/{version}/neoforge-{version}-installer.jar"))
        };
        self.run_installer("NeoForge", game, &id, &url, progress).await?;
        Ok(id)
    }

    /// Скачивает и запускает установщик, если версии `id` ещё нет.
    async fn run_installer(
        &self,
        name: &str,
        game: &str,
        id: &str,
        url: &str,
        progress: ProgressFn<'_>,
    ) -> Result<()> {
        if self.version_ready(id) {
            return Ok(());
        }
        // Версия есть, а отметки нет: её ставил прежний лаунчер, который отметок
        // не делал, или установку прервали. Установщик проверит и дополнит.
        match self.run_installer_now(name, game, id, url, progress).await {
            Err(e) if e.is_unavailable() && self.paths.version_json(id).is_file() => {
                tracing::warn!("{e}; запускаю {id} как есть");
                Ok(())
            }
            other => other,
        }
    }

    async fn run_installer_now(
        &self,
        name: &str,
        game: &str,
        id: &str,
        url: &str,
        progress: ProgressFn<'_>,
    ) -> Result<()> {
        // Установщику нужны ванильная версия и Java; ставим их сами, с прогрессом.
        let vanilla = self.install(game, progress).await?;
        progress(Progress::new(Stage::Loader, 0, 0));

        let installer = self.paths.cache_dir().join("installers").join(format!("{id}-installer.jar"));
        let checksum = self.maven_sha1(name, url).await;
        self.http.download(url, &installer, checksum.as_ref(), |_, _| {}).await?;
        let _cleanup = RemoveOnDrop(Some(installer.clone()));

        // Установщик клиента проверяет, что рядом «настоящий» лаунчер.
        let profiles = self.paths.root().join("launcher_profiles.json");
        if !profiles.is_file() {
            tokio::fs::write(&profiles, br#"{"profiles":{}}"#).await?;
        }

        tracing::info!("Запускаю установщик {name} для {game}");
        let java = self.java.exe(vanilla.java_major);
        let mut cmd = tokio::process::Command::new(&java);
        // Прокси из настроек Windows: лаунчер ходит через него, установщик тоже должен.
        cmd.arg("-Djava.net.useSystemProxies=true")
            .arg("-jar")
            .arg(&installer)
            .arg("--installClient")
            .arg(self.paths.root())
            .current_dir(self.paths.root())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            // Нажали «Отменить»: установщик не должен работать дальше в фоне.
            .kill_on_drop(true);
        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000);
        let mut child = cmd.spawn()?;

        // Читаем оба потока: забитый stderr остановил бы установщик.
        let tail = std::sync::Mutex::new(VecDeque::new());
        tokio::join!(read_tail(child.stdout.take(), &tail), read_tail(child.stderr.take(), &tail));
        let status = child.wait().await?;
        let _ = tokio::fs::remove_file(self.paths.root().join(format!("{id}-installer.jar.log"))).await;

        if !status.success() || !self.paths.version_json(id).is_file() {
            let tail: Vec<String> = tail.into_inner().unwrap().into();
            return Err(Error::other(format!(
                "Установщик {name} не смог поставить {id}. Последние строки:\n{}",
                tail.join("\n")
            )));
        }
        tokio::fs::write(self.paths.version_dir(id).join(DONE), b"").await?;
        Ok(())
    }

    /// sha1 файла из соседнего `.sha1` в maven (если есть).
    async fn maven_sha1(&self, service: &str, url: &str) -> Option<Checksum> {
        let text = self.http.get_text(service, &format!("{url}.sha1")).await.ok()?;
        let hash = text.split_whitespace().next()?.to_string();
        (hash.len() == 40).then_some(Checksum::Sha1(hash))
    }
}

/// Последние строки вывода установщика. Кириллица в путях приходит не в UTF-8.
async fn read_tail(out: Option<impl tokio::io::AsyncRead + Unpin>, tail: &std::sync::Mutex<VecDeque<String>>) {
    let Some(out) = out else { return };
    let mut reader = BufReader::new(out);
    let mut buf = Vec::new();
    while reader.read_until(b'\n', &mut buf).await.is_ok_and(|n| n > 0) {
        let line = String::from_utf8_lossy(&buf).trim_end().to_string();
        buf.clear();
        tracing::debug!("{line}");
        let mut tail = tail.lock().unwrap();
        tail.push_back(line);
        if tail.len() > 20 {
            tail.pop_front();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn neoforge_numbers_to_game_versions() {
        assert_eq!(neoforge_game_version("26.3.0.115"), Some(("26.3".into(), true)));
        assert_eq!(neoforge_game_version("26.1.2.128"), Some(("26.1.2".into(), true)));
        assert_eq!(neoforge_game_version("21.1.77"), Some(("1.21.1".into(), true)));
        assert_eq!(neoforge_game_version("21.0.5-beta"), Some(("1.21".into(), false)));
        assert_eq!(neoforge_game_version("47.1.82"), None, "старый формат Forge-форка");
    }

    #[test]
    fn neoforge_picks_latest_stable() {
        let versions: Vec<String> = ["21.1.1-beta", "21.1.5", "21.1.10", "21.1.12-beta", "26.3.0.99", "26.3.0.115"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let index = neoforge_index(&versions);
        assert_eq!(index["1.21.1"], ("21.1.10".to_string(), true));
        assert_eq!(index["26.3"], ("26.3.0.115".to_string(), true));
    }

    #[test]
    fn forge_prefers_recommended() {
        let promos: Promotions = serde_json::from_str(
            r#"{"promos":{"26.3-latest":"66.1.9","26.3-recommended":"66.1.8","1.20.1-recommended":"47.4.0","1.16.5-latest":"36.2.42","1.12.2-latest":"14.23.5.2860"}}"#,
        )
        .unwrap();
        let index = forge_index(&promos);
        assert_eq!(index["26.3"], "66.1.8");
        assert_eq!(index["1.20.1"], "47.4.0");
        assert_eq!(index["1.16.5"], "36.2.42");
        assert!(!index.contains_key("1.12.2"), "старый установщик без --installClient");
    }
}

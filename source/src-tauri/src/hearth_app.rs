//! Серверное приложение Hearth: установлено ли оно и как его открыть.
//!
//! Установщик Hearth (NSIS) записывает себя в
//! `HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\Hearth`:
//! оттуда берём папку установки и имя exe. Путь может быть любым
//! (например `Documents\Hearth`), поэтому на стандартную папку не полагаемся.
//!
//! Если Hearth нет, лаунчер ставит его сам: берёт `latest.json` из релизов
//! Hearth, скачивает установщик, проверяет подпись (тот же ключ, что у
//! обновлений лаунчера) и запускает его без окон.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use hearth_core::net::Http;
use hearth_core::{Error, Result, ServerAddr};
use serde::{Deserialize, Serialize};

pub const RELEASES_URL: &str = "https://github.com/kiqwea/hearth/releases/latest";
const LATEST_JSON: &str = "https://github.com/kiqwea/hearth/releases/latest/download/latest.json";
/// Публичный ключ подписи релизов (тот же, что в `tauri.conf.json` лаунчера и Hearth).
const PUBKEY: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IDcyRTFGQTU5NUEwNzVBQzAKUldUQVdnZGFXZnJoY2lXQ0tJME1MYm5JdWlKczA1UGNic3duMkM2anhYbGpyTFFlUFRVYml3dTUK";

const CAN_INSTALL: bool = cfg!(windows);

#[derive(Deserialize)]
struct LatestJson {
    version: String,
    platforms: HashMap<String, Platform>,
}

#[derive(Deserialize)]
struct Platform {
    url: String,
    signature: String,
}

/// Скачивает и ставит последнюю версию Hearth. `progress(скачано, всего)`.
/// Возвращает путь к установленному exe.
pub async fn install(http: &Http, progress: impl FnMut(u64, Option<u64>) + Send) -> Result<PathBuf> {
    // На macOS установщик другой (.app в архиве); пока там открываем страницу загрузки.
    if !CAN_INSTALL {
        return Err(Error::other("На этой системе Hearth ставится со страницы загрузки"));
    }
    let latest: LatestJson = http.get_json("GitHub", LATEST_JSON).await?;
    let platform = latest
        .platforms
        .get("windows-x86_64-nsis")
        .or_else(|| latest.platforms.get("windows-x86_64"))
        .ok_or_else(|| Error::other("В релизе Hearth нет версии для Windows"))?;
    let setup = std::env::temp_dir().join(format!("Hearth_{}_setup.exe", latest.version));
    http.download(&platform.url, &setup, None, progress).await?;

    let data = tokio::fs::read(&setup).await?;
    if let Err(e) = verify(&data, &platform.signature) {
        let _ = tokio::fs::remove_file(&setup).await;
        return Err(e);
    }

    // NSIS: `/S` — без окон. Hearth ставится для текущего пользователя, прав администратора не нужно.
    let setup_for_task = setup.clone();
    let status = tokio::task::spawn_blocking(move || {
        let mut cmd = std::process::Command::new(&setup_for_task);
        cmd.arg("/S");
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000);
        }
        cmd.status()
    })
    .await?
    .map_err(|e| Error::other(format!("Не удалось запустить установку Hearth: {e}")))?;
    let _ = tokio::fs::remove_file(&setup).await;
    if !status.success() {
        return Err(Error::other(format!("Установка Hearth завершилась с ошибкой (код {:?})", status.code())));
    }
    find_exe().ok_or_else(|| Error::other("Установка прошла, но Hearth не найден"))
}

fn verify(data: &[u8], signature_b64: &str) -> Result<()> {
    use base64::Engine;
    let b64 = base64::engine::general_purpose::STANDARD;
    let decode = |s: &str| -> Option<String> { String::from_utf8(b64.decode(s.trim()).ok()?).ok() };
    let bad = || Error::other("Установщик Hearth не прошёл проверку подписи: установка отменена. Попробуйте позже.");
    let key = decode(PUBKEY).and_then(|k| minisign_verify::PublicKey::decode(&k).ok()).ok_or_else(bad)?;
    let sig = decode(signature_b64)
        .and_then(|s| minisign_verify::Signature::decode(&s).ok())
        .ok_or_else(bad)?;
    key.verify(data, &sig, true).map_err(|_| bad())
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct HearthStatus {
    pub installed: bool,
    /// Лаунчер умеет поставить Hearth сам (пока только на Windows).
    pub can_install: bool,
}

#[cfg(windows)]
pub fn find_exe() -> Option<PathBuf> {
    use winreg::RegKey;
    use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};

    const KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Hearth";
    for hive in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
        let Ok(key) = RegKey::predef(hive).open_subkey(KEY) else { continue };
        let location: String = key.get_value("InstallLocation").unwrap_or_default();
        let binary: String = key.get_value("MainBinaryName").unwrap_or_else(|_| "hearth.exe".into());
        let exe = PathBuf::from(location.trim_matches('"')).join(binary);
        if exe.is_file() {
            return Some(exe);
        }
    }
    None
}

#[cfg(not(windows))]
pub fn find_exe() -> Option<PathBuf> {
    None
}

pub fn status() -> HearthStatus {
    HearthStatus { installed: find_exe().is_some(), can_install: CAN_INSTALL }
}

// ───────────── адреса своих серверов ─────────────
// Только чтение файлов серверного Hearth: `%APPDATA%\Hearth\config.json` (своя папка
// серверов), `<серверы>\<id>\server.json` и `%LOCALAPPDATA%\Hearth\playit\tunnels.json`
// (id туннеля → адрес). Прямой адрес (проброс порта) Hearth на диск не пишет.

/// Свой сервер из Hearth с постоянным адресом для друзей.
#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct HearthServer {
    pub name: String,
    pub address: String,
    /// Сборка лаунчера, из которой сделан сервер, если Hearth это знает.
    pub instance_id: Option<String>,
    #[serde(skip)]
    port: u16,
    /// Когда сервер последний раз писал в свой лог.
    #[serde(skip)]
    active: Option<SystemTime>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct HearthConfig {
    servers_dir: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ServerFile {
    name: String,
    port: u16,
    #[serde(default)]
    playit: Option<Tunnel>,
    #[serde(default)]
    launcher_instance: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Tunnel {
    tunnel_id: String,
}

/// Серверы с адресом; первым — тот, что работал последним.
pub fn servers() -> Vec<HearthServer> {
    if !cfg!(windows) {
        return Vec::new();
    }
    let dir = |var: &str| std::env::var_os(var).map(|d| PathBuf::from(d).join("Hearth"));
    match (dir("APPDATA"), dir("LOCALAPPDATA")) {
        (Some(config), Some(data)) => read_servers(&config, &data),
        _ => Vec::new(),
    }
}

fn read_servers(config: &Path, data: &Path) -> Vec<HearthServer> {
    fn json<T: serde::de::DeserializeOwned>(path: &Path) -> Option<T> {
        serde_json::from_slice(&std::fs::read(path).ok()?).ok()
    }
    let root = json::<HearthConfig>(&config.join("config.json"))
        .unwrap_or_default()
        .servers_dir
        .filter(|d| !d.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| data.join("servers"));
    let addresses: HashMap<String, String> = json(&data.join("playit").join("tunnels.json")).unwrap_or_default();
    let Ok(entries) = std::fs::read_dir(root) else { return Vec::new() };
    let mut out: Vec<HearthServer> = entries
        .flatten()
        .filter_map(|entry| {
            let server: ServerFile = json(&entry.path().join("server.json"))?;
            let address = ServerAddr::parse(addresses.get(&server.playit?.tunnel_id)?)?;
            let log = entry.path().join("server").join("logs").join("latest.log");
            Some(HearthServer {
                name: server.name,
                address: address.to_string(),
                instance_id: server.launcher_instance,
                port: server.port,
                active: std::fs::metadata(log).and_then(|m| m.modified()).ok(),
            })
        })
        .collect();
    out.sort_by(|a, b| b.active.cmp(&a.active).then_with(|| a.name.cmp(&b.name)));
    out
}

/// Адрес, по которому на этот сервер зайдёт друг. Свой компьютер (`localhost`)
/// заменяется адресом сервера Hearth на том же порту, иначе адреса нет.
pub fn public_address(addr: &ServerAddr) -> Option<String> {
    if !addr.is_local() {
        return Some(addr.to_string());
    }
    resolve_local(addr.port().unwrap_or(hearth_core::server::DEFAULT_PORT), &servers(), SystemTime::now())
}

/// Порт у серверов часто один и тот же, но работать на нём может только один:
/// тот, что писал в лог последним. Давно молчащий — не тот, к которому подключились.
fn resolve_local(port: u16, servers: &[HearthServer], now: SystemTime) -> Option<String> {
    const RECENT: Duration = Duration::from_secs(12 * 60 * 60);
    servers
        .iter()
        .filter(|s| s.port == port)
        .filter(|s| s.active.is_some_and(|t| now.duration_since(t).unwrap_or_default() < RECENT))
        .max_by_key(|s| s.active)
        .map(|s| s.address.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_server_addresses() {
        let root = std::env::temp_dir().join(format!("hearth-servers-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (config, data) = (root.join("config"), root.join("data"));
        let write = |path: PathBuf, text: &str| {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        write(config.join("config.json"), r#"{"serversDir": null, "language": "ru"}"#);
        write(data.join("playit").join("tunnels.json"), r#"{"t1": "one.tun.ply.gg", "t2": "two.tun.ply.gg"}"#);
        let server = |id: &str, body: &str| write(data.join("servers").join(id).join("server.json"), body);
        server("a", r#"{"name":"A","port":25565,"playit":{"tunnelId":"t1"},"launcherInstance":"bmc6"}"#);
        write(data.join("servers").join("a").join("server").join("logs").join("latest.log"), "Done");
        server("b", r#"{"name":"B","port":25565,"playit":{"tunnelId":"t2"}}"#);
        server("no-address", r#"{"name":"C","port":25565,"playit":null}"#);

        let found = read_servers(&config, &data);
        let names: Vec<&str> = found.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["A", "B"], "без адреса не показываем, работавший — первым");
        assert_eq!(found[0].instance_id.as_deref(), Some("bmc6"));
        let now = SystemTime::now();
        assert_eq!(resolve_local(25565, &found, now).as_deref(), Some("one.tun.ply.gg"));
        assert_eq!(resolve_local(25570, &found, now), None);
        assert_eq!(resolve_local(25565, &found, now + Duration::from_secs(13 * 60 * 60)), None);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Настоящий установщик из последнего релиза Hearth проходит проверку,
    /// изменённый — нет. Нужен интернет: `cargo test -p hearth-launcher -- --ignored`.
    #[tokio::test]
    #[ignore]
    async fn verifies_real_hearth_release() {
        let http = Http::new(std::env::temp_dir().join("hearth-launcher-test")).unwrap();
        let latest: LatestJson = http.get_json("GitHub", LATEST_JSON).await.unwrap();
        let platform = latest.platforms.get("windows-x86_64").unwrap();
        let path = std::env::temp_dir().join("hearth-launcher-test").join("setup.exe");
        http.download(&platform.url, &path, None, |_, _| {}).await.unwrap();
        let mut data = std::fs::read(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        assert!(verify(&data, &platform.signature).is_ok());
        data[1000] ^= 1;
        assert!(verify(&data, &platform.signature).is_err());
    }
}

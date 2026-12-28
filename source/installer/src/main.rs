//! Установщик Hearth Launcher.
//!
//! Всегда ставит последнюю версию: берёт `latest.json` из публичного
//! репозитория релизов, скачивает установщик, проверяет его подпись тем же
//! ключом, что и встроенный updater лаунчера, и тихо запускает его в выбранную
//! папку. Поэтому файл установщика можно раздавать друзьям — он не устаревает.
//! Удаление, ярлыки и автообновления остаются за стандартным установщиком.

#![windows_subsystem = "windows"]

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use base64::Engine;
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter};
use tauri_plugin_dialog::DialogExt;

const LATEST_URL: &str = "https://github.com/kiqwea/hearth-launcher-releases/releases/latest/download/latest.json";
/// Публичный ключ подписи — тот же, что в `src-tauri/tauri.conf.json` лаунчера.
const PUBKEY: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IDcyRTFGQTU5NUEwNzVBQzAKUldUQVdnZGFXZnJoY2lXQ0tJME1MYm5JdWlKczA1UGNic3duMkM2anhYbGpyTFFlUFRVYml3dTUK";
const PRODUCT: &str = "Hearth Launcher";
const EXE: &str = "hearth-launcher.exe";
const UNINSTALL_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Hearth Launcher";

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Info {
    /// Куда ставить: туда же, где уже стоит, иначе `%LOCALAPPDATA%\Hearth Launcher`.
    dir: String,
    installed_version: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Latest {
    version: String,
    notes: String,
}

#[derive(Deserialize)]
struct LatestJson {
    version: String,
    #[serde(default)]
    notes: String,
    platforms: std::collections::HashMap<String, Platform>,
}

#[derive(Deserialize)]
struct Platform {
    url: String,
    signature: String,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct Progress {
    /// `download`, `verify`, `install`.
    stage: &'static str,
    done: u64,
    total: u64,
}

/// Уже установленный лаунчер: папка и версия (из записи установщика в реестре).
#[cfg(windows)]
fn installed() -> Option<(PathBuf, Option<String>)> {
    use winreg::RegKey;
    use winreg::enums::HKEY_CURRENT_USER;
    let key = RegKey::predef(HKEY_CURRENT_USER).open_subkey(UNINSTALL_KEY).ok()?;
    let location: String = key.get_value("InstallLocation").ok()?;
    let dir = PathBuf::from(location.trim_matches('"'));
    let version: Option<String> = key.get_value("DisplayVersion").ok();
    dir.join(EXE).is_file().then_some((dir, version))
}

#[cfg(not(windows))]
fn installed() -> Option<(PathBuf, Option<String>)> {
    None
}

fn default_dir() -> PathBuf {
    dirs::data_local_dir().unwrap_or_else(std::env::temp_dir).join(PRODUCT)
}

#[tauri::command]
fn info() -> Info {
    match installed() {
        Some((dir, version)) => Info { dir: dir.to_string_lossy().into_owned(), installed_version: version },
        None => Info { dir: default_dir().to_string_lossy().into_owned(), installed_version: None },
    }
}

fn http() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .user_agent(concat!("HearthLauncherSetup/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(15))
        // Связь пропала посреди загрузки: ошибка, а не вечное ожидание.
        .read_timeout(Duration::from_secs(60))
        .build()
        .map_err(|e| e.to_string())
}

async fn fetch_latest() -> Result<LatestJson, String> {
    let resp = http()?
        .get(LATEST_URL)
        .send()
        .await
        .map_err(|_| "Нет связи с GitHub. Проверьте интернет и попробуйте ещё раз.".to_string())?;
    if !resp.status().is_success() {
        return Err(format!("GitHub ответил ошибкой {}", resp.status().as_u16()));
    }
    resp.json().await.map_err(|e| format!("Не удалось прочитать данные о версии: {e}"))
}

/// Последняя версия, которую поставит установщик.
#[tauri::command]
async fn latest() -> Result<Latest, String> {
    let l = fetch_latest().await?;
    Ok(Latest { version: l.version, notes: l.notes })
}

/// Выбор папки. Если выбрали общую папку (например «Документы»),
/// лаунчер ставится в подпапку «Hearth Launcher» внутри неё.
#[tauri::command]
async fn pick_dir(app: AppHandle, current: String) -> Option<String> {
    let start = Path::new(&current);
    let start = start.parent().filter(|p| p.is_dir()).unwrap_or(start);
    let picked = app.dialog().file().set_directory(start).blocking_pick_folder()?;
    let mut dir = picked.into_path().ok()?;
    if dir.file_name().is_none_or(|n| n != PRODUCT) {
        dir.push(PRODUCT);
    }
    Some(dir.to_string_lossy().into_owned())
}

/// Подпись minisign из `latest.json`: та же проверка, что у updater лаунчера.
fn verify(data: &[u8], signature_b64: &str) -> Result<(), String> {
    let b64 = base64::engine::general_purpose::STANDARD;
    let decode = |s: &str| -> Result<String, String> {
        let bytes = b64.decode(s.trim()).map_err(|e| e.to_string())?;
        String::from_utf8(bytes).map_err(|e| e.to_string())
    };
    let key = minisign_verify::PublicKey::decode(&decode(PUBKEY)?).map_err(|e| e.to_string())?;
    let sig = minisign_verify::Signature::decode(&decode(signature_b64)?).map_err(|e| e.to_string())?;
    key.verify(data, &sig, true)
        .map_err(|_| "Файл не прошёл проверку подписи: установка отменена. Попробуйте позже.".to_string())
}

#[tauri::command]
async fn install(app: AppHandle, dir: String, desktop: bool) -> Result<String, String> {
    let dir = PathBuf::from(dir.trim());
    if !dir.is_absolute() {
        return Err("Выберите папку для установки".into());
    }
    let latest = fetch_latest().await?;
    let platform = latest
        .platforms
        .get("windows-x86_64-nsis")
        .or_else(|| latest.platforms.get("windows-x86_64"))
        .ok_or("В релизе нет версии для Windows")?;

    // Скачиваем в память (это несколько мегабайт), показывая прогресс.
    let resp = http()?
        .get(&platform.url)
        .send()
        .await
        .map_err(|_| "Не удалось скачать лаунчер. Проверьте интернет.".to_string())?;
    if !resp.status().is_success() {
        return Err(format!("GitHub ответил ошибкой {}", resp.status().as_u16()));
    }
    let total = resp.content_length().unwrap_or(0);
    let mut data = Vec::with_capacity(total as usize);
    let mut stream = resp.bytes_stream();
    let mut last = Instant::now();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|_| "Загрузка прервалась. Попробуйте ещё раз.".to_string())?;
        data.extend_from_slice(&chunk);
        if last.elapsed() > Duration::from_millis(80) {
            last = Instant::now();
            let _ = app.emit("progress", Progress { stage: "download", done: data.len() as u64, total });
        }
    }
    let _ = app.emit("progress", Progress { stage: "verify", done: 0, total: 0 });
    verify(&data, &platform.signature)?;

    let installer = std::env::temp_dir().join(format!("hearth-launcher-{}-setup.exe", latest.version));
    tokio::fs::write(&installer, &data).await.map_err(|e| format!("Не удалось сохранить файл: {e}"))?;
    let _ = app.emit("progress", Progress { stage: "install", done: 0, total: 0 });

    // NSIS: `/S` — без окон, `/D=` — папка, строго последним и без кавычек.
    let installer_for_task = installer.clone();
    let target = dir.clone();
    let status = tokio::task::spawn_blocking(move || {
        let mut cmd = std::process::Command::new(&installer_for_task);
        cmd.arg("/S");
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.raw_arg(format!("/D={}", target.display()));
            cmd.creation_flags(0x0800_0000);
        }
        cmd.status()
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| format!("Не удалось запустить установку: {e}"))?;
    let _ = tokio::fs::remove_file(&installer).await;
    if !status.success() {
        return Err(format!("Установка завершилась с ошибкой (код {:?})", status.code()));
    }

    let exe = dir.join(EXE);
    if !exe.is_file() {
        return Err("Установка прошла, но лаунчер не найден в выбранной папке".into());
    }
    // Стандартный установщик всегда кладёт ярлык на рабочий стол; убираем, если просили без него.
    if !desktop {
        if let Some(desk) = dirs::desktop_dir() {
            let _ = std::fs::remove_file(desk.join(format!("{PRODUCT}.lnk")));
        }
    }
    Ok(exe.to_string_lossy().into_owned())
}

#[tauri::command]
fn launch(app: AppHandle, exe: String) -> Result<(), String> {
    let exe = PathBuf::from(exe);
    std::process::Command::new(&exe)
        .current_dir(exe.parent().unwrap_or(Path::new(".")))
        .spawn()
        .map_err(|e| format!("Не удалось запустить лаунчер: {e}"))?;
    app.exit(0);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::verify;

    /// Настоящий релиз из `release/v*/` (если он собран на этой машине):
    /// подлинный файл проходит проверку, изменённый на один байт — нет.
    #[test]
    fn signature_accepts_release_and_rejects_tampered_file() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../release");
        let Some(dir) = std::fs::read_dir(&root).ok().and_then(|mut d| d.next()).and_then(|e| e.ok()) else {
            eprintln!("нет собранного релиза в {}, пропускаю", root.display());
            return;
        };
        let latest: serde_json::Value =
            serde_json::from_slice(&std::fs::read(dir.path().join("latest.json")).unwrap()).unwrap();
        let sig = latest["platforms"]["windows-x86_64"]["signature"].as_str().unwrap();
        let exe = std::fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .find(|e| e.file_name().to_string_lossy().ends_with("-setup.exe"))
            .unwrap();
        let mut data = std::fs::read(exe.path()).unwrap();
        assert!(verify(&data, sig).is_ok(), "подлинный установщик должен пройти проверку");
        let middle = data.len() / 2;
        data[middle] ^= 0xff;
        assert!(verify(&data, sig).is_err(), "изменённый установщик не должен пройти проверку");
    }
}

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .invoke_handler(tauri::generate_handler![info, latest, pick_dir, install, launch])
        .run(tauri::generate_context!())
        .expect("не удалось запустить установщик");
}

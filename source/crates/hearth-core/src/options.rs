//! Настройки игры в `options.txt` сборки, которые задаёт лаунчер:
//! язык и полный экран (только при первом запуске, дальше их меняет игрок в
//! игре) и полноэкранное разрешение (перед каждым запуском — его выбирают в лаунчере).
//!
//! Формат файла: строки `ключ:значение`; всё, чего лаунчер не касается,
//! остаётся как было.

use std::path::Path;

use crate::error::Result;
use crate::fsx;

/// Что лаунчер записывает в `options.txt` перед запуском.
pub struct GameOptions<'a> {
    /// Версия игры: от неё зависит формат записи режима экрана.
    pub game_version: &'a str,
    /// Язык — только если `options.txt` ещё нет (первый запуск сборки).
    pub language: Option<&'a str>,
    /// Режим экрана; `None` — не трогать, как оставил игрок.
    pub fullscreen: Option<bool>,
    /// Разрешение для полноэкранного режима; `None` — как у монитора.
    pub resolution: Option<(u32, u32)>,
    /// Не показывать экран «Специальные возможности» первого запуска: пока он
    /// открыт, игра не заходит на сервер.
    pub skip_onboarding: bool,
}

/// С 26.3 игра работает через SDL3 и хранит режим экрана в JSON, раньше —
/// строкой `2560x1440@144:24`.
fn json_video_mode(game_version: &str) -> bool {
    let parts: Vec<u32> = game_version.split(['.', '-']).map_while(|p| p.parse().ok()).collect();
    match parts.as_slice() {
        [major, ..] if *major > 26 => true,
        [26, minor, ..] => *minor >= 3,
        _ => false,
    }
}

/// Значение `fullscreenResolution` в формате этой версии игры.
/// Игра принимает только режим, который монитор действительно умеет, поэтому
/// частоту берём у текущего режима экрана. Не узнали частоту — не трогаем.
fn fullscreen_resolution(game_version: &str, res: Option<(u32, u32)>) -> Option<String> {
    let (w, h) = res?;
    let hz = display_refresh_rate()?;
    Some(if json_video_mode(game_version) {
        format!(r#"{{"width":{w},"height":{h},"red_bits":8,"green_bits":8,"blue_bits":8,"refresh_rate":{hz}.0}}"#)
    } else {
        format!("{w}x{h}@{hz}:24")
    })
}

/// Что переносим из сборки в сборку: настройки игры и список серверов.
const CARRIED: [&str; 2] = ["options.txt", "servers.dat"];

/// Копирует настройки игры и список серверов из `from` в `to`, если в `to`
/// их ещё нет (у модпака могут быть свои — они важнее). Возвращает, что скопировано.
pub async fn carry_over(from: &Path, to: &Path) -> Result<Vec<&'static str>> {
    let mut copied = Vec::new();
    for name in CARRIED {
        let (src, dst) = (from.join(name), to.join(name));
        if src.is_file() && !dst.exists() {
            // Целиком или никак: обрезанный файл остался бы в сборке навсегда.
            fsx::write_atomic(&dst, &tokio::fs::read(&src).await?).await?;
            copied.push(name);
        }
    }
    Ok(copied)
}

pub async fn sync(path: &Path, opts: &GameOptions<'_>) -> Result<()> {
    // Работаем с байтами: старые версии пишут файл в кодировке Windows.
    let existing = match tokio::fs::read(path).await {
        Ok(bytes) => Some(bytes),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        // Файл занят: лучше не применить свои настройки, чем стереть все чужие.
        Err(e) => {
            tracing::warn!("Не удалось прочитать {}: {e}", path.display());
            return Ok(());
        }
    };
    let mut lines: Vec<Vec<u8>> = existing
        .as_deref()
        .unwrap_or_default()
        .split(|b| *b == b'\n')
        .map(|l| l.strip_suffix(b"\r").unwrap_or(l).to_vec())
        .filter(|l| !l.is_empty())
        .collect();

    // Настройки могли перейти из сборки с другой версией игры, а коды языков в них
    // пишутся по-разному: чужой код игра не узнает и включит английский.
    for line in &mut lines {
        let lang = line.strip_prefix(b"lang:").and_then(|l| std::str::from_utf8(l).ok()).map(str::trim);
        if let Some(lang) = lang.filter(|l| l.contains('_')) {
            *line = format!("lang:{}", crate::instances::lang_code(opts.game_version, lang)).into_bytes();
        }
    }

    let mut set = |key: &str, value: Option<String>| {
        let prefix = format!("{key}:");
        lines.retain(|l| !l.starts_with(prefix.as_bytes()));
        if let Some(v) = value {
            lines.push(format!("{prefix}{v}").into_bytes());
        }
    };
    if existing.is_none() {
        if let Some(lang) = opts.language {
            set("lang", Some(lang.to_string()));
        }
    }
    if let Some(fullscreen) = opts.fullscreen {
        set("fullscreen", Some(fullscreen.to_string()));
    }
    let resolution = fullscreen_resolution(opts.game_version, opts.resolution);
    // Разрешение выбрано, но частоту экрана не узнать (так на Mac): не трогаем.
    if resolution.is_some() || opts.resolution.is_none() {
        set("fullscreenResolution", resolution);
    }
    if opts.skip_onboarding {
        set("onboardAccessibility", Some("false".to_string()));
    }

    let mut data = lines.join(&b'\n');
    data.push(b'\n');
    if existing.as_deref() == Some(data.as_slice()) {
        return Ok(());
    }
    // «Только чтение» ставят, чтобы закрепить настройки: играть это не мешает.
    if let Err(e) = fsx::write_atomic(path, &data).await {
        tracing::warn!("Не удалось записать {}: {e}", path.display());
    }
    Ok(())
}

/// Частота текущего режима основного монитора (Гц).
#[cfg(windows)]
fn display_refresh_rate() -> Option<u32> {
    use windows::Win32::Graphics::Gdi::{DEVMODEW, ENUM_CURRENT_SETTINGS, EnumDisplaySettingsW};
    use windows::core::PCWSTR;

    let mut mode = DEVMODEW { dmSize: std::mem::size_of::<DEVMODEW>() as u16, ..Default::default() };
    let ok = unsafe { EnumDisplaySettingsW(PCWSTR::null(), ENUM_CURRENT_SETTINGS, &mut mode) };
    (ok.as_bool() && mode.dmDisplayFrequency > 1).then_some(mode.dmDisplayFrequency)
}

#[cfg(not(windows))]
fn display_refresh_rate() -> Option<u32> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn keeps_other_options_and_replaces_ours() {
        let dir = std::env::temp_dir().join(format!("hearth-options-{}", std::process::id()));
        let path = dir.join("options.txt");
        tokio::fs::create_dir_all(&dir).await.unwrap();
        tokio::fs::write(&path, "lang:en_us\nfullscreen:true\nrenderDistance:24\nonboardAccessibility:true\n").await.unwrap();

        sync(&path, &GameOptions { game_version: "26.3", language: Some("ru_ru"), fullscreen: Some(false), resolution: None, skip_onboarding: false })
            .await
            .unwrap();
        let text = tokio::fs::read_to_string(&path).await.unwrap();
        assert!(text.contains("lang:en_us"), "язык игрока не трогаем: {text}");
        assert!(text.contains("renderDistance:24"));
        assert!(text.contains("fullscreen:false"));
        assert!(!text.contains("fullscreen:true"));
        assert!(!text.contains("fullscreenResolution"));

        // Не первый запуск: режим экрана, выбранный в игре, остаётся.
        assert!(text.contains("onboardAccessibility:true"), "без сервера экран первого запуска не трогаем");
        sync(&path, &GameOptions { game_version: "26.3", language: None, fullscreen: None, resolution: None, skip_onboarding: true })
            .await
            .unwrap();
        let text = tokio::fs::read_to_string(&path).await.unwrap();
        assert!(text.contains("fullscreen:false"), "выбор игрока не трогаем: {text}");
        assert!(text.contains("onboardAccessibility:false") && !text.contains("onboardAccessibility:true"));

        tokio::fs::remove_file(&path).await.unwrap();
        sync(&path, &GameOptions { game_version: "26.3", language: Some("ru_ru"), fullscreen: Some(true), resolution: None, skip_onboarding: false })
            .await
            .unwrap();
        let text = tokio::fs::read_to_string(&path).await.unwrap();
        assert!(text.contains("lang:ru_ru"), "первый запуск: язык ставим");
        assert!(text.contains("fullscreen:true"));
        let _ = tokio::fs::remove_dir_all(&dir).await;
    }
}

#[cfg(test)]
mod encoding_tests {
    use super::*;

    /// 1.8.9 на русской Windows: имя ресурспака в cp1251 — не UTF-8.
    #[tokio::test]
    async fn keeps_non_utf8_options() {
        let dir = std::env::temp_dir().join(format!("hearth-options-enc-{}", std::process::id()));
        tokio::fs::create_dir_all(&dir).await.unwrap();
        let path = dir.join("options.txt");
        tokio::fs::write(&path, b"key_key.forward:17\r\nresourcePacks:[\"\xcf\xe0\xea.zip\"]\r\n").await.unwrap();
        let opts = GameOptions { game_version: "1.8.9", language: Some("ru_ru"), fullscreen: Some(true), resolution: None, skip_onboarding: false };
        sync(&path, &opts).await.unwrap();
        let data = tokio::fs::read(&path).await.unwrap();
        assert_eq!(data, b"key_key.forward:17\nresourcePacks:[\"\xcf\xe0\xea.zip\"]\nfullscreen:true\n");
        let _ = tokio::fs::remove_dir_all(&dir).await;
    }
}

#[cfg(test)]
mod carry_tests {
    use super::carry_over;

    #[tokio::test]
    async fn copies_only_missing_files() {
        let root = std::env::temp_dir().join(format!("hearth-carry-{}", std::process::id()));
        let (from, to) = (root.join("old"), root.join("new"));
        tokio::fs::create_dir_all(&from).await.unwrap();
        tokio::fs::create_dir_all(&to).await.unwrap();
        tokio::fs::write(from.join("options.txt"), "fov:0.5\n").await.unwrap();
        tokio::fs::write(from.join("servers.dat"), "old servers").await.unwrap();
        // У модпака свой список серверов: его не трогаем.
        tokio::fs::write(to.join("servers.dat"), "friend server").await.unwrap();

        let copied = carry_over(&from, &to).await.unwrap();
        assert_eq!(copied, ["options.txt"]);
        assert_eq!(tokio::fs::read_to_string(to.join("options.txt")).await.unwrap(), "fov:0.5\n");
        assert_eq!(tokio::fs::read_to_string(to.join("servers.dat")).await.unwrap(), "friend server");
        let _ = tokio::fs::remove_dir_all(&root).await;
    }
}

#[cfg(test)]
mod format_tests {
    use super::json_video_mode;

    #[test]
    fn video_mode_format_by_version() {
        assert!(json_video_mode("26.3"));
        assert!(json_video_mode("26.4-snapshot-2"));
        assert!(json_video_mode("27.1"));
        assert!(!json_video_mode("26.2"));
        assert!(!json_video_mode("1.21.4"));
    }
}

//! Мелкие файловые помощники.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// Пишет файл через временный и переименование, чтобы при сбое не остался
/// наполовину записанный `server.json` или `config.json`.
pub async fn write_atomic(path: &Path, data: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    let tmp = tmp_path(path);
    let result = match write_synced(&tmp, data).await {
        Ok(()) => rename_with_retry(&tmp, path).await,
        Err(e) => Err(e),
    };
    if result.is_err() {
        let _ = tokio::fs::remove_file(&tmp).await;
    }
    result
}

/// Дописывает до самого диска: иначе после отключения света на месте настроек
/// сборки оказался бы файл из нулей.
async fn write_synced(path: &Path, data: &[u8]) -> std::io::Result<()> {
    use tokio::io::AsyncWriteExt;
    let mut file = tokio::fs::File::create(path).await?;
    file.write_all(data).await?;
    file.sync_all().await
}

/// То же для кода внутри `spawn_blocking`.
pub fn write_atomic_sync(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let tmp = tmp_path(path);
    let write = || -> std::io::Result<()> {
        use std::io::Write;
        let mut file = std::fs::File::create(&tmp)?;
        file.write_all(data)?;
        file.sync_all()
    };
    let result = write().and_then(|()| rename_with_retry_sync(&tmp, path));
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// Имя каждый раз новое: две записи одного файла не должны портить друг другу временный.
fn tmp_path(path: &Path) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let mut name = path
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_default();
    name.push(format!(".{}-{}.tmp", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    path.with_file_name(name)
}

/// Файл занят другой программой. На Windows это не только «Отказано в доступе»,
/// но и коды 32 и 33 (`ERROR_SHARING_VIOLATION`, `ERROR_LOCK_VIOLATION`).
fn is_locked(e: &std::io::Error) -> bool {
    e.kind() == std::io::ErrorKind::PermissionDenied || (cfg!(windows) && matches!(e.raw_os_error(), Some(32 | 33)))
}

/// На Windows антивирус или индексатор иногда держат только что созданный
/// файл, и переименование падает. Пробуем несколько раз.
pub async fn rename_with_retry(from: &Path, to: &Path) -> std::io::Result<()> {
    let mut attempt = 0;
    loop {
        match tokio::fs::rename(from, to).await {
            Ok(()) => return Ok(()),
            Err(e) if attempt < 10 && is_locked(&e) => {
                attempt += 1;
                tokio::time::sleep(Duration::from_millis(300)).await;
            }
            Err(e) => return Err(e),
        }
    }
}

/// Синхронный вариант для кода внутри `spawn_blocking`.
pub fn rename_with_retry_sync(from: &Path, to: &Path) -> std::io::Result<()> {
    let mut attempt = 0;
    loop {
        match std::fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(e) if attempt < 10 && is_locked(&e) => {
                attempt += 1;
                std::thread::sleep(Duration::from_millis(300));
            }
            Err(e) => return Err(e),
        }
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    /// Антивирус держит файл без права удаления: ждём, а не падаем.
    #[test]
    fn waits_for_locked_file() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = std::env::temp_dir().join(format!("hearth-fsx-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (from, to) = (dir.join("a.part"), dir.join("a"));
        std::fs::write(&from, "x").unwrap();
        let lock = std::fs::OpenOptions::new().read(true).share_mode(1).open(&from).unwrap();
        let release = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(400));
            drop(lock);
        });
        rename_with_retry_sync(&from, &to).unwrap();
        release.join().unwrap();
        assert!(to.is_file());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

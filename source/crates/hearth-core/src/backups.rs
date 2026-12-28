//! Копии миров сборки: только по кнопке (сами не делаются, чтобы не занимать
//! место). Копия — zip папки `saves` в `instances\<id>\backups\`.
//!
//! Восстановление не стирает текущие миры: папка `saves` уходит в корзину
//! Windows, и её можно вернуть, если восстановили не ту копию.

use std::io::Write;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::error::{Error, Result};
use crate::instances::{now, recycle_dir};
use crate::Launcher;

const PREFIX: &str = "worlds-";

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct WorldBackup {
    /// Имя файла копии (по нему восстанавливают и удаляют).
    pub file: String,
    /// Когда сделана, секунды Unix.
    pub created_at: u64,
    pub size: u64,
    /// Сколько миров внутри.
    pub worlds: u32,
}

fn check_name(file: &str) -> Result<()> {
    if !file.starts_with(PREFIX) || !file.ends_with(".zip") || file.contains(['/', '\\']) || file.contains("..") {
        return Err(Error::InvalidInput(format!("Некорректное имя копии: {file}")));
    }
    Ok(())
}

/// Миры — папки внутри `saves` с `level.dat`.
fn count_worlds(saves: &Path) -> u32 {
    std::fs::read_dir(saves)
        .map(|it| it.flatten().filter(|e| e.path().join("level.dat").is_file()).count() as u32)
        .unwrap_or(0)
}

fn zip_dir(dir: &Path, dest: &Path) -> Result<()> {
    let tmp = dest.with_extension("zip.part");
    let file = std::fs::File::create(&tmp)?;
    let mut zip = zip::ZipWriter::new(std::io::BufWriter::new(file));
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .large_file(true);
    let result: Result<()> = (|| {
        let mut stack = vec![dir.to_path_buf()];
        while let Some(current) = stack.pop() {
            for entry in std::fs::read_dir(&current)? {
                // Не прочитали файл — копия неполная, лучше сказать об этом сразу.
                let path = entry?.path();
                let rel = path.strip_prefix(dir).expect("inside dir").to_string_lossy().replace(std::path::MAIN_SEPARATOR, "/");
                if path.is_dir() {
                    zip.add_directory(format!("{rel}/"), options)?;
                    stack.push(path);
                } else {
                    // session.lock держит запущенная игра; в копии он не нужен.
                    if rel.ends_with("session.lock") {
                        continue;
                    }
                    let mut file = std::fs::File::open(&path)?;
                    zip.start_file(rel, options)?;
                    std::io::copy(&mut file, &mut zip)?;
                }
            }
        }
        zip.finish()?.flush()?;
        Ok(())
    })();
    if let Err(e) = result {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    crate::fsx::rename_with_retry_sync(&tmp, dest)?;
    Ok(())
}

/// Восстановление оборвали, когда прежние миры уже отложили, а новые ещё не
/// встали: возвращает прежние, иначе игра показала бы пустой список миров.
pub(crate) fn rescue_saves(game: &Path) {
    let saves = game.join("saves");
    if saves.exists() || !game.join("saves.restoring").exists() {
        return;
    }
    let old = std::fs::read_dir(game)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("saves.old-")))
        .max();
    if let Some(old) = old {
        tracing::warn!("Восстановление миров не закончилось: возвращаю прежние");
        let _ = crate::fsx::rename_with_retry_sync(&old, &saves);
    }
}

/// Ставит `fresh` на место `saves`, прежние миры — в корзину. Если поменять не
/// вышло, возвращает прежние миры на место.
fn swap_saves(saves: &Path, fresh: &Path) -> Result<()> {
    let old = saves.with_file_name(format!("saves.old-{}", now()));
    if saves.exists() {
        crate::fsx::rename_with_retry_sync(saves, &old)?;
    }
    if let Err(e) = crate::fsx::rename_with_retry_sync(fresh, saves) {
        if old.exists() {
            let _ = crate::fsx::rename_with_retry_sync(&old, saves);
        }
        return Err(e.into());
    }
    if old.exists() {
        // Миры уже восстановлены: прежние просто останутся рядом в папке сборки.
        if let Err(e) = recycle_dir(&old) {
            tracing::warn!("Прежние миры остались в {}: {e}", old.display());
        }
    }
    Ok(())
}

impl Launcher {
    fn backups_dir(&self, id: &str) -> PathBuf {
        self.instance_dir(id).join("backups")
    }

    /// Копии миров сборки, новые сверху.
    pub async fn list_backups(&self, id: &str) -> Result<Vec<WorldBackup>> {
        let dir = self.backups_dir(id);
        tokio::task::spawn_blocking(move || {
            let mut list: Vec<WorldBackup> = std::fs::read_dir(&dir)
                .map(|it| it.flatten().collect::<Vec<_>>())
                .unwrap_or_default()
                .into_iter()
                .filter_map(|e| {
                    let file = e.file_name().to_string_lossy().into_owned();
                    check_name(&file).ok()?;
                    let meta = e.metadata().ok()?;
                    let created_at = meta
                        .modified()
                        .ok()?
                        .duration_since(std::time::UNIX_EPOCH)
                        .ok()?
                        .as_secs();
                    let worlds = zip::ZipArchive::new(std::fs::File::open(e.path()).ok()?)
                        .map(|z| {
                            z.file_names()
                                .flatten()
                                .filter(|n| n.ends_with("/level.dat") && n.matches('/').count() == 1)
                                .count()
                        })
                        .unwrap_or(0) as u32;
                    Some(WorldBackup { file, created_at, size: meta.len(), worlds })
                })
                .collect();
            list.sort_by_key(|b| std::cmp::Reverse(b.created_at));
            list
        })
        .await
        .map_err(Error::from)
    }

    /// Сохраняет копию всех миров сборки.
    pub async fn backup_worlds(&self, id: &str) -> Result<WorldBackup> {
        let saves = self.instance_dir(id).join("saves");
        if count_worlds(&saves) == 0 {
            return Err(Error::InvalidInput("В этой сборке пока нет миров".into()));
        }
        let dir = self.backups_dir(id);
        tokio::fs::create_dir_all(&dir).await?;
        let stamp = now();
        let mut name = format!("{PREFIX}{stamp}.zip");
        let mut n = 2;
        while dir.join(&name).exists() {
            name = format!("{PREFIX}{stamp}-{n}.zip");
            n += 1;
        }
        let dest = dir.join(&name);
        let (from, to) = (saves.clone(), dest.clone());
        tokio::task::spawn_blocking(move || zip_dir(&from, &to)).await??;
        let size = tokio::fs::metadata(&dest).await?.len();
        Ok(WorldBackup { file: name, created_at: stamp, size, worlds: count_worlds(&saves) })
    }

    /// Возвращает миры из копии. Текущая папка `saves` уходит в корзину.
    pub async fn restore_backup(&self, id: &str, file: &str) -> Result<()> {
        check_name(file)?;
        let zip_path = self.backups_dir(id).join(file);
        if !zip_path.is_file() {
            return Err(Error::other("Копия не найдена"));
        }
        let game = self.instance_dir(id);
        let saves = game.join("saves");
        let tmp = game.join("saves.restoring");
        tokio::task::spawn_blocking(move || -> Result<()> {
            rescue_saves(&game);
            if tmp.exists() {
                std::fs::remove_dir_all(&tmp)?;
            }
            std::fs::create_dir_all(&tmp)?;
            if let Err(e) = zip::ZipArchive::new(std::fs::File::open(&zip_path)?)?.extract(&tmp) {
                let _ = std::fs::remove_dir_all(&tmp);
                return Err(e.into());
            }
            swap_saves(&saves, &tmp).inspect_err(|_| {
                let _ = std::fs::remove_dir_all(&tmp);
            })
        })
        .await?
    }

    /// Убирает копию в корзину.
    pub async fn delete_backup(&self, id: &str, file: &str) -> Result<()> {
        check_name(file)?;
        let path = self.backups_dir(id).join(file);
        tokio::task::spawn_blocking(move || recycle_dir(&path)).await?
    }
}

#[cfg(test)]
mod tests {
    use super::{check_name, rescue_saves, swap_saves, zip_dir};

    #[test]
    fn interrupted_restore_returns_worlds() {
        let game = std::env::temp_dir().join(format!("hearth-rescue-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&game);
        std::fs::create_dir_all(game.join("saves.old-5/World")).unwrap();
        // Папку без следов восстановления не трогаем: миры мог убрать сам игрок.
        rescue_saves(&game);
        assert!(!game.join("saves").exists());
        std::fs::create_dir_all(game.join("saves.restoring")).unwrap();
        rescue_saves(&game);
        assert!(game.join("saves/World").is_dir());
        let _ = std::fs::remove_dir_all(&game);
    }

    #[test]
    fn backup_names() {
        assert!(check_name("worlds-1795515263.zip").is_ok());
        assert!(check_name("worlds-1795515263-2.zip").is_ok());
        assert!(check_name("../worlds-1.zip").is_err());
        assert!(check_name("options.txt").is_err());
    }

    /// Новые миры поставить не вышло: прежние должны остаться на месте.
    #[test]
    fn failed_swap_keeps_worlds() {
        let root = std::env::temp_dir().join(format!("hearth-swap-test-{}", std::process::id()));
        let saves = root.join("saves");
        std::fs::create_dir_all(saves.join("World")).unwrap();
        assert!(swap_saves(&saves, &root.join("нет такой папки")).is_err());
        assert!(saves.join("World").is_dir());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn zips_and_restores_tree() {
        let root = std::env::temp_dir().join(format!("hearth-backup-test-{}", std::process::id()));
        let saves = root.join("saves");
        std::fs::create_dir_all(saves.join("World 1/region")).unwrap();
        std::fs::write(saves.join("World 1/level.dat"), b"level").unwrap();
        std::fs::write(saves.join("World 1/region/r.0.0.mca"), vec![7u8; 10_000]).unwrap();
        std::fs::write(saves.join("World 1/session.lock"), b"lock").unwrap();
        let dest = root.join("worlds-1.zip");
        zip_dir(&saves, &dest).unwrap();

        let out = root.join("out");
        zip::ZipArchive::new(std::fs::File::open(&dest).unwrap()).unwrap().extract(&out).unwrap();
        assert_eq!(std::fs::read(out.join("World 1/level.dat")).unwrap(), b"level");
        assert_eq!(std::fs::read(out.join("World 1/region/r.0.0.mca")).unwrap().len(), 10_000);
        assert!(!out.join("World 1/session.lock").exists());
        let _ = std::fs::remove_dir_all(&root);
    }
}

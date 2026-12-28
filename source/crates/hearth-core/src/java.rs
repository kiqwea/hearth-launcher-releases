//! Java: выбор версии под игру и установка Eclipse Temurin из Adoptium API.
//!
//! JRE лежат в `<данные лаунчера>\java\<major>\`, системная Java не нужна.
//! На Windows Temurin приходит zip-архивом, на macOS — tar.gz с бандлом
//! `Contents/Home`; в `java/<major>` кладём содержимое `Home`.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::fsx;
use crate::net::{Checksum, Http};

const SERVICE: &str = "Adoptium";
const META_FILE: &str = "hearth-java.json";

/// Имя ОС в терминах Adoptium API.
const ADOPTIUM_OS: &str = if cfg!(windows) {
    "windows"
} else if cfg!(target_os = "macos") {
    "mac"
} else {
    "linux"
};

/// Какой архив брать: на Windows zip, на остальных tar.gz
/// (в нём сохраняются права на запуск и симлинки).
const ARCHIVE_EXT: &str = if cfg!(windows) { ".zip" } else { ".tar.gz" };

/// LTS-версии Temurin, на которые можно перейти, если точной версии нет
/// (например, Java 16 для 1.17 больше не публикуется, берём 17).
const LTS: [u32; 5] = [8, 11, 17, 21, 25];

/// Запасная таблица на случай, когда ни API ядра, ни Mojang не сказали, какая Java нужна.
pub fn fallback_major(game: &str) -> u32 {
    let base = game.split(['-', ' ']).next().unwrap_or(game);
    let parts: Vec<u32> = base.split('.').map(|p| p.parse().unwrap_or(0)).collect();
    match parts.as_slice() {
        // Новая нумерация Mojang: 26.1, 26.2...
        [major, ..] if *major >= 26 => 25,
        [1, minor, rest @ ..] => {
            let patch = rest.first().copied().unwrap_or(0);
            match (*minor, patch) {
                (m, _) if m >= 21 => 21,
                (20, p) if p >= 5 => 21,
                (m, _) if m >= 18 => 17,
                (17, _) => 16,
                _ => 8,
            }
        }
        // Снапшоты старого формата (24w14a) и всё непонятное.
        _ => 21,
    }
}

/// Порядок перебора: сначала ровно нужная версия, потом более новые LTS.
pub fn candidates(required: u32) -> Vec<u32> {
    let mut list = vec![required];
    list.extend(LTS.iter().copied().filter(|v| *v > required));
    list
}

/// Флаги сборщика мусора для клиента: те же, что ставит официальный лаунчер.
/// Короткие паузы G1 важнее пропускной способности, иначе игра «подтормаживает».
pub fn default_jvm_flags() -> Vec<String> {
    [
        "-XX:+UnlockExperimentalVMOptions",
        "-XX:+UseG1GC",
        "-XX:G1NewSizePercent=20",
        "-XX:G1ReservePercent=20",
        "-XX:MaxGCPauseMillis=50",
        "-XX:G1HeapRegionSize=32M",
    ]
    .into_iter()
    .map(String::from)
    .collect()
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct InstalledJava {
    pub major: u32,
    /// Например `jdk-21.0.13.1+2`.
    pub release: String,
    /// `jre` или `jdk`.
    pub image: String,
}

#[derive(Deserialize, Debug)]
struct Asset {
    binary: Binary,
    release_name: String,
}

#[derive(Deserialize, Debug)]
struct Binary {
    image_type: String,
    package: Package,
}

#[derive(Deserialize, Debug)]
struct Package {
    name: String,
    link: String,
    checksum: Option<String>,
}

pub struct JavaManager {
    root: PathBuf,
    downloads: PathBuf,
    http: Http,
    install_lock: Arc<tokio::sync::Mutex<()>>,
}

impl JavaManager {
    pub fn new(root: PathBuf, cache_dir: &Path, http: Http) -> Self {
        Self {
            root,
            downloads: cache_dir.join("downloads"),
            http,
            install_lock: Arc::default(),
        }
    }

    pub fn exe(&self, major: u32) -> PathBuf {
        let name = if cfg!(windows) { "java.exe" } else { "java" };
        self.root.join(major.to_string()).join("bin").join(name)
    }

    /// `javaw.exe`: та же Java, но без окна консоли. Ей и запускаем игру.
    pub fn exe_windowless(&self, major: u32) -> PathBuf {
        let javaw = self.root.join(major.to_string()).join("bin").join("javaw.exe");
        if cfg!(windows) && javaw.is_file() {
            javaw
        } else {
            self.exe(major)
        }
    }

    pub fn is_installed(&self, major: u32) -> bool {
        self.exe(major).is_file() && self.root.join(major.to_string()).join(META_FILE).is_file()
    }

    pub fn installed(&self) -> Vec<InstalledJava> {
        let Ok(entries) = std::fs::read_dir(&self.root) else {
            return Vec::new();
        };
        let mut list: Vec<InstalledJava> = entries
            .flatten()
            .filter_map(|e| std::fs::read_to_string(e.path().join(META_FILE)).ok())
            .filter_map(|text| serde_json::from_str::<InstalledJava>(&text).ok())
            .filter(|j| self.exe(j.major).is_file())
            .collect();
        list.sort_by_key(|j| j.major);
        list
    }

    /// Гарантирует, что подходящая Java установлена, и возвращает её версию и путь к java.exe.
    pub async fn ensure(
        &self,
        required: u32,
        mut progress: impl FnMut(u64, Option<u64>) + Send,
    ) -> Result<(u32, PathBuf)> {
        let guard = self.install_lock.clone().lock_owned().await;
        for major in candidates(required) {
            if self.is_installed(major) {
                return Ok((major, self.exe(major)));
            }
            let asset = match self.find_asset(major).await {
                Ok(a) => a,
                // Без интернета: подойдёт уже установленная более новая Java. Кроме
                // игр на Java 8: на новой они падают, понятнее сказать про сеть.
                // Сервис закрыт для страны или ответил ерундой — то же самое.
                Err(e) => {
                    return candidates(required)
                        .into_iter()
                        .find(|m| required > 8 && self.is_installed(*m))
                        .map(|m| (m, self.exe(m)))
                        .ok_or(e);
                }
            };
            if let Some(asset) = asset {
                self.install(major, asset, guard, &mut progress).await?;
                return Ok((major, self.exe(major)));
            }
            tracing::info!("Temurin {major} для {ADOPTIUM_OS} не найден, пробую более новую LTS");
        }
        Err(Error::JavaUnavailable(required))
    }

    async fn find_asset(&self, major: u32) -> Result<Option<Asset>> {
        let arch = match std::env::consts::ARCH {
            "aarch64" => "aarch64",
            "x86" => "x32",
            _ => "x64",
        };
        for image in ["jre", "jdk"] {
            let url = format!(
                "https://api.adoptium.net/v3/assets/latest/{major}/hotspot?architecture={arch}&image_type={image}&os={ADOPTIUM_OS}&vendor=eclipse"
            );
            let assets: Vec<Asset> = match self.http.get_json(SERVICE, &url).await {
                Ok(a) => a,
                Err(e) if e.is_not_found() => Vec::new(),
                Err(e) => return Err(e),
            };
            if let Some(asset) = pick_archive(assets, ARCHIVE_EXT) {
                return Ok(Some(asset));
            }
        }
        Ok(None)
    }

    async fn install(
        &self,
        major: u32,
        asset: Asset,
        guard: tokio::sync::OwnedMutexGuard<()>,
        progress: &mut (impl FnMut(u64, Option<u64>) + Send),
    ) -> Result<()> {
        tracing::info!("Устанавливаю Java {major}: {}", asset.release_name);
        let archive_path = self.downloads.join(&asset.binary.package.name);
        let checksum = asset.binary.package.checksum.clone().map(Checksum::Sha256);
        self.http
            .download(&asset.binary.package.link, &archive_path, checksum.as_ref(), |d, t| progress(d, t))
            .await?;

        let root = self.root.clone();
        let meta = InstalledJava {
            major,
            release: asset.release_name.clone(),
            image: asset.binary.image_type.clone(),
        };
        let archive_for_task = archive_path.clone();
        // Распаковку отмена не прерывает: пока она идёт, замок держит она, иначе
        // повторный запуск распаковывал бы в ту же папку.
        tokio::task::spawn_blocking(move || {
            let _guard = guard;
            extract_jre(&archive_for_task, &root, &meta)
        })
        .await??;
        let _ = tokio::fs::remove_file(&archive_path).await;
        Ok(())
    }
}

/// Первый пакет нужного вида. Если API отдаст что-то ещё (установщик .pkg/.msi),
/// он не подойдёт.
fn pick_archive(assets: Vec<Asset>, ext: &str) -> Option<Asset> {
    assets.into_iter().find(|a| a.binary.package.name.ends_with(ext))
}

/// Папка Java внутри распакованного архива: та, где лежит `bin`.
/// Windows: `jdk-21.0.13.1+2-jre/bin`; macOS: `jdk-21.0.13.1+2-jre/Contents/Home/bin`.
fn find_java_home(tmp: &Path) -> Option<PathBuf> {
    let dirs: Vec<PathBuf> = std::fs::read_dir(tmp)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    let mut tops = vec![tmp.to_path_buf()];
    if let [single] = dirs.as_slice() {
        tops.insert(0, single.clone());
    }
    tops.into_iter()
        .flat_map(|top| [top.clone(), top.join("Contents").join("Home")])
        .find(|home| home.join("bin").is_dir())
}

fn unpack_archive(archive_path: &Path, dest: &Path) -> Result<()> {
    let name = archive_path.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    let file = std::fs::File::open(archive_path)?;
    if name.ends_with(".tar.gz") || name.ends_with(".tgz") {
        // tar сам отбрасывает пути с `..` и сохраняет права на запуск и симлинки
        // (на macOS без них `bin/java` не запустится, а `libjli.dylib` — симлинк).
        let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(std::io::BufReader::new(file)));
        archive.set_preserve_mtime(true);
        archive.unpack(dest)?;
    } else {
        zip::ZipArchive::new(file)?.extract(dest)?;
    }
    Ok(())
}

/// Распаковывает архив Temurin в `root/<major>`. Внутри архива одна папка
/// вида `jdk-21.0.13.1+2-jre`; её содержимое (на macOS — содержимое
/// `Contents/Home`) и становится `root/<major>`.
fn extract_jre(archive_path: &Path, root: &Path, meta: &InstalledJava) -> Result<()> {
    let tmp = root.join(format!(".tmp-{}", meta.major));
    let dest = root.join(meta.major.to_string());
    if tmp.exists() {
        std::fs::remove_dir_all(&tmp)?;
    }
    std::fs::create_dir_all(&tmp)?;

    if let Err(e) = unpack_archive(archive_path, &tmp) {
        let _ = std::fs::remove_dir_all(&tmp);
        return Err(e);
    }
    let Some(content) = find_java_home(&tmp) else {
        let _ = std::fs::remove_dir_all(&tmp);
        return Err(Error::other("Неожиданная структура архива Java: не найдена папка bin"));
    };

    if dest.exists() {
        std::fs::remove_dir_all(&dest)?;
    }
    fsx::rename_with_retry_sync(&content, &dest)?;
    if tmp.exists() {
        let _ = std::fs::remove_dir_all(&tmp);
    }
    let meta_json = serde_json::to_vec_pretty(meta).expect("meta serializes");
    std::fs::write(dest.join(META_FILE), meta_json)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fallback_table_matches_spec() {
        assert_eq!(fallback_major("26.1"), 25);
        assert_eq!(fallback_major("26.4-snapshot-10"), 25);
        assert_eq!(fallback_major("1.21.11"), 21);
        assert_eq!(fallback_major("1.20.5"), 21);
        assert_eq!(fallback_major("1.20.4"), 17);
        assert_eq!(fallback_major("1.18"), 17);
        assert_eq!(fallback_major("1.17.1"), 16);
        assert_eq!(fallback_major("1.16.5"), 8);
        assert_eq!(fallback_major("1.12.2"), 8);
        assert_eq!(fallback_major("24w14a"), 21);
    }

    #[test]
    fn candidates_go_up_to_newer_lts() {
        assert_eq!(candidates(16), [16, 17, 21, 25]);
        assert_eq!(candidates(21), [21, 25]);
        assert_eq!(candidates(8), [8, 11, 17, 21, 25]);
    }

    #[test]
    fn parses_adoptium_asset() {
        let json = r#"[{"binary":{"architecture":"x64","image_type":"jre","os":"windows",
          "package":{"checksum":"e15e","link":"https://github.com/x/OpenJDK21U-jre_x64_windows_hotspot_21.0.13.1_2.zip","name":"OpenJDK21U-jre_x64_windows_hotspot_21.0.13.1_2.zip","size":49108427}},
          "release_name":"jdk-21.0.13.1+2","vendor":"eclipse"}]"#;
        let assets: Vec<Asset> = serde_json::from_str(json).unwrap();
        assert_eq!(assets[0].release_name, "jdk-21.0.13.1+2");
        assert!(assets[0].binary.package.name.ends_with(".zip"));
    }

    fn asset(name: &str) -> Asset {
        serde_json::from_value(serde_json::json!({
            "binary": {"image_type": "jre", "package": {"name": name, "link": format!("https://x/{name}"), "checksum": null}},
            "release_name": "jdk-21.0.5+11"
        }))
        .unwrap()
    }

    #[test]
    fn picks_tar_gz_on_mac_and_zip_on_windows() {
        let list = || {
            vec![
                asset("OpenJDK21U-jre_aarch64_mac_hotspot_21.0.5_11.pkg"),
                asset("OpenJDK21U-jre_aarch64_mac_hotspot_21.0.5_11.tar.gz"),
            ]
        };
        let mac = pick_archive(list(), ".tar.gz").unwrap();
        assert!(mac.binary.package.name.ends_with(".tar.gz"));
        assert!(pick_archive(list(), ".zip").is_none());
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("hearth-java-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Архив как у Temurin для macOS: `jdk-…-jre/Contents/Home/bin/java`.
    fn mac_tar_gz(path: &Path) {
        let gz = flate2::write::GzEncoder::new(std::fs::File::create(path).unwrap(), flate2::Compression::fast());
        let mut tar = tar::Builder::new(gz);
        let mut add = |name: &str, body: &[u8], mode: u32| {
            let mut h = tar::Header::new_gnu();
            h.set_size(body.len() as u64);
            h.set_mode(mode);
            h.set_cksum();
            tar.append_data(&mut h, name, body).unwrap();
        };
        add("jdk-21.0.5+11-jre/Contents/Info.plist", b"<plist/>", 0o644);
        add("jdk-21.0.5+11-jre/Contents/Home/bin/java", b"#!fake", 0o755);
        add("jdk-21.0.5+11-jre/Contents/Home/lib/libjli.dylib", b"lib", 0o644);
        tar.into_inner().unwrap().finish().unwrap();
    }

    #[test]
    fn extracts_mac_bundle_home() {
        let dir = scratch("mac");
        let archive = dir.join("OpenJDK21U-jre_aarch64_mac_hotspot_21.0.5_11.tar.gz");
        mac_tar_gz(&archive);
        let root = dir.join("java");
        std::fs::create_dir_all(&root).unwrap();
        let meta = InstalledJava { major: 21, release: "jdk-21.0.5+11".into(), image: "jre".into() };
        extract_jre(&archive, &root, &meta).unwrap();

        let home = root.join("21");
        assert!(home.join("bin").join("java").is_file());
        assert!(home.join("lib").join("libjli.dylib").is_file());
        assert!(home.join(META_FILE).is_file());
        assert!(!home.join("Contents").exists());
        assert!(!root.join(".tmp-21").exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(home.join("bin").join("java")).unwrap().permissions().mode();
            assert_ne!(mode & 0o111, 0, "java должна остаться исполняемой");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn extracts_windows_zip() {
        let dir = scratch("win");
        let archive = dir.join("OpenJDK21U-jre_x64_windows_hotspot_21.0.5_11.zip");
        {
            let mut zip = zip::ZipWriter::new(std::fs::File::create(&archive).unwrap());
            let opts = zip::write::SimpleFileOptions::default();
            zip.start_file("jdk-21.0.5+11-jre/bin/java.exe", opts).unwrap();
            std::io::Write::write_all(&mut zip, b"MZ").unwrap();
            zip.finish().unwrap();
        }
        let root = dir.join("java");
        std::fs::create_dir_all(&root).unwrap();
        let meta = InstalledJava { major: 21, release: "jdk-21.0.5+11".into(), image: "jre".into() };
        extract_jre(&archive, &root, &meta).unwrap();
        assert!(root.join("21").join("bin").join("java.exe").is_file());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_archive_without_bin() {
        let dir = scratch("bad");
        let archive = dir.join("broken.tar.gz");
        {
            let gz = flate2::write::GzEncoder::new(std::fs::File::create(&archive).unwrap(), flate2::Compression::fast());
            let mut tar = tar::Builder::new(gz);
            let mut h = tar::Header::new_gnu();
            h.set_size(1);
            h.set_mode(0o644);
            h.set_cksum();
            tar.append_data(&mut h, "jdk/readme.txt", &b"x"[..]).unwrap();
            tar.into_inner().unwrap().finish().unwrap();
        }
        let root = dir.join("java");
        std::fs::create_dir_all(&root).unwrap();
        let meta = InstalledJava { major: 17, release: "x".into(), image: "jre".into() };
        assert!(extract_jre(&archive, &root, &meta).is_err());
        assert!(!root.join("17").exists());
        assert!(!root.join(".tmp-17").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

//! Установка версии: JSON, Java, client.jar, библиотеки, ассеты, нативные библиотеки.
//!
//! Всё, что уже скачано и совпадает по размеру, пропускается, поэтому
//! повторный запуск той же версии почти мгновенный.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use futures_util::{TryStreamExt, stream};
use serde::Serialize;

use crate::error::{Error, Result};
use crate::java;
use crate::meta::{self, AssetIndex, Library, MavenName, VersionJson};
use crate::net::Checksum;
use crate::rules::{self, Features};
use crate::Launcher;

/// Сколько файлов качаем одновременно.
const PARALLEL_DOWNLOADS: usize = 32;

#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Stage {
    /// Списки версий и JSON выбранной версии.
    Metadata,
    /// Скачивание Java (done/total в байтах).
    Java,
    /// Игра, библиотеки и ассеты (done/total в байтах).
    Files,
    /// Распаковка нативных библиотек и подготовка ассетов.
    Prepare,
    /// Установщик Forge/NeoForge собирает клиент (пара минут).
    Loader,
    /// Скачивание модов (Sodium + Iris).
    Mods,
    /// Процесс игры запущен, ждём окно.
    Starting,
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Progress {
    pub stage: Stage,
    pub done: u64,
    pub total: u64,
}

impl Progress {
    pub fn new(stage: Stage, done: u64, total: u64) -> Self {
        Self { stage, done, total }
    }
}

pub type ProgressFn<'a> = &'a (dyn Fn(Progress) + Send + Sync);

/// Где игра ищет старые ассеты.
#[derive(Clone, Debug)]
pub enum LegacyAssets {
    None,
    /// 1.6–1.7.2: `assets/virtual/<id>`.
    Virtual(PathBuf),
    /// До 1.6: копия в `<папка игры>/resources`.
    Resources(AssetIndex),
}

/// Всё, что нужно для запуска установленной версии.
#[derive(Clone, Debug)]
pub struct Prepared {
    pub version: VersionJson,
    pub java: PathBuf,
    pub java_major: u32,
    pub classpath: Vec<PathBuf>,
    pub natives_dir: PathBuf,
    pub assets_index_id: String,
    pub legacy_assets: LegacyAssets,
    /// Аргумент JVM с конфигом log4j от Mojang (в нём исправлена Log4Shell).
    pub logging_arg: Option<String>,
    /// Иконка игры для Dock на macOS (`icons/minecraft.icns` из ассетов).
    pub dock_icon: Option<PathBuf>,
}

#[derive(Clone, Debug)]
pub(crate) struct FileTask {
    pub(crate) url: String,
    /// Запасные ссылки на тот же файл.
    pub(crate) mirrors: Vec<String>,
    pub(crate) path: PathBuf,
    pub(crate) sha1: Option<String>,
    pub(crate) size: Option<u64>,
}

impl FileTask {
    /// Файл уже на месте: есть и совпадает по размеру (если размер известен).
    fn is_present(&self) -> bool {
        match std::fs::metadata(&self.path) {
            Ok(meta) if meta.is_file() => self.size.is_none_or(|s| s == meta.len()),
            _ => false,
        }
    }
}

struct NativeJar {
    path: PathBuf,
    exclude: Vec<String>,
}

impl Launcher {
    /// Список версий Mojang (кэшируется на 10 минут, без сети отдаётся старый).
    pub async fn manifest(&self) -> Result<meta::Manifest> {
        self.http
            .get_json_cached(
                "Mojang",
                meta::MANIFEST_URL,
                "version_manifest_v2.json",
                Some(Duration::from_secs(600)),
            )
            .await
    }

    /// JSON версии с учётом `inheritsFrom` (версия Fabric/Forge + ванильная).
    pub async fn resolve(&self, id: &str) -> Result<VersionJson> {
        let mut chain = vec![self.load_version_json(id).await?];
        while let Some(parent) = chain.last().and_then(|v| v.inherits_from.clone()) {
            if chain.len() > 8 || chain.iter().any(|v| v.id == parent) {
                return Err(Error::other(format!("Циклическое наследование версий: {parent}")));
            }
            chain.push(self.load_version_json(&parent).await?);
        }
        let mut merged = chain.pop().expect("chain is not empty");
        while let Some(child) = chain.pop() {
            merged = meta::merge(merged, child);
        }
        Ok(merged)
    }

    /// Локальный JSON, а если его нет, то из списка версий Mojang.
    async fn load_version_json(&self, id: &str) -> Result<VersionJson> {
        match self.load_version_json_once(id).await {
            // Файл был испорчен и уже удалён: скачиваем заново.
            Err(Error::Parse { .. }) if !self.paths.version_json(id).exists() => self.load_version_json_once(id).await,
            other => other,
        }
    }

    async fn load_version_json_once(&self, id: &str) -> Result<VersionJson> {
        let path = self.paths.version_json(id);
        if !path.is_file() {
            let manifest = self.manifest().await?;
            let entry = manifest
                .versions
                .iter()
                .find(|v| v.id == id)
                .ok_or_else(|| Error::VersionNotFound(id.to_string()))?;
            self.http
                .download(&entry.url, &path, Some(&Checksum::Sha1(entry.sha1.clone())), |_, _| {})
                .await?;
        }
        read_json(&path, &format!("JSON версии {id}")).await
    }

    /// Скачивает всё недостающее для версии и возвращает готовый план запуска.
    pub async fn install(&self, id: &str, progress: ProgressFn<'_>) -> Result<Prepared> {
        progress(Progress::new(Stage::Metadata, 0, 0));
        let version = self.resolve(id).await?;
        let jar_id = version.jar.clone().unwrap_or_else(|| version.id.clone());
        if meta::MAC_ARM && !meta::has_mac_arm64_natives(&version) {
            return Err(Error::InvalidInput(format!(
                "Minecraft {jar_id} не запустится на Mac с процессором Apple: поддерживаются версии 1.19 и новее"
            )));
        }

        // Java.
        let required = version
            .java_version
            .as_ref()
            .map(|j| j.major_version)
            .unwrap_or_else(|| java::fallback_major(&jar_id));
        let (java_major, _) = self
            .java
            .ensure(required, |done, total| {
                progress(Progress::new(Stage::Java, done, total.unwrap_or(0)))
            })
            .await?;
        let java = self.java.exe_windowless(java_major);

        // Индекс ассетов нужен заранее: из него берём список файлов.
        let index_ref = version
            .asset_index
            .clone()
            .ok_or_else(|| Error::other(format!("В версии {} нет индекса ассетов", version.id)))?;
        let index_path = self
            .paths
            .assets_dir()
            .join("indexes")
            .join(format!("{}.json", index_ref.id));
        let index_task = FileTask {
            url: index_ref.url.clone(),
            mirrors: Vec::new(),
            path: index_path.clone(),
            sha1: Some(index_ref.sha1.clone()),
            size: Some(index_ref.size),
        };
        if !index_task.is_present() {
            self.fetch(&index_task).await?;
        }
        let index: AssetIndex = read_json(&index_path, "индекса ассетов").await?;

        // Список файлов.
        let mut tasks = Vec::new();
        let client_jar = self.paths.client_jar(&jar_id);
        match version.downloads.as_ref().and_then(|d| d.client.as_ref()) {
            Some(client) => tasks.push(FileTask {
                url: client.url.clone(),
                mirrors: Vec::new(),
                path: client_jar.clone(),
                sha1: client.sha1.clone(),
                size: client.size,
            }),
            None if client_jar.is_file() => {}
            None => return Err(Error::other(format!("Не найден client.jar для {jar_id}"))),
        }

        let features = Features::default();
        let mut classpath = Vec::new();
        let mut natives = Vec::new();
        for lib in &version.libraries {
            if !rules::allowed(lib.rules.as_deref(), &features) {
                continue;
            }
            self.plan_library(lib, &mut tasks, &mut classpath, &mut natives)?;
        }
        // У версии загрузчика client.jar лежит под её собственным именем, как у
        // официального лаунчера: Forge исключает его из classpath по имени
        // `${version_name}.jar`, а под ванильным именем игра загрузилась бы дважды.
        let own_jar = self.paths.client_jar(&version.id);
        classpath.push(own_jar.clone());

        let objects = self.paths.assets_dir().join("objects");
        for obj in index.objects.values() {
            let prefix = &obj.hash[..2];
            tasks.push(FileTask {
                url: format!("{}{prefix}/{}", meta::RESOURCES_URL, obj.hash),
                mirrors: Vec::new(),
                path: objects.join(prefix).join(&obj.hash),
                sha1: Some(obj.hash.clone()),
                size: Some(obj.size),
            });
        }

        let mut logging_arg = None;
        if let Some(client) = version.logging.as_ref().and_then(|l| l.client.as_ref()) {
            let path = self.paths.assets_dir().join("log_configs").join(&client.file.id);
            logging_arg = Some(client.argument.replace("${path}", &path.to_string_lossy()));
            tasks.push(FileTask {
                url: client.file.url.clone(),
                mirrors: Vec::new(),
                path,
                sha1: Some(client.file.sha1.clone()),
                size: Some(client.file.size),
            });
        }

        self.download_all(tasks, progress).await?;

        // Нативные библиотеки, свой client.jar и старые ассеты.
        progress(Progress::new(Stage::Prepare, 0, 0));
        if own_jar != client_jar {
            link_or_copy(&client_jar, &own_jar)?;
        }
        let dock_icon = index
            .objects
            .get("icons/minecraft.icns")
            .map(|o| objects.join(&o.hash[..2]).join(&o.hash))
            .filter(|p| p.is_file());
        let natives_dir = self.paths.natives_dir(&version.id);
        let natives_for_task = natives_dir.clone();
        tokio::task::spawn_blocking(move || extract_natives(&natives, &natives_for_task)).await??;

        let legacy_assets = if index.map_to_resources {
            LegacyAssets::Resources(index)
        } else if index.is_virtual {
            let dir = self.paths.assets_dir().join("virtual").join(&index_ref.id);
            let objects = objects.clone();
            let index_for_task = index.clone();
            let dir_for_task = dir.clone();
            tokio::task::spawn_blocking(move || copy_assets(&index_for_task, &objects, &dir_for_task))
                .await??;
            LegacyAssets::Virtual(dir)
        } else {
            LegacyAssets::None
        };

        Ok(Prepared {
            version,
            java,
            java_major,
            classpath: dedup(classpath),
            natives_dir,
            assets_index_id: index_ref.id,
            legacy_assets,
            logging_arg,
            dock_icon,
        })
    }

    fn plan_library(
        &self,
        lib: &Library,
        tasks: &mut Vec<FileTask>,
        classpath: &mut Vec<PathBuf>,
        natives: &mut Vec<NativeJar>,
    ) -> Result<()> {
        let libs = self.paths.libraries_dir();
        let maven = MavenName::parse(&lib.name)
            .ok_or_else(|| Error::other(format!("Непонятное имя библиотеки: {}", lib.name)))?;
        let base = lib.url.as_deref().unwrap_or(meta::LIBRARIES_URL);
        let base = if base.ends_with('/') { base.to_string() } else { format!("{base}/") };

        // Сама библиотека (идёт в classpath).
        match lib.downloads.as_ref() {
            Some(downloads) => {
                if let Some(artifact) = &downloads.artifact {
                    let rel = artifact.path.clone().unwrap_or_else(|| maven.path());
                    let path = libs.join(&rel);
                    // Пустой url бывает у файлов, которые создаёт установщик Forge.
                    if !artifact.url.is_empty() {
                        tasks.push(FileTask {
                            url: artifact.url.clone(),
                            mirrors: Vec::new(),
                            path: path.clone(),
                            sha1: artifact.sha1.clone(),
                            size: artifact.size,
                        });
                    }
                    classpath.push(path);
                }
            }
            None if lib.natives.is_none() => {
                let rel = maven.path();
                tasks.push(FileTask {
                    url: format!("{base}{rel}"),
                    mirrors: Vec::new(),
                    path: libs.join(&rel),
                    sha1: lib.sha1.clone(),
                    size: lib.size,
                });
                classpath.push(libs.join(rel));
            }
            None => {}
        }

        // Старый формат нативных библиотек: отдельный jar, который распаковываем.
        if let Some(classifier) = lib.natives.as_ref().and_then(|n| n.get(rules::OS_NAME)) {
            let arch = if cfg!(target_pointer_width = "64") { "64" } else { "32" };
            let classifier = classifier.replace("${arch}", arch);
            let artifact = lib
                .downloads
                .as_ref()
                .and_then(|d| d.classifiers.as_ref())
                .and_then(|c| c.get(&classifier));
            let task = match artifact {
                Some(a) => FileTask {
                    url: a.url.clone(),
                    mirrors: Vec::new(),
                    path: libs.join(
                        a.path
                            .clone()
                            .unwrap_or_else(|| maven.path_with_classifier(Some(&classifier))),
                    ),
                    sha1: a.sha1.clone(),
                    size: a.size,
                },
                None => {
                    let rel = maven.path_with_classifier(Some(&classifier));
                    FileTask {
                        url: format!("{base}{rel}"),
                        mirrors: Vec::new(),
                        path: libs.join(rel),
                        sha1: None,
                        size: None,
                    }
                }
            };
            natives.push(NativeJar {
                path: task.path.clone(),
                exclude: lib.extract.as_ref().map(|e| e.exclude.clone()).unwrap_or_default(),
            });
            tasks.push(task);
        }
        Ok(())
    }

    /// Качает недостающие файлы параллельно.
    pub(crate) async fn download_all(&self, tasks: Vec<FileTask>, progress: ProgressFn<'_>) -> Result<()> {
        let mut seen = HashSet::new();
        let missing: Vec<FileTask> = tasks
            .into_iter()
            .filter(|t| seen.insert(t.path.clone()))
            .filter(|t| !t.is_present())
            .collect();
        let total: u64 = missing.iter().map(|t| t.size.unwrap_or(0)).sum();
        let done = AtomicU64::new(0);
        progress(Progress::new(Stage::Files, 0, total));
        if missing.is_empty() {
            return Ok(());
        }
        tracing::info!("Нужно скачать {} файлов, {} МБ", missing.len(), total / 1_048_576);

        stream::iter(missing.into_iter().map(Ok::<_, Error>))
            .try_for_each_concurrent(PARALLEL_DOWNLOADS, |task| {
                let done = &done;
                async move {
                    self.fetch(&task).await?;
                    let now = done.fetch_add(task.size.unwrap_or(0), Ordering::Relaxed)
                        + task.size.unwrap_or(0);
                    progress(Progress::new(Stage::Files, now, total));
                    Ok(())
                }
            })
            .await
    }

    async fn fetch(&self, task: &FileTask) -> Result<()> {
        let checksum = task.sha1.clone().map(Checksum::Sha1);
        let mut result = self.http.download(&task.url, &task.path, checksum.as_ref(), |_, _| {}).await;
        for url in &task.mirrors {
            if result.is_ok() {
                break;
            }
            result = self.http.download(url, &task.path, checksum.as_ref(), |_, _| {}).await;
        }
        result
    }
}

/// Читает скачанный JSON. Испорченный (сбой диска, отключение света) удаляет:
/// иначе ошибка повторялась бы при каждом запуске.
async fn read_json<T: serde::de::DeserializeOwned>(path: &Path, what: &str) -> Result<T> {
    let bytes = tokio::fs::read(path).await?;
    match serde_json::from_slice(&bytes) {
        Ok(v) => Ok(v),
        Err(e) => {
            let _ = tokio::fs::remove_file(path).await;
            Err(Error::Parse { service: what.into(), message: e.to_string() })
        }
    }
}

/// Жёсткая ссылка (место на диске не тратится), а если нельзя — копия.
/// Уже лежащий файл того же размера не трогаем.
fn link_or_copy(from: &Path, to: &Path) -> Result<()> {
    let size = std::fs::metadata(from)?.len();
    if std::fs::metadata(to).is_ok_and(|m| m.len() == size) {
        return Ok(());
    }
    if let Some(dir) = to.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let _ = std::fs::remove_file(to);
    if std::fs::hard_link(from, to).is_err() {
        std::fs::copy(from, to)?;
    }
    Ok(())
}

fn dedup(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut seen = HashSet::new();
    paths.into_iter().filter(|p| seen.insert(p.clone())).collect()
}

/// Распаковывает dll из jar-ов старых версий (LWJGL 2) в папку natives.
fn extract_natives(jars: &[NativeJar], dest: &Path) -> Result<()> {
    std::fs::create_dir_all(dest)?;
    for jar in jars {
        let file = std::fs::File::open(&jar.path)?;
        let mut archive = zip::ZipArchive::new(file)?;
        for i in 0..archive.len() {
            let mut entry = archive.by_index(i)?;
            if entry.is_dir() {
                continue;
            }
            let name = entry.name().map(|n| n.into_owned()).unwrap_or_default();
            if jar.exclude.iter().any(|ex| name.starts_with(ex.as_str())) {
                continue;
            }
            let Some(rel) = entry.enclosed_name() else { continue };
            let out = dest.join(rel);
            if let Some(parent) = out.parent() {
                std::fs::create_dir_all(parent)?;
            }
            // Уже на месте. Занятую (антивирусом, игрой) dll переписать и нельзя.
            if std::fs::metadata(&out).is_ok_and(|m| m.is_file() && m.len() == entry.size()) {
                continue;
            }
            let mut file = std::fs::File::create(&out)?;
            std::io::copy(&mut entry, &mut file)?;
        }
    }
    Ok(())
}

/// Раскладывает ассеты по настоящим именам (для старых версий).
pub(crate) fn copy_assets(index: &AssetIndex, objects: &Path, dest: &Path) -> Result<()> {
    for (name, obj) in &index.objects {
        let target = dest.join(name);
        if std::fs::metadata(&target).is_ok_and(|m| m.is_file() && m.len() == obj.size) {
            continue;
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::copy(objects.join(&obj.hash[..2]).join(&obj.hash), &target)?;
    }
    Ok(())
}

//! Модпаки в формате Modrinth (`.mrpack`): из каталога Modrinth или из файла.
//!
//! Файл может прийти от друга: серверный Hearth выгружает «сборку для друзей»
//! именно в `.mrpack`, вместе с `servers.dat`, — после установки сервер уже
//! есть в списке серверов игры.
//!
//! Внутри `.mrpack`: `modrinth.index.json` (версия игры, загрузчик, ссылки на
//! файлы с хэшами) и папки `overrides/` и `client-overrides/`, которые
//! копируются в папку игры как есть (настройки, servers.dat, ресурспаки).

use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::install::{FileTask, Progress, ProgressFn, Stage};
use crate::instances::{Instance, Retarget};
use crate::loaders::Loader;
use crate::mods::{ContentKind, ModHit, ModSearch, sha1_file};
use crate::share::safe_text;
use crate::{Launcher, modrinth};

const INDEX: &str = "modrinth.index.json";
/// Больше настоящие списки файлов не бывают.
const MAX_INDEX: u64 = 32 << 20;
/// Загрузчики модпаков, которые умеем ставить.
const SUPPORTED: [&str; 3] = ["fabric", "forge", "neoforge"];

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MrIndex {
    name: String,
    files: Vec<MrFile>,
    dependencies: HashMap<String, String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MrFile {
    path: String,
    hashes: MrHashes,
    #[serde(default)]
    env: Option<MrEnv>,
    downloads: Vec<String>,
    #[serde(default)]
    file_size: Option<u64>,
}

#[derive(Deserialize)]
struct MrHashes {
    sha1: String,
}

#[derive(Deserialize)]
struct MrEnv {
    #[serde(default)]
    client: Option<String>,
}

/// Что внутри файла сборки (показываем перед установкой).
#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct PackInfo {
    pub name: String,
    pub game_version: String,
    pub loader: Loader,
    pub loader_version: Option<String>,
    /// Сколько файлов скачается (моды, шейдеры, ресурспаки).
    pub files: u32,
    /// В сборке есть список серверов (так приходит «сборка для друзей» из Hearth).
    pub has_servers: bool,
}

/// Новая версия модпака из каталога.
#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct PackUpdate {
    pub version_id: String,
    /// Номер версии для подписи («2.4»).
    pub version: String,
    /// Версия игры, если после обновления она станет другой.
    pub game_version: Option<String>,
}

/// Какие файлы принёс модпак: при обновлении убираем только их,
/// моды, добавленные игроком, остаются.
const MANIFEST: &str = "hearth-pack.json";

/// Один файл модпака. По хэшу узнаём мод, даже если игрок удалил его, а в новой
/// версии модпака файл называется иначе.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct PackFile {
    path: String,
    #[serde(default)]
    sha1: String,
}

/// Прежние лаунчеры записывали только пути и только скачанное, без `overrides`.
#[derive(Deserialize)]
#[serde(untagged)]
enum Manifest {
    Files(Vec<PackFile>),
    Paths(Vec<String>),
}

/// Ключ для сравнения путей: Windows и Mac не различают регистр, а слэши в
/// модпаках бывают любые.
fn path_key(path: &str) -> String {
    path.replace('\\', "/").split('/').filter(|p| !p.is_empty() && *p != ".").collect::<Vec<_>>().join("/").to_lowercase()
}

fn is_mod_path(key: &str) -> bool {
    key.starts_with("mods/")
}

/// Моды, лежащие в самом архиве (их нет на Modrinth): путь → sha1.
fn override_mods(pack: &Path) -> Result<Vec<PackFile>> {
    let mut zip = zip::ZipArchive::new(std::fs::File::open(pack)?)?;
    let mut out: Vec<PackFile> = Vec::new();
    for prefix in ["overrides/", "client-overrides/"] {
        for i in 0..zip.len() {
            let mut entry = zip.by_index(i)?;
            let name = entry.name().map(|n| n.into_owned()).unwrap_or_default();
            let Some(rel) = name.strip_prefix(prefix) else { continue };
            if entry.is_dir() || !is_mod_path(&path_key(rel)) || safe_relative(rel).is_none() {
                continue;
            }
            let mut data = Vec::new();
            entry.read_to_end(&mut data)?;
            let sha1 = hex::encode(<sha1::Sha1 as sha1::Digest>::digest(&data).as_slice());
            out.retain(|f| path_key(&f.path) != path_key(rel));
            out.push(PackFile { path: rel.to_string(), sha1 });
        }
    }
    Ok(out)
}

/// Все файлы модпака, за которыми следим при обновлении.
fn pack_files(index: &MrIndex, overrides: &[PackFile]) -> Vec<PackFile> {
    let listed = client_files(index).map(|f| PackFile { path: f.path.clone(), sha1: f.hashes.sha1.to_lowercase() });
    overrides.iter().cloned().chain(listed).collect()
}

fn manifest_json(files: &[PackFile]) -> Vec<u8> {
    serde_json::to_vec_pretty(files).expect("manifest serializes")
}

/// Файлы модпака и полный ли это список (`false` — записал прежний лаунчер).
async fn read_manifest(dir: &Path) -> (Vec<PackFile>, bool) {
    let text = tokio::fs::read_to_string(dir.join(MANIFEST)).await.unwrap_or_default();
    match serde_json::from_str(&text) {
        Ok(Manifest::Files(files)) => (files, true),
        Ok(Manifest::Paths(paths)) => (paths.into_iter().map(|path| PackFile { path, sha1: String::new() }).collect(), false),
        Err(_) => (Vec::new(), false),
    }
}

/// Версия игры по порядку выхода. `None` — снапшот: сравнивать его не с чем.
fn game_key(v: &str) -> Option<Vec<u32>> {
    v.split('.').map(|p| p.parse().ok()).collect()
}

/// Самая новая версия игры, для которой сделана версия модпака.
fn newest_game(v: &modrinth::Version) -> Option<&String> {
    v.game_versions.iter().max_by_key(|g| game_key(g))
}

/// Что поставить новой сборкой: последний релиз под самую новую игру. Авторы
/// выпускают версии сразу для нескольких, и последней по дате бывает старая.
fn pick_install(versions: &[modrinth::Version]) -> Option<&modrinth::Version> {
    let stable = versions.first()?.is_release();
    let list: Vec<&modrinth::Version> = versions.iter().filter(|v| v.is_release() == stable).collect();
    let best = list.iter().filter_map(|v| game_key(newest_game(v)?)).max();
    list.iter().find(|v| newest_game(v).and_then(|g| game_key(g)) == best).or(list.first()).copied()
}

/// До чего обновить сборку. Только вперёд: ни старее, ни под более старую игру
/// (миры в ней испортятся), ни на другой загрузчик. Новая версия под ту же игру
/// важнее версии под следующую.
fn pick_update<'a>(versions: &'a [modrinth::Version], inst: &Instance) -> Option<&'a modrinth::Version> {
    let current = versions.iter().find(|v| Some(&v.id) == inst.modpack_version.as_ref());
    let since = current.map(|v| v.date_published.as_str()).unwrap_or_default();
    let beta_ok = current.is_some_and(|v| !v.is_release());
    let game = game_key(&inst.game_version);
    let fits = |v: &&modrinth::Version| {
        let same_game = v.game_versions.contains(&inst.game_version);
        let newer_game = match (&game, newest_game(v).and_then(|g| game_key(g))) {
            (Some(have), Some(new)) => new > *have,
            _ => false,
        };
        let loader = inst.loader.modrinth().is_some_and(|l| v.loaders.iter().any(|x| x == l));
        // С Forge на NeoForge модпаки и правда переходят — вместе с новой игрой.
        let moved = inst.loader == Loader::Forge && newer_game && v.loaders.iter().any(|l| l == "neoforge");
        Some(&v.id) != inst.modpack_version.as_ref()
            && v.date_published.as_str() > since
            && (v.is_release() || beta_ok)
            && ((loader && (same_game || newer_game)) || moved)
    };
    let list: Vec<&modrinth::Version> = versions.iter().filter(fits).collect();
    let newest = |same: bool| {
        list.iter().filter(|v| v.game_versions.contains(&inst.game_version) == same).max_by_key(|v| &v.date_published).copied()
    };
    newest(true).or_else(|| newest(false))
}

/// Переносит все файлы из `from` в те же места внутри `to` (с заменой).
fn move_tree(from: &Path, to: &Path) -> Result<()> {
    if !from.is_dir() {
        return Ok(());
    }
    for entry in std::fs::read_dir(from)? {
        let src = entry?.path();
        let dst = to.join(src.file_name().expect("dir entry has a name"));
        if src.is_dir() {
            std::fs::create_dir_all(&dst)?;
            move_tree(&src, &dst)?;
        } else {
            // Заменяет прежний файл: если не вышло, он остаётся на месте.
            crate::fsx::rename_with_retry_sync(&src, &dst)?;
        }
    }
    Ok(())
}

/// Путь внутри папки игры из модпака: только вниз, без `..` и дисков. Имена,
/// которые Windows понимает по-своему (`saves.`, `a:b`, `CON`), не пускаем: под
/// ними можно было бы подменить чужой файл.
fn safe_relative(path: &str) -> Option<PathBuf> {
    let p = Path::new(path);
    let ok = p.components().all(|c| match c {
        Component::Normal(name) => name.to_str().is_some_and(|n| {
            !n.ends_with(['.', ' '])
                && !n.contains(|c: char| c.is_control() || r#"<>:"|?*"#.contains(c))
                && !crate::instances::reserved_name(n)
        }),
        _ => false,
    });
    (ok && !path.is_empty()).then(|| p.to_path_buf())
}

/// Чей это файл в папке сборки. Регистр не важен: на Windows и Mac `Saves` и
/// `saves` — одна папка.
#[derive(PartialEq)]
enum Owner {
    Pack,
    /// Миры: обновление их не трогает никогда.
    Worlds,
    /// Настройки и список серверов: не трогаем, если они уже есть.
    Player,
    /// Служебные файлы лаунчера: модпаку их задавать нельзя.
    Launcher,
}

fn owner(rel: &Path) -> Owner {
    let lower = rel.to_string_lossy().replace('\\', "/").to_lowercase();
    let top = lower.split('/').next().unwrap_or_default();
    if top == "saves" || top == "backups" {
        Owner::Worlds
    } else if PLAYER_FILES.contains(&lower.as_str()) {
        Owner::Player
    } else if top == "hearth.json" || top.starts_with("hearth-") || top.starts_with(".hearth") {
        Owner::Launcher
    } else {
        Owner::Pack
    }
}

fn read_pack(path: &Path) -> Result<(MrIndex, bool)> {
    let file = std::fs::File::open(path)?;
    let mut zip = zip::ZipArchive::new(file)
        .map_err(|_| Error::InvalidInput("Это не файл сборки .mrpack (не открывается как архив)".into()))?;
    let mut text = String::new();
    zip.by_name(INDEX)
        .map_err(|_| Error::InvalidInput("В файле нет modrinth.index.json: это не сборка Modrinth".into()))?
        .take(MAX_INDEX)
        .read_to_string(&mut text)?;
    let index: MrIndex = serde_json::from_str(&text).map_err(|e| Error::Parse {
        service: "файла сборки".into(),
        message: e.to_string(),
    })?;
    let has_servers = zip.by_name("overrides/servers.dat").is_ok() || zip.by_name("client-overrides/servers.dat").is_ok();
    Ok((index, has_servers))
}

fn target(index: &MrIndex) -> Result<(String, Loader, Option<String>)> {
    let deps = &index.dependencies;
    let game = deps
        .get("minecraft")
        .cloned()
        .ok_or_else(|| Error::InvalidInput("В сборке не указана версия Minecraft".into()))?;
    let (loader, version) = if let Some(v) = deps.get("fabric-loader") {
        (Loader::Fabric, Some(v.clone()))
    } else if let Some(v) = deps.get("neoforge") {
        (Loader::NeoForge, Some(v.clone()))
    } else if let Some(v) = deps.get("forge") {
        (Loader::Forge, Some(v.clone()))
    } else if deps.contains_key("quilt-loader") {
        return Err(Error::InvalidInput("Сборки на Quilt пока не поддерживаются".into()));
    } else if let Some(other) = deps.keys().find(|k| *k != "minecraft") {
        return Err(Error::InvalidInput(format!("Загрузчик сборки пока не поддерживается: {other}")));
    } else {
        (Loader::Vanilla, None)
    };
    // Эти значения идут в пути и ссылки, а файл мог собрать кто угодно.
    if !safe_text(&game, 40, ".-_ ") || !version.as_deref().is_none_or(|v| safe_text(v, 64, ".-_+")) {
        return Err(Error::InvalidInput("В сборке странная версия игры или загрузчика".into()));
    }
    Ok((game, loader, version))
}

fn client_files(index: &MrIndex) -> impl Iterator<Item = &MrFile> {
    index
        .files
        .iter()
        .filter(|f| f.env.as_ref().and_then(|e| e.client.as_deref()) != Some("unsupported"))
}

/// Удаляет папку или файл при выходе из области видимости, если путь не
/// «разоружили» (`.0 = None`). Срабатывает и при отмене, когда future бросили.
pub(crate) struct RemoveOnDrop(pub(crate) Option<PathBuf>);

impl Drop for RemoveOnDrop {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            let _ = if path.is_dir() { std::fs::remove_dir_all(path) } else { std::fs::remove_file(path) };
        }
    }
}

/// Файлы игрока, которые обновление модпака не перезаписывает, если они уже есть.
const PLAYER_FILES: [&str; 4] = ["options.txt", "optionsof.txt", "optionsshaders.txt", "servers.dat"];

/// Копирует `overrides/`, затем `client-overrides/` (они важнее) в папку игры.
/// При обновлении (`update`) миры и настройки игрока не трогаем.
/// `keep_off` — моды, которые игрок удалил (`false`) или выключил (`true`).
fn extract_overrides(pack: &Path, dest: &Path, update: bool, keep_off: &HashMap<String, bool>) -> Result<()> {
    let mut zip = zip::ZipArchive::new(std::fs::File::open(pack)?)?;
    for prefix in ["overrides/", "client-overrides/"] {
        for i in 0..zip.len() {
            // Установку отменили, папку сборки уже убрали: не создаём её заново.
            if !dest.join("hearth.json").is_file() {
                return Err(Error::Cancelled);
            }
            let mut entry = zip.by_index(i)?;
            let name = entry.name().map(|n| n.into_owned()).unwrap_or_default();
            let Some(rel) = name.strip_prefix(prefix) else { continue };
            if entry.is_dir() || rel.is_empty() {
                continue;
            }
            let Some(rel) = safe_relative(rel) else { continue };
            let mut out = dest.join(&rel);
            match keep_off.get(&path_key(&rel.to_string_lossy())) {
                Some(false) => continue,
                Some(true) => out = dest.join(format!("{}.disabled", rel.to_string_lossy())),
                None => {}
            }
            match owner(&rel) {
                Owner::Launcher => continue,
                Owner::Worlds if update => continue,
                Owner::Player if update && out.exists() => continue,
                _ => {}
            }
            if let Some(parent) = out.parent() {
                std::fs::create_dir_all(parent)?;
            }
            // Через временный файл: если кончится место, прежний останется целым.
            let tmp = out.with_file_name(".hearth-unpack.tmp");
            let mut guard = RemoveOnDrop(Some(tmp.clone()));
            let mut file = std::fs::File::create(&tmp)?;
            std::io::copy(&mut entry, &mut file)?;
            drop(file);
            crate::fsx::rename_with_retry_sync(&tmp, &out)?;
            guard.0 = None;
        }
    }
    Ok(())
}

impl Launcher {
    /// Что внутри файла сборки — для окна «Установить сборку?».
    pub async fn inspect_mrpack(&self, path: &Path) -> Result<PackInfo> {
        let path = path.to_path_buf();
        let (index, has_servers) = tokio::task::spawn_blocking(move || read_pack(&path)).await??;
        let (game_version, loader, loader_version) = target(&index)?;
        Ok(PackInfo {
            files: client_files(&index).count() as u32,
            name: index.name,
            game_version,
            loader,
            loader_version,
            has_servers,
        })
    }

    /// Ставит сборку из файла `.mrpack` как новую сборку лаунчера.
    pub async fn install_mrpack(&self, path: &Path, progress: ProgressFn<'_>) -> Result<Instance> {
        self.install_pack_file(path, None, progress).await
    }

    /// `origin` — версия модпака из каталога, если файл оттуда.
    async fn install_pack_file(
        &self,
        path: &Path,
        origin: Option<&modrinth::ModFile>,
        progress: ProgressFn<'_>,
    ) -> Result<Instance> {
        progress(Progress::new(Stage::Metadata, 0, 0));
        let pack = path.to_path_buf();
        let (index, _) = tokio::task::spawn_blocking(move || read_pack(&pack)).await??;
        let (game, loader, loader_version) = target(&index)?;

        let mut inst = self.create_instance(&index.name, &game, loader).await?;
        let dir = self.instance_dir(&inst.id);
        // Недокачанная сборка только запутает: при ошибке или отмене (future
        // бросили на полпути) убираем её целиком.
        let mut guard = RemoveOnDrop(Some(dir.clone()));
        inst.loader_version = loader_version;
        inst.modpack = Some(index.name.clone());
        // Оптимизацию решает автор сборки: свою не добавляем, чтобы не было конфликтов.
        inst.optimization = false;
        inst.installing = true;
        inst.modpack_project = origin.map(|f| f.project_id.clone());
        inst.modpack_version = origin.map(|f| f.version_id.clone());
        inst.modpack_version_name = origin.map(|f| f.version.clone());
        self.save_instance(&inst).await?;

        let result: Result<()> = async {
            let mut tasks = Vec::new();
            let mut seen = HashSet::new();
            for f in client_files(&index) {
                // Два файла на одном месте: качать их разом в один и тот же нельзя.
                if !seen.insert(path_key(&f.path)) {
                    continue;
                }
                let rel = safe_relative(&f.path)
                    .ok_or_else(|| Error::InvalidInput(format!("Подозрительный путь в сборке: {}", f.path)))?;
                if owner(&rel) == Owner::Launcher {
                    continue;
                }
                let url = f
                    .downloads
                    .first()
                    .ok_or_else(|| Error::InvalidInput(format!("Нет ссылки на файл {}", f.path)))?;
                tasks.push(FileTask {
                    url: url.clone(),
                    mirrors: f.downloads[1..].to_vec(),
                    path: dir.join(rel),
                    sha1: Some(f.hashes.sha1.clone()),
                    size: f.file_size,
                });
            }
            self.download_all(tasks, progress).await?;
            progress(Progress::new(Stage::Prepare, 0, 0));
            let pack = path.to_path_buf();
            let dest = dir.clone();
            tokio::task::spawn_blocking(move || extract_overrides(&pack, &dest, false, &HashMap::new())).await??;
            let pack = path.to_path_buf();
            let overrides = tokio::task::spawn_blocking(move || override_mods(&pack)).await??;
            crate::fsx::write_atomic(&dir.join(MANIFEST), &manifest_json(&pack_files(&index, &overrides))).await?;
            Ok(())
        }
        .await;

        result?;
        inst.installing = false;
        self.save_instance(&inst).await?;
        guard.0 = None;
        Ok(inst)
    }

    /// Вышла ли новая версия модпака из каталога. `None` — обновлять нечего
    /// (или сборка не из каталога Modrinth).
    pub async fn modpack_update(&self, inst: &Instance) -> Result<Option<PackUpdate>> {
        let (Some(project), Some(_)) = (&inst.modpack_project, &inst.modpack_version) else {
            return Ok(None);
        };
        let versions = modrinth::project_versions(&self.http, project, &SUPPORTED, None).await?;
        Ok(pick_update(&versions, inst).map(|v| PackUpdate {
            version_id: v.id.clone(),
            version: v.version_number.clone(),
            game_version: newest_game(v).filter(|_| !v.game_versions.contains(&inst.game_version)).cloned(),
        }))
    }

    /// Обновляет сборку до последней версии модпака. Моды и настройки модпака
    /// меняются на новые; миры, свои моды игрока, `options.txt` и список
    /// серверов остаются. Новые файлы сначала скачиваются в отдельную папку,
    /// поэтому отмена или обрыв сети не оставят сборку наполовину обновлённой.
    pub async fn update_modpack(&self, inst: &mut Instance, progress: ProgressFn<'_>) -> Result<()> {
        let project = inst
            .modpack_project
            .clone()
            .ok_or_else(|| Error::InvalidInput("Эта сборка не из каталога модпаков".into()))?;
        progress(Progress::new(Stage::Metadata, 0, 0));
        let versions = modrinth::project_versions(&self.http, &project, &SUPPORTED, None).await?;
        let file = pick_update(&versions, inst)
            .and_then(modrinth::ModFile::from_version)
            .ok_or_else(|| Error::InvalidInput("Новой версии модпака для этой сборки нет".into()))?;
        let pack_path = self.pack_path(&file);
        self.http.download(&file.url, &pack_path, file.checksum.as_ref(), |_, _| {}).await?;
        let pack = pack_path.clone();
        let (index, _) = tokio::task::spawn_blocking(move || read_pack(&pack)).await??;
        let (game, loader, loader_version) = target(&index)?;

        let dir = self.instance_dir(&inst.id);
        let staging = dir.join(".hearth-update");
        let _ = tokio::fs::remove_dir_all(&staging).await;
        let pack = pack_path.clone();
        let overrides = tokio::task::spawn_blocking(move || override_mods(&pack)).await??;
        let new_list = pack_files(&index, &overrides);
        let (mut old_files, complete) = read_manifest(&dir).await;
        if !complete {
            // Список записал прежний лаунчер: моды из архива он не помнил, и рядом
            // с новыми остались бы старые. Берём их из прежней версии модпака.
            match self.pack_contents(inst).await {
                Ok(files) => old_files = files,
                Err(e) if e.is_unavailable() => return Err(e),
                Err(e) => tracing::warn!("Прежняя версия модпака недоступна: {e}"),
            }
        }
        let old_keys: HashMap<String, &PackFile> = old_files.iter().map(|f| (path_key(&f.path), f)).collect();
        let new_keys: HashSet<String> = new_list.iter().map(|f| path_key(&f.path)).collect();

        // Что игрок сделал с модами модпака: удалил или выключил.
        let on_disk = self.content_files(&inst.id, ContentKind::Mod).await;
        let state: HashMap<String, bool> = on_disk.iter().map(|(f, on)| (path_key(&format!("mods/{f}")), *on)).collect();
        let installed = self.list_mods(&inst.id).await.unwrap_or_default();
        // Проекты: новых файлов — чтобы не вернуть своё под другим именем, прежних — удалённых игроком.
        let mut hashes: Vec<String> = new_list.iter().filter(|f| is_mod_path(&path_key(&f.path))).map(|f| f.sha1.clone()).collect();
        let gone: Vec<&PackFile> = old_files
            .iter()
            .filter(|f| is_mod_path(&path_key(&f.path)) && !f.sha1.is_empty() && !state.contains_key(&path_key(&f.path)))
            .collect();
        hashes.extend(gone.iter().map(|f| f.sha1.clone()));
        let projects = modrinth::versions_by_hash(&self.http, &hashes).await?;
        let project_of = |f: &PackFile| projects.get(&f.sha1).map(|v| v.project_id.clone());
        let on: HashSet<&String> = installed.iter().filter(|m| m.enabled).filter_map(|m| m.meta.project_id.as_ref()).collect();
        let removed: HashSet<String> = gone.iter().filter_map(|f| project_of(f)).filter(|p| !on.contains(p)).collect();
        let off: HashSet<&String> =
            installed.iter().filter(|m| !m.enabled).filter_map(|m| m.meta.project_id.as_ref()).filter(|p| !on.contains(p)).collect();
        // Не с Modrinth — узнаём по самому файлу.
        let mut keep_off: HashMap<String, bool> = HashMap::new();
        for f in new_list.iter().filter(|f| is_mod_path(&path_key(&f.path))) {
            let key = path_key(&f.path);
            let project = project_of(f);
            let choice = match state.get(&key) {
                Some(true) => None,
                Some(false) => Some(true),
                None if old_keys.contains_key(&key) => Some(false),
                None if project.as_ref().is_some_and(|p| off.contains(p)) => Some(true),
                None if project.as_ref().is_some_and(|p| removed.contains(p)) => Some(false),
                None => None,
            };
            if let Some(choice) = choice {
                keep_off.insert(key, choice);
            }
        }
        // Мод, который игрок поставил сам, теперь есть в модпаке: два экземпляра
        // игру не запустят, оставляем тот, что подобрал автор.
        let incoming: HashSet<String> = new_list.iter().filter_map(|f| project_of(f)).collect();
        let doubles: Vec<String> = installed
            .iter()
            .filter(|m| m.enabled && m.meta.project_id.as_ref().is_some_and(|p| incoming.contains(p)))
            .map(|m| format!("mods/{}", m.file))
            .filter(|p| !old_keys.contains_key(&path_key(p)) && !new_keys.contains(&path_key(p)))
            .collect();

        // Скачиваем только то, чего в сборке ещё нет.
        let mut tasks = Vec::new();
        let mut seen = HashSet::new();
        for f in client_files(&index) {
            let key = path_key(&f.path);
            let rel = safe_relative(&f.path)
                .ok_or_else(|| Error::InvalidInput(format!("Подозрительный путь в сборке: {}", f.path)))?;
            let target_path = dir.join(&rel);
            let present = target_path.is_file();
            match owner(&rel) {
                Owner::Worlds | Owner::Launcher => continue,
                Owner::Player if present => continue,
                _ => {}
            }
            let off = match keep_off.get(&key) {
                Some(false) => continue,
                other => other.is_some(),
            };
            let place = |base: &Path| if off { base.join(format!("{}.disabled", rel.to_string_lossy())) } else { base.join(&rel) };
            if !seen.insert(key) || sha1_file(&place(&dir)).await.is_ok_and(|h| h.eq_ignore_ascii_case(&f.hashes.sha1)) {
                continue;
            }
            let url = f
                .downloads
                .first()
                .ok_or_else(|| Error::InvalidInput(format!("Нет ссылки на файл {}", f.path)))?;
            tasks.push(FileTask {
                url: url.clone(),
                mirrors: f.downloads[1..].to_vec(),
                path: place(&staging),
                sha1: Some(f.hashes.sha1.clone()),
                size: f.file_size,
            });
        }
        {
            // Не скачали или отменили — убираем за собой. Дальше папка нужна замене.
            let mut cleanup = (RemoveOnDrop(Some(staging.clone())), RemoveOnDrop(Some(pack_path.clone())));
            self.download_all(tasks, progress).await?;
            (cleanup.0.0, cleanup.1.0) = (None, None);
        }

        // Новая версия игры или загрузчика: при запуске поставим заново.
        let mut next = self.instance(&inst.id).await?;
        if next.game_version != game || next.loader != loader {
            // Моды, которые игрок добавил сам, остались от прежней игры.
            next.retarget = Some(Retarget::Own);
        }
        if next.game_version != game || next.loader != loader || next.loader_version != loader_version {
            next.installed = None;
        }
        next.game_version = game;
        next.loader = loader;
        next.loader_version = loader_version;
        next.modpack_version = Some(file.version_id);
        next.modpack_version_name = Some(file.version);

        // Дальше всё локально и быстро, одним куском: «Отменить» его уже не
        // прервёт. Старое удаляем в самом конце, когда новое на месте.
        progress(Progress::new(Stage::Prepare, 0, 0));
        let mut manifest = new_list;
        let saved = next.clone();
        let stale: Vec<String> =
            old_files.iter().map(|f| f.path.clone()).filter(|p| !new_keys.contains(&path_key(p))).chain(doubles).collect();
        tokio::task::spawn_blocking(move || -> Result<()> {
            let _cleanup = (RemoveOnDrop(Some(staging.clone())), RemoveOnDrop(Some(pack_path.clone())));
            move_tree(&staging, &dir)?;
            extract_overrides(&pack_path, &dir, true, &keep_off)?;
            for old in &stale {
                let Some(rel) = safe_relative(old).filter(|r| owner(r) == Owner::Pack) else { continue };
                let _ = std::fs::remove_file(dir.join(&rel));
                let _ = std::fs::remove_file(dir.join(format!("{old}.disabled")));
                // Занят другой программой: уберёт следующее обновление.
                if dir.join(&rel).exists() {
                    manifest.push(PackFile { path: old.clone(), sha1: String::new() });
                }
            }
            crate::fsx::write_atomic_sync(&dir.join(MANIFEST), &manifest_json(&manifest))?;
            // Набор модов сменился: совместимость сверим заново при запуске, а
            // названия и версии спросим ещё раз (имя файла могло остаться прежним).
            let _ = std::fs::remove_file(dir.join("hearth-mods-checked.txt"));
            let _ = std::fs::remove_file(dir.join("hearth-mods.json"));
            crate::instances::save_instance_sync(&dir, &saved)?;
            Ok(())
        })
        .await??;
        *inst = next;
        Ok(())
    }

    /// Куда скачиваем файл модпака. Имя задаёт автор: два модпака с одним именем
    /// файла не должны мешать друг другу, а путь — вести из папки.
    fn pack_path(&self, file: &modrinth::ModFile) -> PathBuf {
        self.paths.cache_dir().join("modpacks").join(format!("{}.mrpack", file.version_id))
    }

    /// Файлы той версии модпака, что стоит сейчас.
    async fn pack_contents(&self, inst: &Instance) -> Result<Vec<PackFile>> {
        let id = inst.modpack_version.as_deref().unwrap_or_default();
        let file = modrinth::version_file(&self.http, id).await?.ok_or_else(|| Error::VersionNotFound(id.to_string()))?;
        let path = self.pack_path(&file);
        let _cleanup = RemoveOnDrop(Some(path.clone()));
        self.http.download(&file.url, &path, file.checksum.as_ref(), |_, _| {}).await?;
        tokio::task::spawn_blocking(move || {
            let (index, _) = read_pack(&path)?;
            Ok(pack_files(&index, &override_mods(&path)?))
        })
        .await?
    }

    /// Имена модов, которые принёс модпак (без `mods/`, в нижнем регистре).
    pub(crate) async fn pack_mods(&self, id: &str) -> HashSet<String> {
        let (files, _) = read_manifest(&self.instance_dir(id)).await;
        files.iter().filter_map(|f| path_key(&f.path).strip_prefix("mods/").map(str::to_string)).collect()
    }

    /// Каталог модпаков Modrinth (Fabric, Forge, NeoForge). Пустой запрос — популярные.
    pub async fn search_modpacks(&self, query: &str, category: Option<&str>, offset: u32) -> Result<ModSearch> {
        let q = modrinth::SearchQuery {
            query,
            loaders: &SUPPORTED,
            project_type: "modpack",
            game_version: None,
            category,
            offset,
            limit: 20,
        };
        let found = modrinth::search(&self.http, q).await?;
        Ok(ModSearch {
            total: found.total_hits,
            hits: found
                .hits
                .into_iter()
                .map(|h| ModHit {
                    installed: false,
                    project_id: h.project_id,
                    slug: h.slug,
                    title: h.title,
                    description: h.description,
                    icon_url: h.icon_url,
                    author: h.author,
                    downloads: h.downloads,
                })
                .collect(),
        })
    }

    /// Скачивает последнюю версию модпака с Modrinth и ставит его.
    pub async fn install_modpack(&self, project_id: &str, progress: ProgressFn<'_>) -> Result<Instance> {
        progress(Progress::new(Stage::Metadata, 0, 0));
        let versions = modrinth::project_versions(&self.http, project_id, &SUPPORTED, None).await?;
        let file = pick_install(&versions)
            .and_then(modrinth::ModFile::from_version)
            .ok_or_else(|| Error::InvalidInput("У этого модпака нет версии для Fabric, Forge или NeoForge".into()))?;
        let path = self.pack_path(&file);
        // Файл сборки нужен только на время установки (и при отмене тоже уберём).
        let _cleanup = RemoveOnDrop(Some(path.clone()));
        self.http.download(&file.url, &path, file.checksum.as_ref(), |_, _| {}).await?;
        self.install_pack_file(&path, Some(&file), progress).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_escaping_paths() {
        assert!(safe_relative("mods/sodium.jar").is_some());
        assert!(safe_relative("../evil.jar").is_none());
        assert!(safe_relative("mods/../../evil").is_none());
        assert!(safe_relative("C:/Windows/evil.dll").is_none());
        assert!(safe_relative("/etc/passwd").is_none());
        assert!(safe_relative("").is_none());
        // Windows отбросит точку и пробел в конце, и это окажется папка миров.
        for bad in ["saves./World/level.dat", "saves /x", "mods/a:b.jar", "CON", "config/nul.txt"] {
            assert!(safe_relative(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn player_and_launcher_files_are_protected() {
        assert!(owner(Path::new("Saves/World/level.dat")) == Owner::Worlds);
        assert!(owner(Path::new("Options.txt")) == Owner::Player);
        assert!(owner(Path::new("HEARTH.json")) == Owner::Launcher);
        assert!(owner(Path::new("hearth-mods.json")) == Owner::Launcher);
        assert!(owner(Path::new("config/options.txt")) == Owner::Pack);
    }

    fn version(id: &str, date: &str, kind: &str, loader: &str, games: &[&str]) -> modrinth::Version {
        serde_json::from_value(serde_json::json!({
            "id": id, "project_id": "p", "version_number": id, "version_type": kind, "date_published": date,
            "loaders": [loader], "game_versions": games, "files": [],
        }))
        .unwrap()
    }

    fn pack_instance(version: &str, game: &str, loader: &str) -> Instance {
        serde_json::from_value(serde_json::json!({
            "id": "x", "name": "x", "gameVersion": game, "loader": loader, "modpackVersion": version,
        }))
        .unwrap()
    }

    #[test]
    fn update_never_goes_back() {
        // Как их отдаёт Modrinth: релизы от новых к старым, потом беты.
        let list = [
            version("backport", "2026-05", "release", "fabric", &["1.20.1"]),
            version("neo", "2026-04", "release", "neoforge", &["1.21.1"]),
            version("next", "2026-03", "release", "fabric", &["1.21.4"]),
            version("same", "2026-02", "release", "fabric", &["1.21.1"]),
            version("cur", "2026-01", "release", "fabric", &["1.21.1"]),
            version("old", "2025-12", "release", "fabric", &["1.21.1"]),
            version("beta", "2026-06", "beta", "fabric", &["1.21.1"]),
        ];
        let update = |v: &str, g: &str, l: &str| pick_update(&list, &pack_instance(v, g, l)).map(|v| v.id.clone());
        assert_eq!(update("cur", "1.21.1", "fabric").as_deref(), Some("same"));
        assert_eq!(update("same", "1.21.1", "fabric").as_deref(), Some("next"));
        assert_eq!(update("next", "1.21.4", "fabric"), None, "бэкпорт, бета и другой загрузчик — не обновления");
        assert_eq!(update("beta", "1.21.1", "fabric"), None);
        assert_eq!(pick_install(&list).map(|v| v.id.as_str()), Some("next"));

        let moved = [
            version("new", "2026-02", "release", "neoforge", &["1.21.1"]),
            version("twin", "2026-02", "release", "neoforge", &["1.20.1"]),
            version("cur", "2026-01", "release", "forge", &["1.20.1"]),
        ];
        let next = pick_update(&moved, &pack_instance("cur", "1.20.1", "forge")).map(|v| v.id.clone());
        assert_eq!(next.as_deref(), Some("new"));
    }

    #[test]
    fn reads_both_manifests() {
        let old: Manifest = serde_json::from_str(r#"["mods/A.jar"]"#).unwrap();
        assert!(matches!(old, Manifest::Paths(p) if p == ["mods/A.jar"]));
        let files = vec![PackFile { path: "mods/A.jar".into(), sha1: "x".into() }];
        let new: Manifest = serde_json::from_slice(&manifest_json(&files)).unwrap();
        assert!(matches!(new, Manifest::Files(f) if f == files));
        assert_eq!(path_key("Mods\\Foo.jar"), path_key("./mods/foo.jar"));
    }

    #[test]
    fn rejects_versions_that_are_paths() {
        let index: MrIndex = serde_json::from_str(
            r#"{"name":"x","files":[],"dependencies":{"minecraft":"../../../evil","fabric-loader":"0.16.5"}}"#,
        )
        .unwrap();
        assert!(target(&index).is_err());
    }

    #[test]
    fn reads_loader_from_dependencies() {
        let index: MrIndex = serde_json::from_str(
            r#"{"name":"Друзья","files":[],"dependencies":{"minecraft":"1.21.1","fabric-loader":"0.16.5"}}"#,
        )
        .unwrap();
        let (game, loader, version) = target(&index).unwrap();
        assert_eq!((game.as_str(), loader, version.as_deref()), ("1.21.1", Loader::Fabric, Some("0.16.5")));

        let quilt: MrIndex = serde_json::from_str(
            r#"{"name":"q","files":[],"dependencies":{"minecraft":"1.20.1","quilt-loader":"0.20"}}"#,
        )
        .unwrap();
        assert!(target(&quilt).is_err());
    }
}

//! Контент сборки: моды, шейдеры и ресурспаки. Список, поиск и установка с
//! Modrinth (у модов — с зависимостями), включение и выключение, обновление
//! модов, оптимизация Sodium + Iris одной кнопкой.
//!
//! Выключенный файл — это `*.disabled`: игра его не видит, но он остаётся на
//! месте. Что лежит в файле, помним в `hearth-<вид>.json`, а для файлов,
//! положенных руками, спрашиваем Modrinth по sha1.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};

use crate::compat::{self, ModInfo};
use crate::error::{Error, Result};
use crate::fsx;
use crate::install::{Progress, ProgressFn, Stage};
use crate::instances::{Instance, Retarget};
use crate::modrinth;
use crate::{Launcher, Loader};

/// Набор модов, для которого уже проверены точные зависимости.
const PINS_STAMP: &str = "hearth-mods-checked.txt";
/// Номер правил проверки: изменили правила — сборки проверяются заново.
const PINS_RULES: u32 = 5;
/// Обновления, от которых отказались: с ними сборка не запустится.
const SKIPPED: &str = "hearth-mods-skipped.json";
/// Сюда скачиваем моды, пока решаем, подходят ли они.
const STAGING: &str = ".hearth-mods";
/// Прежние версии модов после «Обновить все»: по ним его можно отменить.
const PREVIOUS: &str = ".hearth-mods-prev";
const UPDATE_LOG: &str = "update.json";
/// Сколько версий мода пробуем, когда ищем совместимую.
const MAX_TRIES: usize = 12;
/// id проектов на Modrinth: по ним узнаём уже поставленные.
const SODIUM_PROJECT: &str = "AANobbMI";
const IRIS_PROJECT: &str = "YL57xq9U";
const DISABLED: &str = ".disabled";

/// Оптимизация вместо OptiFine: Sodium (FPS) и Iris (шейдеры).
/// Порядок важен: Iris требует точную версию Sodium и ставит её сам.
pub const OPTIMIZATION: [&str; 2] = ["iris", "sodium"];

/// Вид контента сборки.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(rename_all = "camelCase")]
pub enum ContentKind {
    Mod,
    Shader,
    ResourcePack,
}

impl ContentKind {
    pub fn dir(self) -> &'static str {
        match self {
            ContentKind::Mod => "mods",
            ContentKind::Shader => "shaderpacks",
            ContentKind::ResourcePack => "resourcepacks",
        }
    }

    fn index_file(self) -> &'static str {
        match self {
            ContentKind::Mod => "hearth-mods.json",
            ContentKind::Shader => "hearth-shaders.json",
            ContentKind::ResourcePack => "hearth-resourcepacks.json",
        }
    }

    fn project_type(self) -> &'static str {
        match self {
            ContentKind::Mod => "mod",
            ContentKind::Shader => "shader",
            ContentKind::ResourcePack => "resourcepack",
        }
    }

    fn ext(self) -> &'static str {
        match self {
            ContentKind::Mod => ".jar",
            ContentKind::Shader | ContentKind::ResourcePack => ".zip",
        }
    }

    fn noun(self) -> &'static str {
        match self {
            ContentKind::Mod => "мода",
            ContentKind::Shader => "шейдера",
            ContentKind::ResourcePack => "ресурспака",
        }
    }

    /// Загрузчики в терминах Modrinth и версия игры для фильтра.
    /// Шейдеры почти не зависят от версии игры, поэтому их не фильтруем по ней.
    fn filter<'a>(self, inst: &'a Instance) -> Result<(Vec<&'static str>, Option<&'a str>)> {
        match self {
            ContentKind::Mod => {
                let loader = inst.loader.modrinth().ok_or_else(|| {
                    Error::InvalidInput(
                        "Моды работают с Fabric, Forge или NeoForge. Выберите загрузчик для этой сборки.".into(),
                    )
                })?;
                Ok((vec![loader], Some(&inst.game_version)))
            }
            ContentKind::Shader => Ok((vec!["iris", "optifine"], None)),
            ContentKind::ResourcePack => Ok((vec!["minecraft"], Some(&inst.game_version))),
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct ModMeta {
    pub project_id: Option<String>,
    pub title: String,
    #[serde(default)]
    pub description: String,
    pub icon_url: Option<String>,
    pub version: Option<String>,
    /// id версии на Modrinth: по нему сверяем точные зависимости.
    #[serde(default)]
    pub version_id: Option<String>,
}

/// Что поставить: последнюю подходящую версию проекта или точную версию.
/// Строгая точная версия заменяет уже стоящую, нестрогая — только ставит
/// отсутствующий мод (см. [`strict_pins`]).
enum Want {
    Project(String),
    Version { pin: modrinth::Pin, strict: bool },
}

/// Чего хочет мод от других модов.
fn wants(file: &modrinth::ModFile) -> impl Iterator<Item = Want> {
    let strict = strict_pins(&file.project_id);
    let pinned = file.pinned.iter().cloned().map(move |pin| Want::Version { pin, strict });
    pinned.chain(file.required.iter().cloned().map(Want::Project))
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct InstalledMod {
    /// Имя файла без `.disabled`.
    pub file: String,
    pub enabled: bool,
    #[serde(flatten)]
    pub meta: ModMeta,
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ModHit {
    pub project_id: String,
    pub slug: Option<String>,
    pub title: String,
    pub description: String,
    pub icon_url: Option<String>,
    pub author: String,
    pub downloads: u64,
    pub installed: bool,
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ModSearch {
    pub hits: Vec<ModHit>,
    pub total: u32,
}

/// Доступное обновление мода.
#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ModUpdate {
    pub file: String,
    pub title: String,
    pub from: Option<String>,
    pub to: String,
}

/// Итог «Обновить все».
#[derive(Serialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct UpdateReport {
    pub updated: Vec<String>,
    /// Не обновлены: новая версия не работает с остальными модами сборки.
    pub skipped: Vec<String>,
}

/// Итог установки мода.
#[derive(Serialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct InstallReport {
    /// Названия поставленного: сам мод и его зависимости.
    pub installed: Vec<String>,
    /// Обязательные зависимости, которых нет под эту версию игры.
    pub missing: Vec<String>,
}

/// Чего не хватает моду (см. [`Launcher::plan_deps`]).
#[derive(Default)]
struct Deps {
    /// Что поставить.
    files: Vec<modrinth::ModFile>,
    /// Проекты, которые нужны и уже стоят.
    used: HashSet<String>,
    /// Проекты, которые нужны, но под эту игру их нет.
    missing: Vec<String>,
}

/// Отложенные обновления и набор модов, для которого это верно.
#[derive(Serialize, Deserialize, Default)]
struct Skipped {
    files: String,
    versions: HashSet<String>,
    /// Уронили игру: не ставим никогда, с любым набором модов. Выйдет следующая
    /// версия — предложим её.
    #[serde(default)]
    broken: HashSet<String>,
}

/// Обновление: файл, стоящая версия и новая.
struct Candidate {
    file: String,
    current: modrinth::Version,
    latest: modrinth::Version,
}

/// Скачанный файл, который заменит `olds` (пусто — новая зависимость).
#[derive(Clone)]
struct Item {
    olds: Vec<String>,
    file: modrinth::ModFile,
    path: PathBuf,
    info: Option<ModInfo>,
}

/// Одно обновление вместе с тем, без чего оно не работает: либо целиком, либо никак.
struct Bundle {
    main: String,
    items: Vec<Item>,
}

/// Одна замена в журнале обновления.
#[derive(Serialize, Deserialize, Clone, Debug)]
struct Change {
    added: String,
    version_id: String,
    /// Что лежало до неё (файл и запись индекса): файлы ждут в [`PREVIOUS`].
    removed: Vec<(String, ModMeta)>,
}

/// Журнал «Обновить все». Пишется до первой замены: если лаунчер закроют
/// посередине, по нему всё вернётся на место.
#[derive(Serialize, Deserialize, Clone, Debug)]
struct UpdateLog {
    /// Все замены сделаны.
    done: bool,
    game_version: String,
    loader: Loader,
    changes: Vec<Change>,
}

/// Обновление, которое можно отменить.
#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct UpdateUndo {
    /// Сколько модов вернётся к прежней версии.
    pub mods: u32,
}

/// Замена файла `old` уже скачанным `path`.
struct Swap {
    old: String,
    project: String,
    file: modrinth::ModFile,
    path: PathBuf,
}

pub(crate) type Index = HashMap<String, ModMeta>;

impl Launcher {
    pub(crate) fn content_dir(&self, id: &str, kind: ContentKind) -> PathBuf {
        self.instance_dir(id).join(kind.dir())
    }

    pub(crate) async fn read_index(&self, id: &str, kind: ContentKind) -> Index {
        let path = self.instance_dir(id).join(kind.index_file());
        match tokio::fs::read_to_string(&path).await {
            Ok(text) => serde_json::from_str(&text).unwrap_or_default(),
            Err(_) => Index::new(),
        }
    }

    /// Индекс без записей о файлах, которых в папке уже нет (удалили руками или
    /// установку прервали): иначе мод считался бы установленным.
    async fn live_index(&self, id: &str, kind: ContentKind) -> Index {
        let mut index = self.read_index(id, kind).await;
        let files: HashSet<String> = self.content_files(id, kind).await.into_iter().map(|(f, _)| f).collect();
        index.retain(|f, _| files.contains(f));
        index
    }

    pub(crate) async fn write_index(&self, id: &str, kind: ContentKind, index: &Index) -> Result<()> {
        let json = serde_json::to_vec_pretty(index).expect("index serializes");
        fsx::write_atomic(&self.instance_dir(id).join(kind.index_file()), &json).await?;
        Ok(())
    }

    /// Файлы в папке вида: (имя без `.disabled`, включён ли).
    pub(crate) async fn content_files(&self, id: &str, kind: ContentKind) -> Vec<(String, bool)> {
        let mut out = Vec::new();
        let Ok(mut entries) = tokio::fs::read_dir(self.content_dir(id, kind)).await else {
            return out;
        };
        while let Ok(Some(entry)) = entries.next_entry().await {
            if !entry.file_type().await.is_ok_and(|t| t.is_file()) {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if let Some(base) = name.strip_suffix(DISABLED) {
                if base.ends_with(kind.ext()) {
                    out.push((base.to_string(), false));
                }
            } else if name.ends_with(kind.ext()) {
                out.push((name, true));
            }
        }
        out.sort_by_key(|(name, _)| name.to_lowercase());
        out
    }

    fn content_path(&self, id: &str, kind: ContentKind, file: &str, enabled: bool) -> PathBuf {
        let dir = self.content_dir(id, kind);
        if enabled { dir.join(file) } else { dir.join(format!("{file}{DISABLED}")) }
    }

    /// Установленный контент с названиями и иконками.
    pub async fn list_content(&self, id: &str, kind: ContentKind) -> Result<Vec<InstalledMod>> {
        let files = self.content_files(id, kind).await;
        let mut index = self.read_index(id, kind).await;

        // Файлы, о которых мы ничего не знаем (положены руками или пришли с модпаком): спросим Modrinth.
        let unknown: Vec<&(String, bool)> = files.iter().filter(|(f, _)| !index.contains_key(f)).collect();
        if !unknown.is_empty() {
            let mut by_hash = Vec::new();
            for (file, enabled) in &unknown {
                if let Ok(hash) = sha1_file(&self.content_path(id, kind, file, *enabled)).await {
                    by_hash.push((hash, file.clone()));
                }
            }
            let hashes: Vec<String> = by_hash.iter().map(|(h, _)| h.clone()).collect();
            // Без интернета не запоминаем «мод без названия»: спросим, когда сеть появится.
            let (versions, online) = match modrinth::versions_by_hash(&self.http, &hashes).await {
                Ok(v) => (v, true),
                Err(_) => (HashMap::new(), false),
            };
            let ids: Vec<&str> = versions.values().map(|v| v.project_id.as_str()).collect();
            // Названия не пришли — тоже спросим в другой раз, а не запомним имена файлов.
            let (projects, online) = match modrinth::projects(&self.http, &ids).await {
                Ok(p) => (p, online),
                Err(_) => (Vec::new(), false),
            };
            let mut offline_names = HashMap::new();
            for (hash, file) in &by_hash {
                let meta = match versions.get(hash) {
                    Some(v) => {
                        let p = projects.iter().find(|p| p.id == v.project_id);
                        ModMeta {
                            project_id: Some(v.project_id.clone()),
                            title: p.map(|p| p.title.clone()).unwrap_or_else(|| file.clone()),
                            description: p.map(|p| p.description.clone()).unwrap_or_default(),
                            icon_url: p.and_then(|p| p.icon_url.clone()),
                            version: Some(v.version_number.clone()),
                            version_id: Some(v.id.clone()),
                        }
                    }
                    None => ModMeta {
                        title: file.trim_end_matches(kind.ext()).to_string(),
                        ..Default::default()
                    },
                };
                if online {
                    index.insert(file.clone(), meta);
                } else {
                    offline_names.insert(file.clone(), meta);
                }
            }
            if online {
                // Пока ждали ответа, список могла изменить установка: добавляем только своё.
                let mut fresh = self.read_index(id, kind).await;
                for (file, meta) in &index {
                    fresh.entry(file.clone()).or_insert_with(|| meta.clone());
                }
                self.write_index(id, kind, &fresh).await?;
                index = fresh;
            }
            index.extend(offline_names);
        }

        Ok(files
            .into_iter()
            .map(|(file, enabled)| {
                let meta = index.get(&file).cloned().unwrap_or_default();
                InstalledMod { file, enabled, meta }
            })
            .collect())
    }

    pub async fn list_mods(&self, id: &str) -> Result<Vec<InstalledMod>> {
        self.list_content(id, ContentKind::Mod).await
    }

    /// Поиск под версию и загрузчик сборки. Пустой запрос — популярное.
    pub async fn search_content(
        &self,
        inst: &Instance,
        kind: ContentKind,
        query: &str,
        category: Option<&str>,
        offset: u32,
    ) -> Result<ModSearch> {
        let (loaders, version) = kind.filter(inst)?;
        let q = modrinth::SearchQuery {
            query,
            loaders: &loaders,
            project_type: kind.project_type(),
            game_version: version,
            category,
            offset,
            limit: 20,
        };
        let found = modrinth::search(&self.http, q).await?;
        let index = self.live_index(&inst.id, kind).await;
        let installed: HashSet<String> = index.values().filter_map(|m| m.project_id.clone()).collect();
        Ok(ModSearch {
            total: found.total_hits,
            hits: found
                .hits
                .into_iter()
                .map(|h| ModHit {
                    installed: installed.contains(&h.project_id),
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

    /// Ставит проект (у модов — с обязательными зависимостями).
    /// Возвращает названия поставленного.
    pub async fn install_content(&self, inst: &Instance, kind: ContentKind, project: &str) -> Result<InstallReport> {
        let _guard = self.content_lock.lock().await;
        self.install_content_now(inst, kind, project).await
    }

    async fn install_content_now(&self, inst: &Instance, kind: ContentKind, project: &str) -> Result<InstallReport> {
        // Пока ждали очереди, сборку могли удалить: не создаём её папку заново.
        self.instance(&inst.id).await?;
        self.recover_update(&inst.id).await;
        let (loaders, version) = kind.filter(inst)?;
        // Файлы, положенные руками или модпаком, могли ещё не опознать: без этого
        // рядом лёг бы второй экземпляр той же библиотеки.
        let _ = self.list_content(&inst.id, kind).await;
        let mut index = self.live_index(&inst.id, kind).await;
        let Some(file) = self.best_file(project, &loaders, version).await? else {
            return Err(Error::InvalidInput(format!(
                "Этого {} нет для {} · {}",
                kind.noun(),
                inst.game_version,
                inst.loader.title()
            )));
        };
        let Deps { files: mut plan, used, missing } = match kind {
            ContentKind::Mod => self.plan_deps(&loaders, version, &index, &file).await?,
            _ => Deps::default(),
        };
        // Стоит, но выключен (остался от другой версии игры) — ставим вместо него.
        let on = self.content_files(&inst.id, kind).await;
        let on = on.iter().filter(|(_, on)| *on).filter_map(|(f, _)| index.get(f));
        if !on.into_iter().any(|m| m.project_id.as_deref() == Some(file.project_id.as_str())) {
            plan.insert(0, file);
        }
        // Сам мод — последним: если связь оборвётся, не останется мода без его
        // зависимостей, и повтор поставит всё.
        let mut installed = Vec::new();
        for file in plan.iter().rev() {
            installed.push(self.put_file(&inst.id, kind, &mut index, file, None).await?);
            // Сразу на диск: установку могут отменить посередине.
            self.write_index(&inst.id, kind, &index).await?;
        }
        installed.reverse();
        // Нужный мод стоит, но выключен: без него игра не запустится.
        let files = self.content_files(&inst.id, kind).await;
        let project_of = |f: &str| index.get(f).and_then(|m| m.project_id.clone());
        let on: HashSet<String> = files.iter().filter(|(_, on)| *on).filter_map(|(f, _)| project_of(f)).collect();
        for (f, enabled) in &files {
            let needed = !enabled && project_of(f).is_some_and(|p| used.contains(&p) && !on.contains(&p));
            if needed && self.made_for_game(inst, f, false).await {
                self.set_content_enabled(&inst.id, kind, f, true).await?;
            }
        }
        let missing: Vec<&str> = missing.iter().map(String::as_str).collect();
        let missing = match modrinth::projects(&self.http, &missing).await {
            Ok(list) => list.into_iter().map(|p| p.title).collect(),
            Err(_) => missing.into_iter().map(str::to_string).collect(),
        };
        Ok(InstallReport { installed, missing })
    }

    /// Последняя версия проекта. У Iris — последняя, чей Sodium есть под эту игру:
    /// самая новая Iris для 26.1.1 тянет Sodium, который работает только в 26.1.2.
    async fn best_file(&self, project: &str, loaders: &[&str], version: Option<&str>) -> Result<Option<modrinth::ModFile>> {
        let versions = modrinth::project_versions(&self.http, project, loaders, version).await?;
        for v in versions.iter().filter(|v| strict_pins(&v.project_id)).take(MAX_TRIES) {
            let mut fits = true;
            for pin in v.pinned() {
                let file = modrinth::version_file(&self.http, &pin.version_id).await?;
                fits &= file.is_some_and(|f| f.fits(loaders, version));
            }
            if fits {
                return Ok(modrinth::ModFile::from_version(v));
            }
        }
        Ok(versions.first().and_then(modrinth::ModFile::from_version))
    }

    /// Чего не хватает моду `root`: обязательные зависимости и зависимости
    /// зависимостей.
    async fn plan_deps(
        &self,
        loaders: &[&str],
        version: Option<&str>,
        index: &Index,
        root: &modrinth::ModFile,
    ) -> Result<Deps> {
        let mut plan: Vec<modrinth::ModFile> = Vec::new();
        let (mut used, mut missing) = (HashSet::new(), Vec::new());
        let mut queue: VecDeque<Want> = wants(root).collect();
        while let Some(want) = queue.pop_front() {
            let (project, strict) = match &want {
                Want::Project(p) => (Some(p.clone()), false),
                Want::Version { pin, strict } => (pin.project_id.clone(), *strict),
            };
            let planned = |p: &str, plan: &[modrinth::ModFile]| p == root.project_id || plan.iter().any(|f| f.project_id == p);
            if let Some(p) = project.as_deref().filter(|_| !strict) {
                if project_file(index, p).is_some() {
                    used.insert(p.to_string());
                    continue;
                }
                if planned(p, &plan) {
                    continue;
                }
            }
            let mut file = match &want {
                Want::Project(_) => None,
                // Авторы часто указывают версию для другой игры: такую не берём.
                Want::Version { pin, .. } => {
                    modrinth::version_file(&self.http, &pin.version_id).await?.filter(|f| f.fits(loaders, version))
                }
            };
            if file.is_none() {
                if let Some(p) = project.as_deref().filter(|p| project_file(index, p).is_none() && !planned(p, &plan)) {
                    file = self.best_file(p, loaders, version).await?;
                    if file.is_none() {
                        missing.push(p.to_string());
                    }
                }
            }
            let Some(file) = file else {
                tracing::warn!("Зависимость {project:?} недоступна для {version:?}");
                continue;
            };
            if let Some((_, meta)) = project_file(index, &file.project_id) {
                used.insert(file.project_id.clone());
                if !strict || meta.version_id.as_deref() == Some(file.version_id.as_str()) {
                    continue;
                }
            }
            if planned(&file.project_id, &plan) {
                if !strict || file.project_id == root.project_id {
                    continue;
                }
                plan.retain(|f| f.project_id != file.project_id);
            }
            queue.extend(wants(&file));
            plan.push(file);
        }
        Ok(Deps { files: plan, used, missing })
    }

    /// Зависимость или часть «Оптимизации»: вызывающий уже держит очередь.
    async fn install_mod(&self, inst: &Instance, project: &str) -> Result<InstallReport> {
        self.install_content_now(inst, ContentKind::Mod, project).await
    }

    /// Ставит файл вместо прежней версии того же проекта и записывает в индекс.
    /// `staged` — уже скачанный файл. Прежний удаляем только после того, как
    /// новый на месте: обрыв сети не должен оставить сборку без мода.
    async fn put_file(
        &self,
        id: &str,
        kind: ContentKind,
        index: &mut Index,
        file: &modrinth::ModFile,
        staged: Option<&Path>,
    ) -> Result<String> {
        check_file_name(&file.filename, kind)?;
        let dir = self.content_dir(id, kind);
        let dest = dir.join(&file.filename);
        match staged {
            Some(path) => fsx::rename_with_retry(path, &dest).await?,
            None => self.http.download(&file.url, &dest, file.checksum.as_ref(), |_, _| {}).await?,
        }
        let old: Vec<String> = index
            .iter()
            .filter(|(_, m)| m.project_id.as_deref() == Some(file.project_id.as_str()))
            .map(|(f, _)| f.clone())
            .collect();
        let mut known = None;
        for f in old {
            // Windows и Mac не различают регистр: `Mod.jar` и `mod.jar` — один файл.
            if f.to_lowercase() != file.filename.to_lowercase() {
                remove_if_exists(&dir.join(&f)).await?;
            }
            remove_if_exists(&dir.join(format!("{f}{DISABLED}"))).await?;
            known = index.remove(&f).filter(|m| !m.description.is_empty()).or(known);
        }
        let meta = self.meta_for(known, file).await;
        let title = meta.title.clone();
        index.insert(file.filename.clone(), meta);
        Ok(title)
    }

    /// Запись индекса для файла; название и иконку берём из прежней записи, если она есть.
    async fn meta_for(&self, known: Option<ModMeta>, file: &modrinth::ModFile) -> ModMeta {
        let meta = match known {
            Some(meta) => meta,
            None => {
                let info = modrinth::projects(&self.http, &[file.project_id.as_str()]).await.unwrap_or_default();
                let p = info.first();
                ModMeta {
                    title: p.map(|p| p.title.clone()).unwrap_or_else(|| file.filename.clone()),
                    description: p.map(|p| p.description.clone()).unwrap_or_default(),
                    icon_url: p.and_then(|p| p.icon_url.clone()),
                    ..Default::default()
                }
            }
        };
        ModMeta {
            project_id: Some(file.project_id.clone()),
            version: Some(file.version.clone()),
            version_id: Some(file.version_id.clone()),
            ..meta
        }
    }

    /// Моды прямо сейчас ставятся или обновляются.
    pub fn mods_busy(&self) -> bool {
        self.content_lock.try_lock().is_err()
    }

    pub async fn set_content_enabled(&self, id: &str, kind: ContentKind, file: &str, enabled: bool) -> Result<()> {
        check_file_name(file, kind)?;
        let from = self.content_path(id, kind, file, !enabled);
        let to = self.content_path(id, kind, file, enabled);
        if from.is_file() {
            fsx::rename_with_retry(&from, &to).await?;
        } else if !to.is_file() {
            return Err(Error::InvalidInput(format!("Файла {file} уже нет в папке")));
        }
        Ok(())
    }

    pub async fn remove_content(&self, id: &str, kind: ContentKind, file: &str) -> Result<()> {
        check_file_name(file, kind)?;
        let _guard = self.content_lock.lock().await;
        for enabled in [true, false] {
            let path = self.content_path(id, kind, file, enabled);
            if path.is_file() {
                tokio::fs::remove_file(&path).await?;
            }
        }
        let mut index = self.read_index(id, kind).await;
        if index.remove(file).is_some() {
            self.write_index(id, kind, &index).await?;
        }
        Ok(())
    }

    /// Включённые моды: (sha1, имя файла). Один и тот же мод бывает под двумя именами.
    async fn enabled_mod_hashes(&self, id: &str) -> Vec<(String, String)> {
        let mut out = Vec::new();
        for (file, enabled) in self.content_files(id, ContentKind::Mod).await {
            if enabled {
                if let Ok(h) = sha1_file(&self.content_path(id, ContentKind::Mod, &file, true)).await {
                    out.push((h, file));
                }
            }
        }
        out
    }

    /// Что новее на Modrinth. Sodium при включённом Iris не трогаем: Iris
    /// работает с одной версией. На Fabric остальное проверит [`Self::update_mods`]
    /// по самим файлам, а на Forge и NeoForge верим всем точным зависимостям.
    async fn update_candidates(&self, inst: &Instance) -> Result<Vec<Candidate>> {
        let Some(loader) = inst.loader.modrinth() else { return Ok(Vec::new()) };
        // В модпаке версии подобрал автор: по одному моду обновлять — значит сломать сборку.
        if inst.modpack.is_some() {
            return Ok(Vec::new());
        }
        let by_hash = self.enabled_mod_hashes(&inst.id).await;
        let hashes: Vec<String> = by_hash.iter().map(|(h, _)| h.clone()).collect();
        let current = modrinth::versions_by_hash(&self.http, &hashes).await?;
        // Менее надёжное, чем стоит сейчас, не предлагаем: к релизу — только релизы,
        // к бете — ещё и беты.
        let mut latest = HashMap::new();
        for (channel, allowed) in [("release", &["release"][..]), ("beta", &["release", "beta"][..]), ("alpha", &[][..])] {
            let group: Vec<String> =
                current.iter().filter(|(_, v)| v.version_type == channel).map(|(h, _)| h.clone()).collect();
            latest.extend(modrinth::latest_by_hash(&self.http, &group, &[loader], &inst.game_version, allowed).await?);
        }
        let pins: HashSet<String> = current
            .values()
            .filter(|v| inst.loader != Loader::Fabric || strict_pins(&v.project_id))
            .flat_map(|v| v.pinned())
            .map(|p| p.version_id)
            .collect();
        // Закреплённую версию не трогаем, пока она всех устраивает. Уже мешает
        // другому моду — обновление может это исправить.
        let mods = self.read_mods(inst).await;
        let trouble = compat::problems(&mods, &[]);
        let in_trouble = |file: &str| {
            mods.iter().any(|m| m.file == file && trouble.iter().any(|(from, needs)| *from == m.id || *needs == m.id))
        };
        let broken = self.skipped(&inst.id).await.broken;
        let mut out = Vec::new();
        for (hash, file) in by_hash {
            let (Some(cur), Some(new)) = (current.get(&hash).cloned(), latest.get(&hash).cloned()) else { continue };
            // Игрок сам поставил версию новее той, что отмечена для этой игры: не откатываем.
            let older = new.date_published <= cur.date_published;
            // Тот же файл под другим номером (мод и датапак одной версии): обновлять нечего.
            let same_file = new.primary_file().is_some_and(|f| f.hashes.sha1.as_deref() == Some(hash.as_str()));
            if cur.id == new.id || same_file || (pins.contains(&cur.id) && !in_trouble(&file)) || older || broken.contains(&new.id) {
                continue;
            }
            out.push(Candidate { file, current: cur, latest: new });
        }
        Ok(out)
    }

    /// Имена включённых модов одной строкой: изменился набор — изменится и она.
    async fn enabled_stamp(&self, id: &str) -> String {
        let files = self.content_files(id, ContentKind::Mod).await;
        files.into_iter().filter(|(_, on)| *on).map(|(f, _)| f).collect::<Vec<_>>().join("|")
    }

    /// Какие моды можно обновить.
    pub async fn mod_updates(&self, inst: &Instance) -> Result<Vec<ModUpdate>> {
        let mut candidates = self.update_candidates(inst).await?;
        // Эти уже пробовали: с таким набором модов они не работают.
        let skipped = self.skipped(&inst.id).await;
        if skipped.files == self.enabled_stamp(&inst.id).await {
            candidates.retain(|c| !skipped.versions.contains(&c.latest.id));
        }
        let index = self.read_index(&inst.id, ContentKind::Mod).await;
        let mut out: Vec<ModUpdate> = candidates
            .into_iter()
            .map(|c| ModUpdate {
                title: index.get(&c.file).map(|m| m.title.clone()).unwrap_or_else(|| c.file.clone()),
                file: c.file,
                from: Some(c.current.version_number),
                to: c.latest.version_number,
            })
            .collect();
        out.sort_by_key(|u| u.title.to_lowercase());
        Ok(out)
    }

    /// Обновляет моды, но только те, с которыми сборка останется рабочей: новые
    /// файлы сначала скачиваются отдельно, и по ним видно, что с чем не уживётся.
    /// Замена идёт целиком или никак, а прежние версии остаются для
    /// [`Self::undo_mod_update`].
    pub async fn update_mods(&self, inst: &Instance) -> Result<UpdateReport> {
        let _guard = self.content_lock.lock().await;
        self.recover_update(&inst.id).await;
        // Уже несовместимые моды заранее не чиним: починка откатывала бы то, что
        // обновление само приведёт в порядок, и отменить её было бы нельзя.
        let staging = self.staging(&inst.id).await?;
        let result = self.update_mods_in(inst, &staging).await;
        let _ = tokio::fs::remove_dir_all(&staging).await;
        result
    }

    async fn update_mods_in(&self, inst: &Instance, staging: &Path) -> Result<UpdateReport> {
        use futures_util::{StreamExt, TryStreamExt};
        let mut report = UpdateReport::default();
        let mut index = self.live_index(&inst.id, ContentKind::Mod).await;
        // Два файла одного мода обновляем одним: скачиваем раз, убираем оба.
        let mut by_version: HashMap<String, (modrinth::Version, Vec<String>)> = HashMap::new();
        for c in self.update_candidates(inst).await? {
            by_version.entry(c.latest.id.clone()).or_insert_with(|| (c.latest, Vec::new())).1.push(c.file);
        }
        if by_version.is_empty() {
            return Ok(report);
        }
        let shared = &index;
        let results: Vec<(String, String, Option<Bundle>)> = futures_util::stream::iter(by_version.into_values())
            .map(|(latest, mut olds)| async move {
                olds.sort();
                let main = olds[0].clone();
                match self.fetch_bundle(inst, staging, shared, &latest, olds).await {
                    Ok(bundle) => Ok((main, latest.id, bundle)),
                    Err(e) if e.is_unavailable() => Err(e),
                    // Файл пропал с Modrinth или повреждён: остальные это не касается.
                    Err(e) => {
                        tracing::warn!("{main}: {e}");
                        Ok((main, latest.id, None))
                    }
                }
            })
            .buffer_unordered(6)
            .try_collect()
            .await?;

        let mut skipped: Vec<(String, String)> = Vec::new();
        let mut ready = Vec::new();
        for (main, version, bundle) in results {
            match bundle {
                Some(b) => ready.push(b),
                None => skipped.push((main, version)),
            }
        }
        ready.sort_by(|a, b| a.main.cmp(&b.main));

        // Убираем обновления, пока новых причин не запуститься не останется.
        let base = self.read_mods(inst).await;
        let env = self.platform(inst).await;
        let before = compat::problems(&base, &env);
        loop {
            let items = merged(&ready);
            let replaced: HashSet<&String> = items.iter().flat_map(|i| &i.olds).collect();
            let mods: Vec<ModInfo> = base
                .iter()
                .filter(|m| !replaced.contains(&m.file))
                .cloned()
                .chain(items.iter().filter_map(|i| i.info.clone()))
                .collect();
            let Some((from, needs)) = compat::problems(&mods, &env).into_iter().find(|p| !before.contains(p)) else { break };
            // Виноват тот, кто требует, а если его не меняли — тот, кого он требует.
            let brings = |b: &Bundle, id: &str| b.items.iter().any(|i| i.info.as_ref().is_some_and(|m| m.provides(id)));
            let took = |b: &Bundle, id: &str| {
                base.iter().any(|m| m.provides(id) && b.items.iter().any(|i| i.olds.contains(&m.file)))
            };
            let guilty = ready
                .iter()
                .position(|b| brings(b, &from))
                .or_else(|| ready.iter().position(|b| brings(b, &needs) || took(b, &needs)));
            tracing::info!("Обновление не подходит: {from} и {needs}");
            match guilty {
                Some(i) => {
                    let b = ready.remove(i);
                    skipped.push((b.main, b.items[0].file.version_id.clone()));
                }
                // Кто виноват, не понять: лучше не обновить ничего.
                None => skipped.extend(ready.drain(..).map(|b| (b.main, b.items[0].file.version_id.clone()))),
            }
        }

        let title = |f: &String| index.get(f).map(|m| m.title.clone()).filter(|t| !t.is_empty()).unwrap_or_else(|| f.clone());
        report.updated = ready.iter().map(|b| title(&b.main)).collect();
        report.skipped = skipped.iter().map(|(f, _)| title(f)).collect();

        let items = merged(&ready);
        if !items.is_empty() {
            let mut log = UpdateLog {
                done: false,
                game_version: inst.game_version.clone(),
                loader: inst.loader,
                changes: Vec::new(),
            };
            let mut moves = Vec::new();
            for item in items {
                let removed: Vec<(String, ModMeta)> =
                    item.olds.iter().map(|f| (f.clone(), index.get(f).cloned().unwrap_or_default())).collect();
                let known = removed.iter().map(|(_, m)| m.clone()).find(|m| !m.description.is_empty());
                let meta = self.meta_for(known, &item.file).await;
                for (f, _) in &removed {
                    index.remove(f);
                }
                index.insert(item.file.filename.clone(), meta);
                moves.push(item.path);
                log.changes.push(Change { added: item.file.filename, version_id: item.file.version_id, removed });
            }
            let dir = self.instance_dir(&inst.id);
            tokio::task::spawn_blocking(move || apply_update(&dir, log, &moves, &index)).await??;
        }
        self.note_skipped(&inst.id, skipped.into_iter().map(|(_, v)| v).collect()).await?;
        Ok(report)
    }

    /// Скачивает обновление и всё новое, что ему нужно. `None` — обновлять нельзя.
    async fn fetch_bundle(
        &self,
        inst: &Instance,
        staging: &Path,
        index: &Index,
        latest: &modrinth::Version,
        olds: Vec<String>,
    ) -> Result<Option<Bundle>> {
        let Some(loader) = inst.loader.modrinth() else { return Ok(None) };
        let Some(file) = modrinth::ModFile::from_version(latest) else { return Ok(None) };
        let Deps { files: deps, .. } = self.plan_deps(&[loader], Some(&inst.game_version), index, &file).await?;
        let main = olds[0].clone();
        let mods = self.mods_dir(&inst.id);
        let mut items = Vec::new();
        for (n, file) in std::iter::once(file).chain(deps).enumerate() {
            check_file_name(&file.filename, ContentKind::Mod)?;
            // Одну зависимость могут качать сразу два обновления: у каждого свой файл.
            let path = staging.join(format!("{}-{}.jar", latest.id, file.version_id));
            self.http.download(&file.url, &path, file.checksum.as_ref(), |_, _| {}).await?;
            let info = read_mod(&path, &file.filename, inst.loader).await;
            if n == 0 {
                match (read_mod(&mods.join(&main), &main, inst.loader).await, &info) {
                    // Прежний файл читался, а новый — нет: он не для этого загрузчика.
                    (Some(_), None) => return Ok(None),
                    (Some(old), Some(new)) if compat::is_older(&new.version, &old.version) => return Ok(None),
                    _ => {}
                }
            }
            let olds = if n == 0 {
                olds.clone()
            } else {
                // Точная версия Sodium для нового Iris встаёт вместо прежней.
                let of_project = index.iter().filter(|(_, m)| m.project_id.as_deref() == Some(file.project_id.as_str()));
                of_project.map(|(f, _)| f.clone()).filter(|f| mods.join(f).is_file()).collect()
            };
            items.push(Item { olds, file, path, info });
        }
        Ok(Some(Bundle { main, items }))
    }

    /// Игра, загрузчик и Java, на которых запустится сборка. Чего не знаем, того в списке нет.
    async fn platform(&self, inst: &Instance) -> Vec<ModInfo> {
        let mut out = Vec::new();
        // Номера снапшотов загрузчики переписывают по-своему: не сравниваем.
        if inst.game_version.chars().all(|c| c.is_ascii_digit() || c == '.') {
            out.push(ModInfo::builtin("minecraft", &inst.game_version));
        }
        let mut loader = crate::share::loader_version(inst);
        // Fabric перед запуском обновится сам (см. `prepare_instance`).
        if inst.loader == Loader::Fabric && inst.loader_version.is_none() {
            loader = self.latest_fabric(&inst.game_version).await.ok().or(loader);
        }
        if let Some(v) = &loader {
            let ids: &[&str] = match inst.loader {
                Loader::Vanilla => &[],
                Loader::Fabric => &["fabricloader", "fabric-loader"],
                Loader::Forge => &["forge"],
                Loader::NeoForge => &["neoforge", "forge"],
            };
            out.extend(ids.iter().map(|id| ModInfo::builtin(id, v)));
        }
        if let Some(done) = inst.installed.as_ref().filter(|i| i.game_version == inst.game_version && self.version_ready(&i.version_id)) {
            if let Some(java) = self.resolve(&done.version_id).await.ok().and_then(|v| v.java_version) {
                out.push(ModInfo::builtin("java", &java.major_version.to_string()));
            }
        }
        out
    }

    /// Мод из сборки требует Fabric Loader новее `version`.
    pub(crate) async fn needs_newer_fabric(&self, inst: &Instance, version: &str) -> bool {
        let mods = self.read_mods(inst).await;
        let env = [ModInfo::builtin("fabricloader", version), ModInfo::builtin("fabric-loader", version)];
        compat::problems(&mods, &env).iter().any(|(_, needs)| env.iter().any(|e| e.id == *needs))
    }

    /// Запоминает обновления, которые с нынешним набором модов не предлагаем.
    async fn note_skipped(&self, id: &str, versions: HashSet<String>) -> Result<()> {
        let broken = self.skipped(id).await.broken;
        self.write_skipped(id, versions, broken).await
    }

    async fn skipped(&self, id: &str) -> Skipped {
        let text = tokio::fs::read_to_string(self.instance_dir(id).join(SKIPPED)).await.unwrap_or_default();
        serde_json::from_str(&text).unwrap_or_default()
    }

    async fn write_skipped(&self, id: &str, versions: HashSet<String>, broken: HashSet<String>) -> Result<()> {
        let note = Skipped { files: self.enabled_stamp(id).await, versions, broken };
        let json = serde_json::to_vec(&note).expect("skipped serializes");
        fsx::write_atomic(&self.instance_dir(id).join(SKIPPED), &json).await?;
        Ok(())
    }

    async fn update_log(&self, id: &str) -> Option<UpdateLog> {
        let text = tokio::fs::read_to_string(self.instance_dir(id).join(PREVIOUS).join(UPDATE_LOG)).await.ok()?;
        serde_json::from_str(&text).ok()
    }

    /// Обновление оборвали посередине (лаунчер закрыли, свет погас): возвращает
    /// всё как было. Вызывающий держит `content_lock`.
    async fn recover_update(&self, id: &str) {
        let Some(log) = self.update_log(id).await.filter(|l| !l.done) else { return };
        tracing::warn!("Обновление модов в {id} не закончилось: возвращаю прежние версии");
        let dir = self.instance_dir(id);
        match tokio::task::spawn_blocking(move || revert_update(&dir, &log)).await {
            Ok(Ok(_)) => {}
            Ok(Err(e)) => tracing::warn!("Не удалось вернуть прежние моды: {e}"),
            Err(e) => tracing::warn!("{e}"),
        }
    }

    /// Можно ли отменить последнее «Обновить все».
    pub async fn mod_update_undo(&self, inst: &Instance) -> Option<UpdateUndo> {
        let log = self.update_log(&inst.id).await?;
        // Под другую версию игры прежние моды не подойдут.
        if !log.done || log.game_version != inst.game_version || log.loader != inst.loader {
            return None;
        }
        let files: HashSet<String> = self.content_files(&inst.id, ContentKind::Mod).await.into_iter().map(|(f, _)| f).collect();
        let mods = log.changes.iter().filter(|c| !c.removed.is_empty() && files.contains(&c.added)).count() as u32;
        (mods > 0).then_some(UpdateUndo { mods })
    }

    /// Номер версии, на которую можно вернуть один обновлённый мод.
    pub(crate) async fn previous_version(&self, inst: &Instance, file: &str) -> Option<String> {
        self.mod_update_undo(inst).await?;
        let log = self.update_log(&inst.id).await?;
        let change = log.changes.into_iter().find(|c| c.added == file)?;
        let (old, meta) = change.removed.into_iter().next()?;
        Some(meta.version.unwrap_or(old))
    }

    /// Возвращает прежнюю версию одного мода из последнего «Обновить все»: он
    /// уронил игру, а остальные ни при чём. Эту его версию больше не ставим.
    pub async fn undo_one_mod(&self, inst: &Instance, file: &str) -> Result<()> {
        check_file_name(file, ContentKind::Mod)?;
        let _guard = self.content_lock.lock().await;
        self.recover_update(&inst.id).await;
        let gone = || Error::InvalidInput("Прежней версии этого мода уже нет".into());
        let log = self.update_log(&inst.id).await.filter(|l| l.done).ok_or_else(gone)?;
        if log.game_version != inst.game_version || log.loader != inst.loader {
            return Err(gone());
        }
        let (mine, rest): (Vec<Change>, Vec<Change>) = log.changes.iter().cloned().partition(|c| c.added == file);
        let change = mine.first().filter(|c| !c.removed.is_empty()).ok_or_else(gone)?;

        // Другие обновлённые моды могли рассчитывать на новую версию этого.
        let dir = self.instance_dir(&inst.id);
        let base = self.read_mods(inst).await;
        let mut after: Vec<ModInfo> = base.iter().filter(|m| m.file != file).cloned().collect();
        for (old, _) in &change.removed {
            after.extend(read_mod(&dir.join(PREVIOUS).join(old), old, inst.loader).await);
        }
        let env = self.platform(inst).await;
        let before = compat::problems(&base, &env);
        if let Some((from, needs)) = compat::problems(&after, &env).into_iter().find(|p| !before.contains(p)) {
            return Err(Error::InvalidInput(format!(
                "Прежняя версия не подходит к остальным обновлённым модам ({from} и {needs}). Верните все моды"
            )));
        }

        let version = change.version_id.clone();
        let one = UpdateLog { changes: mine, ..log.clone() };
        let rest = UpdateLog { changes: rest, ..log };
        tokio::task::spawn_blocking(move || revert_one(&dir, &one, &rest)).await??;
        let mut skipped = self.skipped(&inst.id).await;
        skipped.broken.insert(version);
        self.write_skipped(&inst.id, skipped.versions, skipped.broken).await
    }

    /// Возвращает моды, какими они были до последнего «Обновить все». Моды,
    /// которые игрок с тех пор удалил, не возвращаются, выключенные остаются
    /// выключенными. Те же обновления снова не предлагаются.
    pub async fn undo_mod_update(&self, inst: &Instance) -> Result<Vec<String>> {
        let _guard = self.content_lock.lock().await;
        self.recover_update(&inst.id).await;
        if self.mod_update_undo(inst).await.is_none() {
            return Err(Error::InvalidInput("Отменять нечего: обновления модов не было".into()));
        }
        let Some(log) = self.update_log(&inst.id).await else { return Ok(Vec::new()) };
        // Вместе с теми, от которых отказались ещё при обновлении.
        let mut versions = self.skipped(&inst.id).await.versions;
        versions.extend(log.changes.iter().map(|c| c.version_id.clone()));
        let dir = self.instance_dir(&inst.id);
        let restored = tokio::task::spawn_blocking(move || revert_update(&dir, &log)).await??;
        self.note_skipped(&inst.id, versions).await?;
        Ok(restored)
    }

    /// Пустая папка для скачанного, но ещё не поставленного.
    async fn staging(&self, id: &str) -> Result<PathBuf> {
        let dir = self.instance_dir(id).join(STAGING);
        let _ = tokio::fs::remove_dir_all(&dir).await;
        tokio::fs::create_dir_all(&dir).await?;
        Ok(dir)
    }

    /// Включённые моды с их требованиями.
    async fn read_mods(&self, inst: &Instance) -> Vec<ModInfo> {
        let (id, loader) = (inst.id.as_str(), inst.loader);
        let dir = self.content_dir(id, ContentKind::Mod);
        let files = self.content_files(id, ContentKind::Mod).await;
        tokio::task::spawn_blocking(move || {
            files
                .into_iter()
                .filter(|(_, on)| *on)
                .filter_map(|(f, _)| compat::read_mod(&dir.join(&f), &f, loader))
                .collect()
        })
        .await
        .unwrap_or_default()
    }

    /// Чинит перед запуском пары модов, с которыми загрузчик откажется запускать
    /// игру: подбирает версию мода, которая устраивает всех. Меняет только
    /// включённые моды; выключенный или удалённый игроком мод не возвращается.
    /// Возвращает, что поменяли. Пропускается, если моды не менялись.
    pub async fn reconcile_mods(&self, inst: &Instance) -> Result<Vec<String>> {
        let _guard = self.content_lock.lock().await;
        self.reconcile_now(inst).await
    }

    async fn reconcile_now(&self, inst: &Instance) -> Result<Vec<String>> {
        self.recover_update(&inst.id).await;
        // Автор модпака сам разрешил Fabric несовпадения версий: не вмешиваемся.
        let overridden = self.instance_dir(&inst.id).join("config").join("fabric_loader_dependencies.json").is_file();
        if overridden || self.mods_checked(inst).await {
            return Ok(Vec::new());
        }
        let staging = self.staging(&inst.id).await?;
        let result = self.reconcile_in(inst, &staging).await;
        let _ = tokio::fs::remove_dir_all(&staging).await;
        let (fixed, clean) = result?;
        // Отметку пишем по итоговому набору файлов. Не всё починилось — попробуем
        // завтра: автор мода мог выпустить подходящую версию.
        let mut stamp = self.mods_stamp(inst).await;
        if !clean {
            stamp.push_str(&today());
        }
        let _ = fsx::write_atomic(&self.instance_dir(&inst.id).join(PINS_STAMP), stamp.as_bytes()).await;
        Ok(fixed)
    }

    async fn mods_stamp(&self, inst: &Instance) -> String {
        format!("{PINS_RULES}|{}|{:?}|{}", inst.game_version, inst.loader, self.enabled_stamp(&inst.id).await)
    }

    /// Моды с прошлой проверки не менялись (или их нет).
    pub(crate) async fn mods_checked(&self, inst: &Instance) -> bool {
        let stamp = self.mods_stamp(inst).await;
        let saved = tokio::fs::read_to_string(self.instance_dir(&inst.id).join(PINS_STAMP)).await.unwrap_or_default();
        stamp.ends_with('|') || saved == stamp || saved == stamp + &today()
    }

    async fn reconcile_in(&self, inst: &Instance, staging: &Path) -> Result<(Vec<String>, bool)> {
        let kind = ContentKind::Mod;
        let by_hash = self.enabled_mod_hashes(&inst.id).await;
        let hashes: Vec<String> = by_hash.iter().map(|(h, _)| h.clone()).collect();
        let known = modrinth::versions_by_hash(&self.http, &hashes).await?;
        // Файл → версия на Modrinth (у модов не с Modrinth её нет, их не меняем).
        let mut versions: HashMap<String, (String, String)> = by_hash
            .iter()
            .filter_map(|(hash, file)| known.get(hash).map(|v| (file.clone(), (v.project_id.clone(), v.id.clone()))))
            .collect();
        let mut mods = self.read_mods(inst).await;
        let mut index = self.live_index(&inst.id, kind).await;
        let mut fixed = Vec::new();

        // Iris называет на Modrinth свою версию Sodium. Ставим её, только если с
        // нынешней он по своему же файлу не работает: иначе замена ломала бы моды,
        // которым нужен именно нынешний Sodium (Sodium Extra, Reese's). В модпаке
        // версии уже подобрал автор.
        let strict = known.values().filter(|v| strict_pins(&v.project_id) && inst.modpack.is_none());
        for pin in strict.flat_map(|v| v.pinned()).map(|p| p.version_id) {
            // Указанный Sodium бывает для соседней версии игры: такой не запустится.
            let loaders: Vec<&str> = inst.loader.modrinth().into_iter().collect();
            let file = modrinth::version_file(&self.http, &pin).await?;
            let Some(file) = file.filter(|f| f.fits(&loaders, Some(&inst.game_version))) else { continue };
            let Some(old) = versions.iter().find(|(_, (p, v))| *p == file.project_id && *v != pin).map(|(f, _)| f.clone())
            else {
                continue;
            };
            let before = compat::problems(&mods, &[]);
            let sodium = mods.iter().find(|m| m.file == old).map(|m| m.id.clone());
            if sodium.is_some_and(|id| !before.iter().any(|(from, needs)| *from == id || *needs == id)) {
                continue;
            }
            let path = staging.join("pin.jar");
            self.http.download(&file.url, &path, file.checksum.as_ref(), |_, _| {}).await?;
            let after = with_replaced(&mods, &old, read_mod(&path, &file.filename, inst.loader).await);
            if compat::problems(&after, &[]).iter().any(|c| !before.contains(c)) {
                continue;
            }
            adopt(&mut index, &old, &file.project_id);
            let title = self.put_file(&inst.id, kind, &mut index, &file, Some(&path)).await?;
            self.write_index(&inst.id, kind, &index).await?;
            fixed.push(format!("{title} {}", file.version));
            versions.remove(&old);
            versions.insert(file.filename.clone(), (file.project_id.clone(), file.version_id.clone()));
            mods = after;
        }

        // Подбор версий перебором — только на Fabric: на Forge и NeoForge требования
        // записывают вольно, и он менял бы рабочие моды.
        for _ in 0..if inst.loader == Loader::Fabric { 8 } else { 0 } {
            let Some((swaps, after)) = self.find_fix(inst, staging, &mods, &versions).await? else { break };
            for Swap { old, project, file, path } in swaps {
                adopt(&mut index, &old, &project);
                let title = self.put_file(&inst.id, kind, &mut index, &file, Some(&path)).await?;
                self.write_index(&inst.id, kind, &index).await?;
                fixed.push(format!("{title} {}", file.version));
                versions.remove(&old);
                versions.insert(file.filename.clone(), (project, file.version_id.clone()));
            }
            mods = after;
        }
        let left = compat::conflicts(&mods);
        for c in &left {
            tracing::warn!("Несовместимы: {} и {} {}", mods[c.from].name, mods[c.to].name, mods[c.to].version);
        }
        Ok((fixed, left.is_empty()))
    }

    /// Замены, после которых конфликтов станет меньше и не появится новых.
    /// Сначала пробуем поменять один мод, потом — вместе с теми, кому его новая
    /// версия не подойдёт (Sodium под Iris, а за ним и Reese's Sodium Options).
    async fn find_fix(
        &self,
        inst: &Instance,
        staging: &Path,
        mods: &[ModInfo],
        versions: &HashMap<String, (String, String)>,
    ) -> Result<Option<(Vec<Swap>, Vec<ModInfo>)>> {
        let before = compat::conflict_ids(mods);
        for chain in [false, true] {
            for c in compat::conflicts(mods) {
                let pair = (mods[c.from].id.clone(), mods[c.to].id.clone());
                // Сначала мод, чья версия не подошла, потом тот, кому она не подошла.
                for i in [c.to, c.from] {
                    for (swap, mut after) in self.alternatives(inst, staging, mods, i, versions).await? {
                        let mut swaps = vec![swap];
                        let mut left = compat::conflict_ids(&after);
                        if chain && !left.contains(&pair) {
                            for _ in 0..4 {
                                let Some((next, next_after)) = self
                                    .follow_up(inst, staging, &after, &before, &swaps, versions)
                                    .await?
                                else {
                                    break;
                                };
                                swaps.push(next);
                                after = next_after;
                            }
                            left = compat::conflict_ids(&after);
                        }
                        if compat::improves(&before, &left) {
                            return Ok(Some((swaps, after)));
                        }
                    }
                }
            }
        }
        Ok(None)
    }

    /// Следующая замена в цепочке: чинит конфликт, который появился из-за
    /// предыдущих, и не трогает то, что уже поменяли.
    async fn follow_up(
        &self,
        inst: &Instance,
        staging: &Path,
        mods: &[ModInfo],
        before: &[(String, String)],
        done: &[Swap],
        versions: &HashMap<String, (String, String)>,
    ) -> Result<Option<(Swap, Vec<ModInfo>)>> {
        let now = compat::conflict_ids(mods);
        for c in compat::conflicts(mods) {
            if before.contains(&(mods[c.from].id.clone(), mods[c.to].id.clone())) {
                continue;
            }
            for i in [c.from, c.to] {
                if done.iter().any(|s| s.file.filename == mods[i].file) {
                    continue;
                }
                for (swap, after) in self.alternatives(inst, staging, mods, i, versions).await? {
                    if compat::improves(&now, &compat::conflict_ids(&after)) {
                        return Ok(Some((swap, after)));
                    }
                }
            }
        }
        Ok(None)
    }

    /// Другие версии мода номер `i` и список модов с каждой из них. У модов не
    /// с Modrinth других версий не найти.
    async fn alternatives(
        &self,
        inst: &Instance,
        staging: &Path,
        mods: &[ModInfo],
        i: usize,
        versions: &HashMap<String, (String, String)>,
    ) -> Result<Vec<(Swap, Vec<ModInfo>)>> {
        let old = &mods[i].file;
        let (Some(loader), Some((project, current))) = (inst.loader.modrinth(), versions.get(old)) else {
            return Ok(Vec::new());
        };
        let all = modrinth::project_versions(&self.http, project, &[loader], Some(&inst.game_version)).await?;
        let mut out = Vec::new();
        for v in all.iter().filter(|v| v.id != *current).take(MAX_TRIES) {
            let Some(file) = modrinth::ModFile::from_version(v) else { continue };
            if check_file_name(&file.filename, ContentKind::Mod).is_err() {
                continue;
            }
            let path = staging.join(format!("{}.jar", file.version_id));
            if !path.is_file() {
                self.http.download(&file.url, &path, file.checksum.as_ref(), |_, _| {}).await?;
            }
            let Some(info) = read_mod(&path, &file.filename, inst.loader).await else { continue };
            let after = with_replaced(mods, old, Some(info));
            out.push((Swap { old: old.clone(), project: project.clone(), file, path }, after));
        }
        Ok(out)
    }

    /// После смены версии игры или загрузчика: каждый мод с Modrinth меняется
    /// на версию под новую игру, а моды, которых под неё нет, выключаются
    /// (иначе игра упадёт). Возвращает названия выключенных модов.
    pub async fn retarget_mods(&self, inst: &Instance, which: Retarget) -> Result<Vec<String>> {
        let _guard = self.content_lock.lock().await;
        self.recover_update(&inst.id).await;
        let pack = if which == Retarget::Own { self.pack_mods(&inst.id).await } else { HashSet::new() };
        let Some(loader) = inst.loader.modrinth() else {
            return Ok(Vec::new());
        };
        let kind = ContentKind::Mod;
        // Моды, положенные руками или из модпака, ещё могли не опознать.
        let _ = self.list_content(&inst.id, kind).await;
        let mut index = self.read_index(&inst.id, kind).await;
        let game = inst.game_version.as_str();
        let mut files = self.content_files(&inst.id, kind).await;
        files.retain(|(f, _)| !pack.contains(&f.to_lowercase()));
        // Сначала включённые: их замена убирает и выключенные копии того же мода.
        files.sort_by_key(|(_, on)| !on);

        // Одним запросом на все моды: по запросу на каждый в большой сборке
        // Modrinth не разрешит.
        let mut by_file = HashMap::new();
        for (file, on) in &files {
            if let Ok(h) = sha1_file(&self.content_path(&inst.id, kind, file, *on)).await {
                by_file.insert(file.clone(), h);
            }
        }
        let hashes: Vec<String> = by_file.values().cloned().collect();
        let known = modrinth::versions_by_hash(&self.http, &hashes).await?;
        let mut latest = modrinth::latest_by_hash(&self.http, &hashes, &[loader], game, &["release"]).await?;
        let rest: Vec<String> = known.keys().filter(|h| !latest.contains_key(*h)).cloned().collect();
        latest.extend(modrinth::latest_by_hash(&self.http, &rest, &[loader], game, &["release", "beta"]).await?);
        let rest: Vec<String> = known.keys().filter(|h| !latest.contains_key(*h)).cloned().collect();
        latest.extend(modrinth::latest_by_hash(&self.http, &rest, &[loader], game, &[]).await?);

        let mut disabled = Vec::new();
        let mut replaced = Vec::new();
        for (file, enabled) in files {
            let Some(meta) = index.get(&file).cloned() else { continue };
            let Some(project) = meta.project_id.clone() else { continue };
            let hash = by_file.get(&file);
            let found = match hash.filter(|h| known.contains_key(*h) && !strict_pins(&project)) {
                Some(h) => latest.get(h).and_then(modrinth::ModFile::from_version),
                None => self.best_file(&project, &[loader], Some(game)).await?,
            };
            match found {
                Some(f) if hash.is_some() && f.sha1() == hash.map(String::as_str) => {}
                Some(f) => {
                    self.put_file(&inst.id, kind, &mut index, &f, None).await?;
                    // Сразу на диск: смену версии могут прервать.
                    self.write_index(&inst.id, kind, &index).await?;
                    if enabled {
                        replaced.push(f);
                    } else {
                        self.set_content_enabled(&inst.id, kind, &f.filename, false).await?;
                    }
                }
                None if enabled => {
                    self.set_content_enabled(&inst.id, kind, &file, false).await?;
                    tracing::info!("{}: нет версии для {game}, мод выключен", meta.title);
                    disabled.push(meta.title);
                }
                None => {}
            }
        }
        // На другом загрузчике тем же модам нужны другие библиотеки (Fabric API).
        for f in replaced {
            for dep in self.plan_deps(&[loader], Some(game), &index, &f).await?.files {
                self.put_file(&inst.id, kind, &mut index, &dep, None).await?;
                self.write_index(&inst.id, kind, &index).await?;
            }
        }
        Ok(disabled)
    }

    /// Какие моды сборки сейчас работают.
    async fn present_projects(&self, id: &str) -> HashSet<String> {
        let index = self.read_index(id, ContentKind::Mod).await;
        let files = self.content_files(id, ContentKind::Mod).await;
        let on = files.iter().filter(|(_, on)| *on);
        on.filter_map(|(f, _)| index.get(f)?.project_id.clone()).collect()
    }

    /// Сделан ли лежащий в сборке мод для её версии игры. Обычно видно по самому
    /// файлу; номера снапшотов загрузчики пишут по-своему — о них спросим Modrinth.
    async fn made_for_game(&self, inst: &Instance, file: &str, enabled: bool) -> bool {
        let path = self.content_path(&inst.id, ContentKind::Mod, file, enabled);
        if inst.game_version.chars().all(|c| c.is_ascii_digit() || c == '.') {
            let Some(info) = read_mod(&path, file, inst.loader).await else { return false };
            let env = [ModInfo::builtin("minecraft", &inst.game_version)];
            return !compat::problems(&[info], &env).iter().any(|(_, needs)| needs == "minecraft");
        }
        let (Some(loader), Ok(hash)) = (inst.loader.modrinth(), sha1_file(&path).await) else { return false };
        let found = modrinth::versions_by_hash(&self.http, std::slice::from_ref(&hash)).await.unwrap_or_default();
        found
            .get(&hash)
            .and_then(modrinth::ModFile::from_version)
            .is_some_and(|f| f.fits(&[loader], Some(&inst.game_version)))
    }

    /// Включает или выключает уже лежащие в сборке Sodium и Iris.
    /// Так работает переключатель «Оптимизация и шейдеры»: выключили — моды
    /// остаются в папке как `.jar.disabled` и не грузятся, включили — вернулись.
    /// Оставшиеся от другой версии игры не включаем: с ними она не запустится.
    pub async fn set_optimization_enabled(&self, inst: &Instance, enabled: bool) -> Result<()> {
        let id = inst.id.as_str();
        let index = self.read_index(id, ContentKind::Mod).await;
        for (file, is_on) in self.content_files(id, ContentKind::Mod).await {
            if is_on == enabled {
                continue;
            }
            let ours = index
                .get(&file)
                .and_then(|m| m.project_id.as_deref())
                .is_some_and(|p| OPTIMIZATION.iter().any(|slug| slug_matches(slug, p)));
            if ours && (!enabled || self.made_for_game(inst, &file, false).await) {
                self.set_content_enabled(id, ContentKind::Mod, &file, enabled).await?;
            }
        }
        Ok(())
    }

    /// Игрок сам выключает или удаляет мод в списке. Sodium и Iris при включённой
    /// «Оптимизации» запуск вернул бы на место, поэтому снимаем и её. Без Sodium
    /// не работает Iris — выключаем и его. Возвращает сборку, если она изменилась.
    /// Вызывать до удаления файла: мод узнаём по индексу.
    pub async fn release_optimization(&self, id: &str, kind: ContentKind, file: &str) -> Result<Option<Instance>> {
        if kind != ContentKind::Mod {
            return Ok(None);
        }
        let index = self.read_index(id, kind).await;
        let project = |file: &str| index.get(file).and_then(|m| m.project_id.as_deref());
        let sodium = match project(file) {
            Some(SODIUM_PROJECT) => true,
            Some(IRIS_PROJECT) => false,
            _ => return Ok(None),
        };
        let inst = self.instance(id).await?;
        if inst.modpack.is_some() || !inst.optimization {
            return Ok(None);
        }
        if sodium {
            for (other, enabled) in self.content_files(id, kind).await {
                if enabled && project(&other) == Some(IRIS_PROJECT) {
                    self.set_content_enabled(id, kind, &other, false).await?;
                }
            }
        }
        Ok(Some(self.edit_instance(id, |i| i.optimization = false).await?))
    }

    /// Sodium + Iris (и их зависимости), если их ещё нет. Iris ставится первым:
    /// он сам подтянет ту версию Sodium, с которой совместим.
    pub async fn ensure_optimization(&self, inst: &Instance, progress: ProgressFn<'_>) -> Result<()> {
        let _guard = self.content_lock.lock().await;
        // Выключенные ранее — просто включаем обратно.
        let _ = self.list_content(&inst.id, ContentKind::Mod).await;
        self.set_optimization_enabled(inst, true).await?;
        let mut reported = false;
        for slug in OPTIMIZATION {
            // Проверяем каждый раз заново: Iris мог уже поставить Sodium.
            let have = self.present_projects(&inst.id).await;
            if have.iter().any(|id| slug_matches(slug, id)) {
                continue;
            }
            if !reported {
                progress(Progress::new(Stage::Mods, 0, 0));
                reported = true;
            }
            match self.install_mod(inst, slug).await {
                Ok(_) => {}
                // Под очень новую или старую версию Sodium/Iris может ещё не выйти: игра всё равно запустится.
                Err(Error::InvalidInput(msg)) => tracing::warn!("{slug}: {msg}"),
                // Своя папка недоступна — это уже не про Modrinth.
                Err(e @ Error::Io(_)) => return Err(e),
                // Без интернета (или если Modrinth закрыт для страны) играем без
                // оптимизации; поставим при следующем запуске.
                Err(e) => {
                    tracing::warn!("{slug} не скачать: {e}");
                    return Ok(());
                }
            }
        }
        Ok(())
    }
}

fn slug_matches(slug: &str, project_id: &str) -> bool {
    matches!((slug, project_id), ("sodium", SODIUM_PROJECT) | ("iris", IRIS_PROJECT))
}

/// Обязателен ли точный номер версии, который мод указал на Modrinth. Только у
/// Iris: он и правда работает с одной версией Sodium. Другие моды часто
/// указывают там версию, с которой их собирали, — подмена по ней откатывала бы
/// Sodium и ломала сборку.
fn strict_pins(project_id: &str) -> bool {
    project_id == IRIS_PROJECT
}

/// Файл проекта среди стоящих.
fn project_file<'a>(index: &'a Index, project: &str) -> Option<(&'a String, &'a ModMeta)> {
    index.iter().find(|(_, m)| m.project_id.as_deref() == Some(project))
}

/// Файл есть в папке, а в индексе его может не быть (положили руками):
/// записываем проект, чтобы новая версия его заменила, а не легла рядом.
fn adopt(index: &mut Index, file: &str, project: &str) {
    let meta = index.entry(file.to_string()).or_insert_with(|| ModMeta { title: file.to_string(), ..Default::default() });
    // Запись могла появиться раньше, чем мод на Modrinth.
    meta.project_id = Some(project.to_string());
}

/// Номер дня для отметки «проверено сегодня».
fn today() -> String {
    format!("|день {}", crate::instances::now() / 86_400)
}

/// Все файлы обновлений; общую для нескольких зависимость берём один раз.
fn merged(ready: &[Bundle]) -> Vec<Item> {
    let mut projects = HashSet::new();
    // Сначала сами обновления: они важнее той же библиотеки в зависимостях.
    let first = ready.iter().filter_map(|b| b.items.first());
    let rest = ready.iter().flat_map(|b| b.items.iter().skip(1));
    first.chain(rest).filter(|i| projects.insert(i.file.project_id.clone())).cloned().collect()
}

/// Путь включённого или выключенного файла мода, если он есть, и включён ли он.
fn find_mod(mods: &Path, file: &str) -> Option<(PathBuf, bool)> {
    let on = mods.join(file);
    if on.is_file() {
        return Some((on, true));
    }
    let off = mods.join(format!("{file}{DISABLED}"));
    off.is_file().then_some((off, false))
}

/// Заменяет моды: прежние уходят в [`PREVIOUS`], новые (`staged`, по порядку
/// журнала) встают на их место. Любая ошибка возвращает всё назад.
fn apply_update(dir: &Path, mut log: UpdateLog, staged: &[PathBuf], index: &Index) -> Result<()> {
    let mods = dir.join(ContentKind::Mod.dir());
    let prev = dir.join(PREVIOUS);
    if prev.exists() {
        std::fs::remove_dir_all(&prev)?;
    }
    std::fs::create_dir_all(&prev)?;
    // Под именем нового файла уже лежит чужой: его тоже сохраняем.
    let taken: HashSet<String> = log.changes.iter().flat_map(|c| &c.removed).map(|(f, _)| f.to_lowercase()).collect();
    for c in &mut log.changes {
        if !taken.contains(&c.added.to_lowercase()) && mods.join(&c.added).is_file() {
            c.removed.push((c.added.clone(), ModMeta::default()));
        }
    }
    let write_log = |log: &UpdateLog| {
        fsx::write_atomic_sync(&prev.join(UPDATE_LOG), &serde_json::to_vec_pretty(log).expect("log serializes"))
    };
    write_log(&log)?;
    let swap = || -> Result<()> {
        for (c, new) in log.changes.iter().zip(staged) {
            for (old, _) in &c.removed {
                fsx::rename_with_retry_sync(&mods.join(old), &prev.join(old))?;
            }
            fsx::rename_with_retry_sync(new, &mods.join(&c.added))?;
        }
        let index = serde_json::to_vec_pretty(index).expect("index serializes");
        fsx::write_atomic_sync(&dir.join(ContentKind::Mod.index_file()), &index)?;
        write_log(&UpdateLog { done: true, ..log.clone() })?;
        Ok(())
    };
    swap().inspect_err(|e| {
        tracing::warn!("Обновление модов не удалось, возвращаю прежние: {e}");
        if let Err(e) = revert_update(dir, &log) {
            tracing::warn!("Вернём при следующем запуске: {e}");
        }
    })
}

/// Возвращает прежние моды по журналу. Возвращает их названия.
fn revert_update(dir: &Path, log: &UpdateLog) -> Result<Vec<String>> {
    let restored = revert_changes(dir, log)?;
    // Журнал — последним: оборвётся здесь, возврат повторится.
    std::fs::remove_dir_all(dir.join(PREVIOUS))?;
    Ok(restored)
}

/// Возвращает только `one`; остальное (`rest`) по-прежнему можно отменить.
fn revert_one(dir: &Path, one: &UpdateLog, rest: &UpdateLog) -> Result<()> {
    revert_changes(dir, one)?;
    let path = dir.join(PREVIOUS).join(UPDATE_LOG);
    fsx::write_atomic_sync(&path, &serde_json::to_vec_pretty(rest).expect("log serializes"))?;
    Ok(())
}

fn revert_changes(dir: &Path, log: &UpdateLog) -> Result<Vec<String>> {
    let mods = dir.join(ContentKind::Mod.dir());
    let prev = dir.join(PREVIOUS);
    let index_path = dir.join(ContentKind::Mod.index_file());
    let mut index: Index =
        std::fs::read_to_string(&index_path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    let mut restored = Vec::new();
    for c in &log.changes {
        let added = find_mod(&mods, &c.added);
        // Обновлённый мод игрок уже удалил: прежний ему тоже не нужен.
        if log.done && added.is_none() {
            continue;
        }
        let enabled = added.as_ref().is_none_or(|(_, on)| *on);
        // Не дошли до этой замены: на месте лежит сам прежний файл.
        if !log.done && c.removed.iter().any(|(f, _)| *f == c.added && !prev.join(f).is_file()) {
            continue;
        }
        let mut same = false;
        for (old, meta) in &c.removed {
            let saved = prev.join(old);
            if !saved.is_file() {
                continue;
            }
            // Сначала прежний на место, потом убираем новый: без мода сборка не останется.
            let name = if enabled { old.clone() } else { format!("{old}{DISABLED}") };
            fsx::rename_with_retry_sync(&saved, &mods.join(name))?;
            same |= old.to_lowercase() == c.added.to_lowercase();
            if meta.title.is_empty() {
                index.remove(old);
            } else {
                index.insert(old.clone(), meta.clone());
                restored.push(meta.title.clone());
            }
        }
        if let (Some((path, _)), false) = (&added, same) {
            std::fs::remove_file(path)?;
            index.remove(&c.added);
        }
    }
    fsx::write_atomic_sync(&index_path, &serde_json::to_vec_pretty(&index).expect("index serializes"))?;
    Ok(restored)
}

async fn read_mod(path: &Path, file: &str, loader: Loader) -> Option<ModInfo> {
    let (path, file) = (path.to_path_buf(), file.to_string());
    tokio::task::spawn_blocking(move || compat::read_mod(&path, &file, loader)).await.ok().flatten()
}

/// Список модов после замены файла `old`. Не прочитали новый — он просто выпадает.
fn with_replaced(mods: &[ModInfo], old: &str, new: Option<ModInfo>) -> Vec<ModInfo> {
    mods.iter().filter(|m| m.file != old).cloned().chain(new).collect()
}

async fn remove_if_exists(path: &Path) -> Result<()> {
    match tokio::fs::remove_file(path).await {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
}

pub(crate) fn check_file_name(file: &str, kind: ContentKind) -> Result<()> {
    if file.contains(['/', '\\']) || file.contains("..") || !file.ends_with(kind.ext()) {
        return Err(Error::InvalidInput(format!("Некорректное имя файла: {file}")));
    }
    Ok(())
}

pub(crate) async fn sha1_file(path: &Path) -> std::io::Result<String> {
    let data = tokio::fs::read(path).await?;
    Ok(hex::encode(Sha1::digest(&data).as_slice()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Loader, Paths};

    /// Папка сборки с модами `a` и `b` версии 1 и скачанными версиями 2.
    fn update_fixture(name: &str) -> (PathBuf, UpdateLog, Vec<PathBuf>, Index) {
        let dir = std::env::temp_dir().join(format!("hearth-update-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("mods")).unwrap();
        std::fs::create_dir_all(dir.join(STAGING)).unwrap();
        let meta = |t: &str| ModMeta { title: t.into(), project_id: Some(t.into()), ..Default::default() };
        let (mut changes, mut staged, mut before, mut after) = (Vec::new(), Vec::new(), Index::new(), Index::new());
        for (id, old, new) in [("a", "a-1.jar", "a-2.jar"), ("b", "b.jar", "b.jar")] {
            std::fs::write(dir.join("mods").join(old), format!("{id}1")).unwrap();
            let path = dir.join(STAGING).join(format!("{id}.jar"));
            std::fs::write(&path, format!("{id}2")).unwrap();
            staged.push(path);
            before.insert(old.into(), meta(id));
            after.insert(new.into(), meta(id));
            changes.push(Change { added: new.into(), version_id: format!("{id}2"), removed: vec![(old.into(), meta(id))] });
        }
        std::fs::write(dir.join("hearth-mods.json"), serde_json::to_vec(&before).unwrap()).unwrap();
        (dir, UpdateLog { done: false, game_version: "1".into(), loader: Loader::Fabric, changes }, staged, after)
    }

    fn mods_in(dir: &Path) -> Vec<(String, String)> {
        let mut out: Vec<_> = std::fs::read_dir(dir.join("mods"))
            .unwrap()
            .flatten()
            .map(|e| (e.file_name().to_string_lossy().into_owned(), std::fs::read_to_string(e.path()).unwrap()))
            .collect();
        out.sort();
        out
    }

    fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
    }

    fn saved_log(dir: &Path) -> UpdateLog {
        serde_json::from_str(&std::fs::read_to_string(dir.join(PREVIOUS).join(UPDATE_LOG)).unwrap()).unwrap()
    }

    #[test]
    fn update_can_be_undone() {
        let (dir, log, staged, index) = update_fixture("undo");
        apply_update(&dir, log, &staged, &index).unwrap();
        assert_eq!(mods_in(&dir), pairs(&[("a-2.jar", "a2"), ("b.jar", "b2")]));
        // Игрок успел выключить один из модов: выключенным он и вернётся.
        std::fs::rename(dir.join("mods/a-2.jar"), dir.join("mods/a-2.jar.disabled")).unwrap();
        let log = saved_log(&dir);
        assert!(log.done);
        assert_eq!(revert_update(&dir, &log).unwrap(), ["a", "b"]);
        assert_eq!(mods_in(&dir), pairs(&[("a-1.jar.disabled", "a1"), ("b.jar", "b1")]));
        let index: Index = serde_json::from_str(&std::fs::read_to_string(dir.join("hearth-mods.json")).unwrap()).unwrap();
        assert!(index.contains_key("a-1.jar") && !index.contains_key("a-2.jar"));
        assert!(!dir.join(PREVIOUS).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn one_mod_can_be_returned() {
        let (dir, log, staged, index) = update_fixture("one");
        apply_update(&dir, log, &staged, &index).unwrap();
        let log = saved_log(&dir);
        let (one, rest): (Vec<Change>, Vec<Change>) = log.changes.iter().cloned().partition(|c| c.added == "a-2.jar");
        revert_one(&dir, &UpdateLog { changes: one, ..log.clone() }, &UpdateLog { changes: rest, ..log }).unwrap();
        assert_eq!(mods_in(&dir), pairs(&[("a-1.jar", "a1"), ("b.jar", "b2")]));
        // Остальное обновление по-прежнему можно отменить.
        assert_eq!(revert_update(&dir, &saved_log(&dir)).unwrap(), ["b"]);
        assert_eq!(mods_in(&dir), pairs(&[("a-1.jar", "a1"), ("b.jar", "b1")]));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn failed_update_leaves_mods_as_they_were() {
        let (dir, log, staged, index) = update_fixture("fail");
        // Второй файл не встанет на место: первый уже заменён, вернуть надо оба.
        std::fs::remove_file(&staged[1]).unwrap();
        assert!(apply_update(&dir, log, &staged, &index).is_err());
        assert_eq!(mods_in(&dir), pairs(&[("a-1.jar", "a1"), ("b.jar", "b1")]));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn interrupted_update_is_rolled_back() {
        for stop in 0..4 {
            let (dir, log, staged, _) = update_fixture(&format!("cut{stop}"));
            let prev = dir.join(PREVIOUS);
            std::fs::create_dir_all(&prev).unwrap();
            std::fs::write(prev.join(UPDATE_LOG), serde_json::to_vec(&log).unwrap()).unwrap();
            // Питание пропало после `stop` переименований.
            let steps = [
                (dir.join("mods/a-1.jar"), prev.join("a-1.jar")),
                (staged[0].clone(), dir.join("mods/a-2.jar")),
                (dir.join("mods/b.jar"), prev.join("b.jar")),
                (staged[1].clone(), dir.join("mods/b.jar")),
            ];
            for (from, to) in &steps[..=stop] {
                std::fs::rename(from, to).unwrap();
            }
            revert_update(&dir, &saved_log(&dir)).unwrap();
            assert_eq!(mods_in(&dir), pairs(&[("a-1.jar", "a1"), ("b.jar", "b1")]), "после шага {stop}");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[tokio::test]
    async fn disabling_sodium_releases_optimization() {
        let root = std::env::temp_dir().join(format!("hearth-mods-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let launcher = Launcher::new(Paths::new(root.clone())).unwrap();
        let inst = launcher.create_instance("t", "26.1.2", Loader::Fabric).await.unwrap();
        let dir = launcher.content_dir(&inst.id, ContentKind::Mod);
        std::fs::create_dir_all(&dir).unwrap();
        let mut index = Index::new();
        for (file, project) in [("sodium.jar", SODIUM_PROJECT), ("iris.jar", IRIS_PROJECT), ("other.jar", "x")] {
            std::fs::write(dir.join(file), file).unwrap();
            index.insert(file.into(), ModMeta { project_id: Some(project.into()), ..Default::default() });
        }
        launcher.write_index(&inst.id, ContentKind::Mod, &index).await.unwrap();

        let other = launcher.release_optimization(&inst.id, ContentKind::Mod, "other.jar").await.unwrap();
        assert!(other.is_none());

        let changed = launcher.release_optimization(&inst.id, ContentKind::Mod, "sodium.jar").await.unwrap();
        assert!(!changed.unwrap().optimization);
        assert!(!launcher.instance(&inst.id).await.unwrap().optimization);
        assert!(dir.join("iris.jar.disabled").is_file());
        assert!(dir.join("sodium.jar").is_file(), "сам Sodium выключает вызывающий");
        let _ = std::fs::remove_dir_all(&root);
    }
}

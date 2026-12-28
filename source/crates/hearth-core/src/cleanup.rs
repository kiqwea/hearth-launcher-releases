//! Очистка места: версии игры, Java, библиотеки и ассеты, которые не нужны
//! ни одной сборке. Всё это лаунчер скачает заново, если понадобится.
//!
//! Чтобы не удалять то, к чему игрок вот-вот вернётся (переключил версию
//! туда-обратно), файл удаляется, только если ни одной сборке он не нужен
//! [`GRACE`] подряд. Когда что-то было нужно в последний раз, помним в
//! `cleanup.json`.
//!
//! Папки сборок (`instances\`) очистка не трогает никогда: там миры, моды
//! и настройки.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::instances::{Instance, now};
use crate::meta::{AssetIndex, MavenName, VersionJson};
use crate::Launcher;

/// Сколько файл должен быть не нужен, чтобы его удалили.
pub const GRACE: Duration = Duration::from_secs(14 * 24 * 60 * 60);
const STATE: &str = "cleanup.json";

/// Сколько места занимает лаунчер и сколько из этого не нужно сборкам.
#[derive(Serialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct DiskUsage {
    /// Вся папка лаунчера.
    pub total: u64,
    /// Миры, моды и настройки (папки сборок).
    pub instances: u64,
    /// Не нужно ни одной сборке сейчас: удалится само, если так и останется.
    pub unused: u64,
}

#[derive(Serialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct CleanupReport {
    pub freed: u64,
    pub removed: Vec<String>,
}

/// Когда версия или Java в последний раз были нужны (секунды Unix).
#[derive(Serialize, Deserialize, Default)]
struct State {
    #[serde(default)]
    versions: HashMap<String, u64>,
    #[serde(default)]
    java: HashMap<u32, u64>,
}

/// Что удалить.
#[derive(Default, Debug)]
struct Plan {
    versions: Vec<String>,
    java: Vec<u32>,
    files: Vec<PathBuf>,
    /// Не нужно сейчас (включая то, что ещё ждёт своих двух недель).
    unused_bytes: u64,
}

fn size_of(path: &Path) -> u64 {
    let Ok(meta) = std::fs::symlink_metadata(path) else { return 0 };
    if meta.is_file() {
        return meta.len();
    }
    std::fs::read_dir(path)
        .map(|it| it.flatten().map(|e| size_of(&e.path())).sum())
        .unwrap_or(0)
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Option<T> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

struct Scan<'a> {
    launcher: &'a Launcher,
    jsons: HashMap<String, VersionJson>,
}

impl Scan<'_> {
    fn version(&mut self, id: &str) -> Option<&VersionJson> {
        if !self.jsons.contains_key(id) {
            let v: VersionJson = read_json(&self.launcher.paths.version_json(id))?;
            self.jsons.insert(id.to_string(), v);
        }
        self.jsons.get(id)
    }

    /// Версия и всё, от чего она зависит (`inheritsFrom`, чужой `jar`).
    fn chain(&mut self, id: &str, out: &mut HashSet<String>) {
        let mut queue = vec![id.to_string()];
        while let Some(id) = queue.pop() {
            if !out.insert(id.clone()) || out.len() > 32 {
                continue;
            }
            if let Some(v) = self.version(&id) {
                queue.extend(v.inherits_from.clone());
                queue.extend(v.jar.clone());
            }
        }
    }

    /// Java, которую выберет запуск этой версии (первая установленная подходящая).
    fn java_for(&mut self, id: &str) -> Option<u32> {
        let mut required = None;
        let mut jar = id.to_string();
        let mut cur = Some(id.to_string());
        while let Some(c) = cur {
            let v = self.version(&c)?.clone();
            required = required.or(v.java_version.map(|j| j.major_version));
            jar = v.jar.clone().unwrap_or(v.id.clone());
            cur = v.inherits_from;
        }
        let required = required.unwrap_or_else(|| crate::java::fallback_major(&jar));
        crate::java::candidates(required)
            .into_iter()
            .find(|m| self.launcher.java.is_installed(*m))
    }

    /// Файлы библиотек, которые версия перечисляет явно.
    fn libraries(&mut self, id: &str) -> Vec<PathBuf> {
        let root = self.launcher.paths.libraries_dir();
        let Some(v) = self.version(id) else { return Vec::new() };
        let mut out = Vec::new();
        for lib in &v.libraries {
            let downloads = lib.downloads.as_ref();
            match downloads.and_then(|d| d.artifact.as_ref()).and_then(|a| a.path.clone()) {
                Some(p) => out.push(root.join(p)),
                None => out.extend(MavenName::parse(&lib.name).map(|m| root.join(m.path()))),
            }
            for c in downloads.and_then(|d| d.classifiers.as_ref()).into_iter().flat_map(|c| c.values()) {
                out.extend(c.path.as_ref().map(|p| root.join(p)));
            }
        }
        out
    }

    fn asset_index(&mut self, id: &str) -> Option<String> {
        let mut cur = Some(id.to_string());
        while let Some(c) = cur {
            let v = self.version(&c)?;
            if let Some(i) = &v.asset_index {
                return Some(i.id.clone());
            }
            cur = v.inherits_from.clone();
        }
        None
    }
}

impl Launcher {
    /// Решает, что удалить, и обновляет `cleanup.json`. Ничего не удаляет.
    fn plan_cleanup(&self, instances: &[Instance], now: u64, grace: Duration) -> Plan {
        let state_path = self.paths.root().join(STATE);
        let mut state: State = read_json(&state_path).unwrap_or_default();
        let mut scan = Scan { launcher: self, jsons: HashMap::new() };

        let mut used = HashSet::new();
        for inst in instances {
            if let Some(done) = &inst.installed {
                scan.chain(&done.version_id, &mut used);
            }
        }
        let all: Vec<String> = std::fs::read_dir(self.paths.versions_dir())
            .map(|it| it.flatten().filter(|e| e.path().is_dir()).map(|e| e.file_name().to_string_lossy().into_owned()).collect())
            .unwrap_or_default();

        let expired = |seen: u64| now.saturating_sub(seen) >= grace.as_secs();
        let mut plan = Plan::default();
        let mut kept = Vec::new();
        for id in &all {
            let seen = if used.contains(id) { now } else { *state.versions.get(id).unwrap_or(&now) };
            state.versions.insert(id.clone(), seen);
            if !used.contains(id) {
                plan.unused_bytes += size_of(&self.paths.version_dir(id));
            }
            // Нужное сборкам не удаляем никогда, сколько бы ни ждали.
            if !used.contains(id) && expired(seen) {
                plan.versions.push(id.clone())
            } else {
                kept.push(id.clone())
            }
        }
        state.versions.retain(|id, _| all.contains(id));
        // Оставляем версию — оставляем и всё, на чём она стоит.
        let mut needed = HashSet::new();
        for id in &kept {
            let mut chain = HashSet::new();
            scan.chain(id, &mut chain);
            needed.extend(chain);
        }
        plan.versions.retain(|id| !needed.contains(id));
        kept.extend(all.iter().filter(|id| needed.contains(*id)).cloned());

        // Java: та, что выберут сборки (и версии, которые ещё не удаляем).
        let used_java: HashSet<u32> = used.iter().filter_map(|id| scan.java_for(id)).collect();
        let kept_java: HashSet<u32> = kept.iter().filter_map(|id| scan.java_for(id)).collect();
        for j in self.java.installed() {
            let seen = if used_java.contains(&j.major) { now } else { *state.java.get(&j.major).unwrap_or(&now) };
            state.java.insert(j.major, seen);
            if !used_java.contains(&j.major) {
                plan.unused_bytes += size_of(&self.paths.java_dir().join(j.major.to_string()));
            }
            if !used_java.contains(&j.major) && !kept_java.contains(&j.major) && expired(seen) {
                plan.java.push(j.major);
            }
        }

        // Библиотеки: только явно перечисленные удаляемыми версиями и больше никем.
        // Файлы, которые сгенерировал установщик Forge, ни у кого не перечислены — их не трогаем.
        let keep_libs: HashSet<PathBuf> = kept.iter().flat_map(|id| scan.libraries(id)).collect();
        let used_libs: HashSet<PathBuf> = used.iter().flat_map(|id| scan.libraries(id)).collect();
        let mut gone_libs: HashSet<PathBuf> = HashSet::new();
        for id in all.iter().filter(|id| !used.contains(*id)) {
            for lib in scan.libraries(id) {
                if used_libs.contains(&lib) || !lib.is_file() || !gone_libs.insert(lib.clone()) {
                    continue;
                }
                let size = size_of(&lib);
                plan.unused_bytes += size;
                if plan.versions.contains(id) && !keep_libs.contains(&lib) {
                    plan.files.push(lib);
                }
            }
        }

        // Ассеты: объекты, на которые не ссылается ни один индекс оставшихся версий.
        let assets = self.paths.assets_dir();
        let index_ids = |ids: &mut dyn Iterator<Item = &String>, scan: &mut Scan| -> HashSet<String> {
            ids.filter_map(|id| scan.asset_index(id)).collect()
        };
        let keep_idx = index_ids(&mut kept.iter(), &mut scan);
        let used_idx = index_ids(&mut used.iter(), &mut scan);
        let hashes = |ids: &HashSet<String>| -> Option<HashSet<String>> {
            let mut out = HashSet::new();
            for id in ids {
                // Индекса нет на диске — не знаем, что ему нужно: ассеты не трогаем вовсе.
                let index: AssetIndex = read_json(&assets.join("indexes").join(format!("{id}.json")))?;
                out.extend(index.objects.into_values().map(|o| o.hash));
            }
            Some(out)
        };
        if let (Some(keep_hashes), Some(used_hashes)) = (hashes(&keep_idx), hashes(&used_idx)) {
            let objects = assets.join("objects");
            for dir in std::fs::read_dir(&objects).into_iter().flatten().flatten() {
                for file in std::fs::read_dir(dir.path()).into_iter().flatten().flatten() {
                    let hash = file.file_name().to_string_lossy().into_owned();
                    if !used_hashes.contains(&hash) {
                        plan.unused_bytes += file.metadata().map(|m| m.len()).unwrap_or(0);
                        if !keep_hashes.contains(&hash) {
                            plan.files.push(file.path());
                        }
                    }
                }
            }
            for file in std::fs::read_dir(assets.join("indexes")).into_iter().flatten().flatten() {
                let name = file.file_name().to_string_lossy().trim_end_matches(".json").to_string();
                if !keep_idx.contains(&name) {
                    plan.files.push(file.path());
                }
            }
        }

        if let Ok(json) = serde_json::to_vec_pretty(&state) {
            let _ = crate::fsx::write_atomic_sync(&state_path, &json);
        }
        plan
    }

    async fn instances_or_empty(&self) -> Vec<Instance> {
        self.instances().await.unwrap_or_default()
    }

    /// Все сборки до единой. Не прочитали хоть одну — не знаем, что ей нужно,
    /// и удалять ничего нельзя.
    async fn all_instances(&self) -> Result<Vec<Instance>> {
        let list = self.instances().await?;
        let dir = self.paths.instances_dir();
        let known: HashSet<&str> = list.iter().map(|i| i.id.as_str()).collect();
        for entry in std::fs::read_dir(&dir).into_iter().flatten() {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if entry.path().join("hearth.json").exists() && !known.contains(name.as_str()) {
                return Err(Error::other(format!("Не удалось прочитать сборку «{name}», очистка отменена")));
            }
        }
        Ok(list)
    }

    /// Сколько места занимает лаунчер и сколько не нужно сборкам.
    pub async fn disk_usage(&self) -> Result<DiskUsage> {
        let instances = self.instances_or_empty().await;
        // Обход диска синхронный: не блокируем остальные задачи tokio.
        Ok(tokio::task::block_in_place(|| {
            let plan = self.plan_cleanup(&instances, now(), GRACE);
            DiskUsage {
                total: size_of(self.paths.root()),
                instances: size_of(&self.paths.instances_dir()),
                unused: plan.unused_bytes,
            }
        }))
    }

    /// Удаляет то, что не нужно ни одной сборке дольше `grace`. С `dry_run`
    /// только считает, что удалилось бы. Вызывать, когда игра не запущена
    /// и ничего не ставится.
    pub async fn cleanup(&self, grace: Duration, dry_run: bool) -> Result<CleanupReport> {
        let instances = self.all_instances().await?;
        Ok(tokio::task::block_in_place(|| {
            let me = self;
            let plan = me.plan_cleanup(&instances, now(), grace);
            let mut report = CleanupReport::default();
            let mut drop = |path: PathBuf, label: String| {
                let size = size_of(&path);
                if dry_run {
                    report.freed += size;
                    report.removed.push(label);
                    return;
                }
                let ok = if path.is_dir() { std::fs::remove_dir_all(&path) } else { std::fs::remove_file(&path) };
                match ok {
                    Ok(()) => {
                        report.freed += size;
                        report.removed.push(label);
                    }
                    Err(e) => tracing::warn!("Не удалось удалить {}: {e}", path.display()),
                }
            };
            for id in plan.versions {
                drop(me.paths.version_dir(&id), format!("версия {id}"));
            }
            for major in plan.java {
                drop(me.paths.java_dir().join(major.to_string()), format!("Java {major}"));
            }
            let files = plan.files.len();
            for f in plan.files {
                let size = size_of(&f);
                if dry_run || std::fs::remove_file(&f).is_ok() {
                    report.freed += size;
                }
            }
            if files > 0 {
                report.removed.push(format!("{files} файлов библиотек и ассетов"));
            }
            if report.freed > 0 {
                tracing::info!("Очистка: освобождено {} МБ ({:?})", report.freed / 1_048_576, report.removed);
            }
            report
        }))
    }
}

//! Почему игра вылетела: ищем в логе и в отчёте о вылете мод-виновника,
//! чтобы предложить «Выключить этот мод и запустить снова».
//!
//! Загрузчики называют виновника по-разному:
//! - Fabric при несовместимости пишет решение: `Remove mod 'Name' (id)`;
//! - Mixin: `... from mod id ...`;
//! - отчёт о вылете: `Suspected Mods: Name (id)`;
//! - Forge и NeoForge в отчёте: `Mod File: /.../mods/file.jar`.
//!
//! id мода сопоставляем с jar в папке модов по `fabric.mod.json` или
//! `META-INF/(neoforge.)mods.toml`.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde::Serialize;

use crate::mods::ContentKind;
use crate::Launcher;

/// Мод, который, скорее всего, уронил игру.
#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Culprit {
    /// Имя файла в папке модов.
    pub file: String,
    /// Название для кнопки.
    pub title: String,
    pub mod_id: Option<String>,
    /// id проекта на Modrinth (по нему узнаём Sodium и Iris).
    pub project_id: Option<String>,
    /// Недавно обновился, и прежняя версия сохранена: её номер. Вернуть можно
    /// только этот мод (`undo_mod_update`).
    pub previous: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
enum Suspect {
    ModId(String),
    File(String),
}

/// Сам загрузчик, игра и библиотеки: их выключать бессмысленно.
fn ignored(id: &str) -> bool {
    matches!(
        id,
        "minecraft" | "java" | "fabricloader" | "fabric-loader" | "fabric-api" | "neoforge" | "forge" | "fml" | "mixinextras"
    ) || id.starts_with("fabric-")
}

/// Чей код упал: верхний кадр мода в стеке. NeoForge и Forge пишут в кадре id
/// (`TRANSFORMER/мод@1.0/…`), остальные — имя файла (`~[mod.jar:?]`). Смотрим с
/// последней причины (`Caused by`): она и есть настоящая.
fn stack_suspects(text: &str) -> Vec<Suspect> {
    let id = regex_lite::Regex::new(r"^\s*at (?:[A-Z ]+/)?([a-z][a-z0-9_\-]*)@[^/\s]+/").expect("valid regex");
    let jar = regex_lite::Regex::new(r"~?\[([^\[\]]+\.jar)[:%\]]").expect("valid regex");
    let head = text.split("A detailed walkthrough of the error").next().unwrap_or(text);
    let mut out = Vec::new();
    for block in head.split("Caused by:").collect::<Vec<_>>().into_iter().rev() {
        for line in block.lines().filter(|l| l.trim_start().starts_with("at ")) {
            let line = without_mixins(line);
            let by_id = id.captures(line).map(|c| c[1].to_string()).filter(|i| !ignored(i)).map(Suspect::ModId);
            let by_file = jar.captures(line).map(|c| Suspect::File(c[1].to_string()));
            out.extend(by_id.into_iter().chain(by_file).filter(|s| !out.contains(s)).collect::<Vec<_>>());
        }
    }
    out
}

/// Строка стека без хвоста `{…mixin … from mod x}`: там перечислены все, кто
/// вмешивался в этот класс, а не тот, кто упал.
fn without_mixins(line: &str) -> &str {
    match line.trim_start().starts_with("at ") {
        true => line.split(" {").next().unwrap_or(line),
        false => line,
    }
}

/// Подозреваемые по порядку уверенности.
fn suspects(text: &str) -> Vec<Suspect> {
    let stack = stack_suspects(text);
    let text: String = text.lines().map(without_mixins).collect::<Vec<_>>().join("\n");
    let mut out = named_suspects(&text);
    // Прямое обвинение загрузчика точнее стека, но «from mod» в логе — лишь упоминание.
    let at = out.iter().filter(|(_, sure)| *sure).count();
    let mut list: Vec<Suspect> = out.drain(..at).map(|(s, _)| s).collect();
    for s in stack.into_iter().chain(out.into_iter().map(|(s, _)| s)) {
        if !list.contains(&s) {
            list.push(s);
        }
    }
    list
}

/// Кого называет сам загрузчик; `true` — прямо, как причину.
fn named_suspects(text: &str) -> Vec<(Suspect, bool)> {
    const ID: &str = r"([A-Za-z0-9_\-]+)";
    // (шаблон, это имя файла, прямое обвинение)
    let patterns: [(String, bool, bool); 6] = [
        (format!(r"Remove mod '[^\n]*?' \({ID}\)"), false, true),
        (r"Mod File: [^\n]*?([^/\\\n]+\.jar)".to_string(), true, true),
        (format!(r"Suspected Mods?:\s*[^\n(]*?\({ID}\)"), false, true),
        (format!(r"from mod {ID}"), false, false),
        (format!(r"Mod ID: '{ID}'"), false, false),
        (format!(r"Mod '[^\n]*?' \({ID}\)[^\n]* requires"), false, false),
    ];
    let mut out: Vec<(Suspect, bool)> = Vec::new();
    for (pattern, is_file, sure) in patterns {
        let re = regex_lite::Regex::new(&pattern).expect("valid regex");
        for cap in re.captures_iter(text) {
            let value = cap[1].to_string();
            let s = if is_file {
                Suspect::File(value)
            } else if ignored(&value) {
                continue;
            } else {
                Suspect::ModId(value)
            };
            if !out.iter().any(|(o, _)| *o == s) {
                out.push((s, sure));
            }
        }
    }
    out
}

/// id из `[[mods]]`. В `[[dependencies]]` названы чужие моды: их вина — не этого файла.
fn own_ids(text: &str) -> Vec<String> {
    let Ok(doc) = text.trim_start_matches('\u{feff}').parse::<toml::Table>() else { return Vec::new() };
    let mods = doc.get("mods").and_then(toml::Value::as_array);
    mods.into_iter().flatten().filter_map(|m| m.get("modId")?.as_str().map(str::to_string)).collect()
}

/// id модов внутри jar.
fn mod_ids(jar: &Path) -> Vec<String> {
    let Ok(file) = std::fs::File::open(jar) else { return Vec::new() };
    let Ok(mut zip) = zip::ZipArchive::new(file) else { return Vec::new() };
    let mut ids = Vec::new();
    let mut read = |name: &str| -> Option<String> {
        let mut entry = zip.by_name(name).ok()?;
        let mut text = String::new();
        entry.read_to_string(&mut text).ok()?;
        Some(text)
    };
    let fabric_id = read("fabric.mod.json")
        .and_then(|json| serde_json::from_str::<serde_json::Value>(&json).ok())
        .and_then(|v| v.get("id")?.as_str().map(str::to_string));
    ids.extend(fabric_id);
    for name in ["META-INF/neoforge.mods.toml", "META-INF/mods.toml"] {
        if let Some(toml) = read(name) {
            ids.extend(own_ids(&toml));
        }
    }
    ids
}

/// Отчёт о вылете, написанный после `since` (то есть этим запуском), если есть.
fn latest_crash_report(dir: &Path, since: SystemTime) -> Option<String> {
    std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .filter(|(t, p)| *t >= since && p.extension().is_some_and(|x| x == "txt"))
        .max()
        .and_then(|(_, p)| std::fs::read_to_string(p).ok())
}

impl Launcher {
    pub fn crash_reports_dir(&self, instance_id: &str) -> PathBuf {
        self.instance_dir(instance_id).join("crash-reports")
    }

    /// Мод, который, судя по логу и отчёту о вылете, уронил игру. `None`,
    /// если виновник не назван или его файла нет среди включённых модов.
    pub async fn find_culprit(&self, instance_id: &str, log: &[String]) -> Option<Culprit> {
        let mods_dir = self.content_dir(instance_id, ContentKind::Mod);
        let enabled: Vec<String> = self
            .content_files(instance_id, ContentKind::Mod)
            .await
            .into_iter()
            .filter(|(_, on)| *on)
            .map(|(f, _)| f)
            .collect();
        if enabled.is_empty() {
            return None;
        }
        let started = self.instance(instance_id).await.ok().and_then(|i| i.last_played);
        let since = SystemTime::UNIX_EPOCH + Duration::from_secs(started.unwrap_or_else(|| crate::instances::now() - 600));
        let reports = self.crash_reports_dir(instance_id);
        let dir = mods_dir.clone();
        let files = enabled.clone();
        let (report, ids) = tokio::task::spawn_blocking(move || {
            let ids: Vec<(String, Vec<String>)> = files.iter().map(|f| (f.clone(), mod_ids(&dir.join(f)))).collect();
            (latest_crash_report(&reports, since), ids)
        })
        .await
        .ok()?;
        // Отчёт называет виновника точнее лога: там бывают и безобидные упоминания модов.
        let mut all = report.as_deref().map(suspects).unwrap_or_default();
        all.extend(suspects(&log.join("\n")));

        let found = all.into_iter().find_map(|s| match s {
            Suspect::File(f) => enabled.contains(&f).then_some((f, None)),
            Suspect::ModId(id) => ids
                .iter()
                .find(|(_, list)| list.contains(&id))
                .map(|(f, _)| (f.clone(), Some(id))),
        })?;
        let (file, mod_id) = found;
        let meta = self.read_index(instance_id, ContentKind::Mod).await.remove(&file);
        let previous = match self.instance(instance_id).await {
            Ok(inst) => self.previous_version(&inst, &file).await,
            Err(_) => None,
        };
        Some(Culprit {
            previous,
            title: meta
                .as_ref()
                .map(|m| m.title.clone())
                .filter(|t| !t.is_empty())
                .unwrap_or_else(|| file.trim_end_matches(".jar").to_string()),
            project_id: meta.and_then(|m| m.project_id),
            file,
            mod_id,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{Suspect, own_ids, suspects};

    #[test]
    fn dependencies_are_not_own_ids() {
        let toml = "modLoader=\"javafml\"\n[[mods]]\nmodId=\"addon\"\n[[dependencies.addon]]\nmodId=\"create\"\nmandatory=true";
        assert_eq!(own_ids(toml), ["addon"]);
    }

    #[test]
    fn fabric_incompatible_mods() {
        let log = "Incompatible mods found!\n\
            A potential solution has been determined, this may resolve your problem:\n\
            \t - Remove mod 'Better Clouds' (betterclouds).\n\
            More details:\n\
            \t - Mod 'Better Clouds' (betterclouds) 1.3 requires version 0.6 or later of mod 'Sodium' (sodium)";
        assert_eq!(suspects(log)[0], Suspect::ModId("betterclouds".into()));
    }

    #[test]
    fn apostrophe_in_mod_name() {
        let log = "- Replace mod 'Sodium' (sodium) 0.9.1 with version 0.9.2.\n\
            \t - Mod 'Reese's Sodium Options' (reeses-sodium-options) 2.2.4 requires version 0.9.2 of mod 'Sodium' (sodium)";
        assert_eq!(suspects(log), [Suspect::ModId("reeses-sodium-options".into())]);
    }

    #[test]
    fn mixin_and_suspected_mods() {
        let log = "Mixin apply for mod coolmod failed coolmod.mixins.json:MixinFoo from mod coolmod -> net.minecraft.Foo";
        assert_eq!(suspects(log), [Suspect::ModId("coolmod".into())]);

        let report = "-- Head --\nSuspected Mods:\n\tSodium (sodium), Version: 0.6.0\n\tat ...";
        assert_eq!(suspects(report), [Suspect::ModId("sodium".into())]);

        assert!(suspects("Suspected Mods: NONE\n").is_empty());
    }

    #[test]
    fn neoforge_mod_file() {
        let report = "Mod File: /C:/Users/me/AppData/Roaming/.hearth/instances/pack/mods/broken-1.2.jar\nFailure message: boom";
        assert_eq!(suspects(report), [Suspect::File("broken-1.2.jar".into())]);
    }

    /// Настоящий вылет: упал Interactive Foliage, а LivingWind лишь правил его класс.
    #[test]
    fn stack_names_the_mod_that_crashed() {
        let report = "Description: Unexpected error\n\n\
            java.lang.IllegalAccessError: class a.GpuFoliageRenderer tried to access private field b.LevelRenderer.chunkLayerSampler\n\
            \tat TRANSFORMER/mc2_interactivefoliage@2.3.1/net.karto.GpuFoliageRenderer.draw(GpuFoliageRenderer.java:237) ~[mc2_interactivefoliage-2.3.1-neoforge+26.1.2.jar:?] {neoforge:mixin[APP:livingwind.mixins.json:InteractiveFoliageWindMixin from mod livingwind]}\n\
            \tat TRANSFORMER/minecraft@26.1.2/net.minecraft.client.renderer.LevelRenderer.renderLevel(LevelRenderer.java:552) ~[minecraft-client.jar:?] {neoforge:mixin[APP:x.json:Y from mod asyncparticles]}\n\n\
            A detailed walkthrough of the error, its code path and all known details is as follows:\n";
        assert_eq!(suspects(report)[0], Suspect::ModId("mc2_interactivefoliage".into()));
        assert!(!suspects(report).contains(&Suspect::ModId("livingwind".into())));
        // Причина важнее обёртки.
        let nested = "java.lang.RuntimeException: x\n\tat TRANSFORMER/outer@1/a.B.c(B.java:1) ~[outer.jar:?]\n\
            Caused by: java.lang.NullPointerException: y\n\tat TRANSFORMER/minecraft@1/a.B.c(B.java:1) ~[mc.jar:?]\n\tat TRANSFORMER/inner@1/a.B.c(B.java:1) ~[inner.jar:?]\n";
        let ids: Vec<Suspect> = suspects(nested).into_iter().filter(|s| matches!(s, Suspect::ModId(_))).collect();
        assert_eq!(ids, [Suspect::ModId("inner".into()), Suspect::ModId("outer".into())]);
    }

    #[test]
    fn ignores_loader_and_game() {
        let log = "Mod 'Minecraft' (minecraft) 1.21 requires java\nfrom mod fabric-api-base";
        assert!(suspects(log).is_empty());
    }
}

//! Совместимость модов Fabric по самим файлам: что мод требует (`depends`) и с
//! чем не работает (`breaks`) в его `fabric.mod.json`.
//!
//! Данным Modrinth тут верить нельзя: там Reese's Sodium Options «нужен Sodium»,
//! а в файле — ровно `=0.9.4`, и с другим Sodium Fabric игру не запустит.
//!
//! Для Forge и NeoForge то же самое берём из `META-INF/(neoforge.)mods.toml`; там
//! версии пишут диапазонами Maven: `[1.0,2.0)`.
//!
//! Проверка нарочно мягкая: всё, что не удалось разобрать, считаем подходящим.
//! Ложная тревога хуже пропуска — из-за неё лаунчер менял бы рабочие моды.

use std::cmp::Ordering;
use std::io::{Cursor, Read, Seek};
use std::path::Path;

use serde_json::Value;

use crate::Loader;

/// Игра, Java и сам загрузчик: это не файлы в папке модов.
const BUILTIN: [&str; 5] = ["minecraft", "java", "fabricloader", "fabric-loader", "mixinextras"];

/// То же вместе с Forge и NeoForge: в папке модов их нет.
const PLATFORM: [&str; 10] = [
    "minecraft", "java", "fabricloader", "fabric-loader", "mixinextras", "forge", "neoforge", "fml", "javafml", "lowcodefml",
];

/// Мод из папки модов.
#[derive(Clone, Debug, Default)]
pub(crate) struct ModInfo {
    /// Имя файла.
    pub file: String,
    pub id: String,
    pub name: String,
    pub version: String,
    /// Другие id, под которыми этот мод известен (`provides`).
    aliases: Vec<String>,
    /// Моды внутри файла: (id, версия).
    nested: Vec<(String, String)>,
    /// id → варианты (подходит любой).
    depends: Vec<(String, Vec<String>)>,
    breaks: Vec<(String, Vec<String>)>,
    /// Условия записаны диапазонами Maven (Forge и NeoForge).
    maven: bool,
}

impl ModInfo {
    /// Не файл, а то, на чём всё работает: игра, загрузчик, Java.
    pub fn builtin(id: &str, version: &str) -> Self {
        Self { id: id.into(), name: id.into(), version: version.into(), ..Default::default() }
    }

    /// Сам этот мод или вложенный в него.
    pub fn provides(&self, id: &str) -> bool {
        self.is(id) || self.nested.iter().any(|(n, _)| n == id)
    }

    fn fits(&self, any: &[String], version: &str) -> bool {
        any.is_empty()
            || any.iter().any(|p| if self.maven { in_range(p, version).unwrap_or(true) } else { matches(p, version) })
    }

    fn broken_by(&self, any: &[String], version: &str) -> bool {
        any.iter().any(|p| if self.maven { in_range(p, version).unwrap_or(false) } else { breaks(p, version) })
    }

    fn is(&self, id: &str) -> bool {
        self.id == id || self.aliases.iter().any(|a| a == id)
    }
}

/// Два мода, которые не запустятся вместе. `from` и `to` — номера в списке.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Conflict {
    /// Чьё это требование.
    pub from: usize,
    /// Мод, чья версия не подходит.
    pub to: usize,
}

/// Читает мод под этот загрузчик: в одном файле могут лежать описания сразу для
/// нескольких. `None`, если это мод для другого загрузчика или только для сервера.
pub(crate) fn read_mod(path: &Path, file: &str, loader: Loader) -> Option<ModInfo> {
    let mut zip = zip::ZipArchive::new(std::io::BufReader::new(std::fs::File::open(path).ok()?)).ok()?;
    let mut info = match loader {
        Loader::Vanilla => return None,
        Loader::Fabric => {
            let json = manifest(&mut zip)?;
            if json.get("environment").and_then(Value::as_str) == Some("server") {
                return None;
            }
            let mut info = parse(&json)?;
            collect_nested(&mut zip, &json, 0, &mut info.nested);
            info
        }
        Loader::Forge | Loader::NeoForge => {
            let mut nested = Vec::new();
            collect_jarjar(&mut zip, loader, 0, &mut nested);
            let mut info = match parse_toml(&mut zip, loader) {
                Some(info) => info,
                // Обёртка: сам мод (часто библиотека) лежит внутри.
                None if !nested.is_empty() => {
                    ModInfo { id: file.into(), name: file.into(), maven: true, ..Default::default() }
                }
                None => return None,
            };
            info.nested.extend(nested);
            info
        }
    };
    info.file = file.to_string();
    Some(info)
}

fn read_text<R: Read + Seek>(zip: &mut zip::ZipArchive<R>, name: &str) -> Option<String> {
    let mut bytes = Vec::new();
    zip.by_name(name).ok()?.take(4 << 20).read_to_end(&mut bytes).ok()?;
    Some(String::from_utf8_lossy(&bytes).trim_start_matches('\u{feff}').to_string())
}

/// `mods.toml`. В одном файле бывает несколько модов: первый — главный,
/// остальные считаем вложенными.
fn parse_toml<R: Read + Seek>(zip: &mut zip::ZipArchive<R>, loader: Loader) -> Option<ModInfo> {
    // NeoForge для 1.20.1 ещё читал файл Forge.
    let text = match loader {
        Loader::NeoForge => read_text(zip, "META-INF/neoforge.mods.toml").or_else(|| read_text(zip, "META-INF/mods.toml")),
        _ => read_text(zip, "META-INF/mods.toml"),
    }?;
    let doc: toml::Table = text.parse().ok()?;
    let jar_version = read_text(zip, "META-INF/MANIFEST.MF")
        .and_then(|m| m.lines().find_map(|l| l.strip_prefix("Implementation-Version:").map(|v| v.trim().to_string())));
    let str_of = |t: &toml::Table, key: &str| t.get(key).and_then(toml::Value::as_str).map(str::to_string);
    let mut mods = doc.get("mods")?.as_array()?.iter().filter_map(toml::Value::as_table).filter_map(|m| {
        let version = match str_of(m, "version") {
            Some(v) if v.contains("${") => jar_version.clone(),
            v => v,
        };
        Some((str_of(m, "modId")?, str_of(m, "displayName"), version.unwrap_or_default()))
    });
    let (id, name, version) = mods.next()?;
    let mut info = ModInfo { name: name.unwrap_or_else(|| id.clone()), id, version, maven: true, ..Default::default() };
    info.nested = mods.map(|(id, _, version)| (id, version)).collect();

    // `[[dependencies.мод]]`: кому нужна зависимость внутри файла, неважно.
    let deps = doc.get("dependencies").and_then(toml::Value::as_table);
    for dep in deps.into_iter().flat_map(|t| t.values()).filter_map(toml::Value::as_array).flatten() {
        let Some(dep) = dep.as_table() else { continue };
        let Some(id) = str_of(dep, "modId") else { continue };
        if str_of(dep, "side").is_some_and(|s| s.eq_ignore_ascii_case("server")) {
            continue;
        }
        let range = vec![str_of(dep, "versionRange").unwrap_or_default()];
        // Forge: `mandatory`; NeoForge: `type`, без него — обязательная.
        let kind = str_of(dep, "type").map(|t| t.to_lowercase());
        let mandatory = dep.get("mandatory").and_then(toml::Value::as_bool);
        match (kind.as_deref(), mandatory) {
            (Some("incompatible"), _) => info.breaks.push((id, range)),
            (Some("required"), _) | (None, Some(true)) => info.depends.push((id, range)),
            (None, None) if loader == Loader::NeoForge => info.depends.push((id, range)),
            _ => {}
        }
    }
    Some(info)
}

/// Моды внутри файла Forge и NeoForge (`META-INF/jarjar`).
fn collect_jarjar<R: Read + Seek>(zip: &mut zip::ZipArchive<R>, loader: Loader, depth: u8, out: &mut Vec<(String, String)>) {
    if depth > 3 {
        return;
    }
    let names: Vec<String> = read_text(zip, "META-INF/jarjar/metadata.json")
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| Some(v.get("jars")?.as_array()?.iter().filter_map(|j| j.get("path")?.as_str().map(str::to_string)).collect()))
        .unwrap_or_default();
    for name in names {
        let mut bytes = Vec::new();
        if zip.by_name(&name).ok().and_then(|f| f.take(64 << 20).read_to_end(&mut bytes).ok()).is_none() {
            continue;
        }
        let Ok(mut inner) = zip::ZipArchive::new(Cursor::new(bytes)) else { continue };
        if let Some(m) = parse_toml(&mut inner, loader) {
            out.push((m.id, m.version));
            out.extend(m.nested);
        }
        collect_jarjar(&mut inner, loader, depth + 1, out);
    }
}

/// `fabric.mod.json`. В некоторых модах в строках встречаются голые переводы
/// строк (Fabric их прощает, а JSON — нет): заменяем управляющие символы пробелом.
fn manifest<R: Read + Seek>(zip: &mut zip::ZipArchive<R>) -> Option<Value> {
    let mut bytes = Vec::new();
    zip.by_name("fabric.mod.json").ok()?.read_to_end(&mut bytes).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    let clean: String = text.trim_start_matches('\u{feff}').chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    serde_json::from_str(&clean).ok()
}

fn parse(json: &Value) -> Option<ModInfo> {
    let text = |key: &str| json.get(key).and_then(Value::as_str).map(str::to_string);
    let id = text("id")?;
    let rules = |key: &str| -> Vec<(String, Vec<String>)> {
        let Some(map) = json.get(key).and_then(Value::as_object) else { return Vec::new() };
        map.iter()
            .filter_map(|(id, v)| {
                let any = match v {
                    Value::String(s) => vec![s.clone()],
                    Value::Array(list) => list.iter().filter_map(Value::as_str).map(str::to_string).collect(),
                    _ => return None,
                };
                Some((id.clone(), any))
            })
            .collect()
    };
    Some(ModInfo {
        file: String::new(),
        name: text("name").unwrap_or_else(|| id.clone()),
        version: text("version").unwrap_or_default(),
        aliases: json
            .get("provides")
            .and_then(Value::as_array)
            .map(|l| l.iter().filter_map(Value::as_str).map(str::to_string).collect())
            .unwrap_or_default(),
        nested: Vec::new(),
        depends: rules("depends"),
        breaks: rules("breaks"),
        maven: false,
        id,
    })
}

fn collect_nested<R: Read + Seek>(zip: &mut zip::ZipArchive<R>, json: &Value, depth: u8, out: &mut Vec<(String, String)>) {
    // Глубже трёх уровней моды не вкладывают, а битый файл мог бы зациклить.
    if depth > 3 {
        return;
    }
    let files: Vec<String> = json
        .get("jars")
        .and_then(Value::as_array)
        .map(|l| l.iter().filter_map(|j| j.get("file")?.as_str().map(str::to_string)).collect())
        .unwrap_or_default();
    for name in files {
        let mut bytes = Vec::new();
        let read = zip.by_name(&name).ok().and_then(|f| f.take(64 << 20).read_to_end(&mut bytes).ok());
        if read.is_none() {
            continue;
        }
        let Ok(mut inner) = zip::ZipArchive::new(Cursor::new(bytes)) else { continue };
        let Some(json) = manifest(&mut inner) else { continue };
        if let Some(m) = parse(&json) {
            out.extend(m.aliases.iter().map(|a| (a.clone(), m.version.clone())));
            out.push((m.id, m.version));
        }
        collect_nested(&mut inner, &json, depth + 1, out);
    }
}

/// Пары модов с неподходящими друг другу версиями. Отсутствующие моды сюда не
/// входят: их мог убрать сам игрок, и возвращать их лаунчер не должен.
pub(crate) fn conflicts(mods: &[ModInfo]) -> Vec<Conflict> {
    let mut out = Vec::new();
    for (from, m) in mods.iter().enumerate() {
        for (id, any) in &m.depends {
            if BUILTIN.contains(&id.as_str()) {
                continue;
            }
            let fits = |v: &str| m.fits(any, v);
            let ok = mods
                .iter()
                .any(|o| (o.is(id) && fits(&o.version)) || o.nested.iter().any(|(n, v)| n == id && fits(v)));
            if !ok {
                if let Some(to) = mods.iter().position(|o| o.is(id)) {
                    out.push(Conflict { from, to });
                }
            }
        }
        for (id, any) in &m.breaks {
            for (to, o) in mods.iter().enumerate() {
                if to != from && o.is(id) && m.broken_by(any, &o.version) {
                    out.push(Conflict { from, to });
                }
            }
        }
    }
    out
}

/// Конфликты в виде пар id: так их можно сравнить до и после замены файлов.
pub(crate) fn conflict_ids(mods: &[ModInfo]) -> Vec<(String, String)> {
    conflicts(mods).into_iter().map(|c| (mods[c.from].id.clone(), mods[c.to].id.clone())).collect()
}

/// Всё, из-за чего загрузчик откажется запускать игру, одной строкой на
/// причину: чужая версия, запрет и — в отличие от [`conflicts`] — нехватка мода.
/// `env` — игра, загрузчик и Java ([`ModInfo::builtin`]). Первое в паре — id
/// мода, которому что-то не подошло, второе — id того, что ему нужно.
pub(crate) fn problems(mods: &[ModInfo], env: &[ModInfo]) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for m in mods {
        for (id, any) in &m.depends {
            let mut known = false;
            let mut ok = false;
            for o in mods.iter().chain(env) {
                for version in o.is(id).then_some(&o.version).into_iter().chain(o.nested.iter().filter(|(n, _)| n == id).map(|(_, v)| v)) {
                    known = true;
                    ok |= m.fits(any, version);
                }
            }
            // Чего в папке модов быть и не должно, а версии мы не знаем, — не проблема.
            if !ok && (known || !PLATFORM.contains(&id.as_str())) {
                out.push((m.id.clone(), id.clone()));
            }
        }
        for (id, any) in &m.breaks {
            if mods.iter().chain(env).any(|o| o.is(id) && o.id != m.id && m.broken_by(any, &o.version)) {
                out.push((m.id.clone(), id.clone()));
            }
        }
    }
    out
}

/// Станет ли лучше после замены: конфликтов меньше и ни одного нового.
pub(crate) fn improves(before: &[(String, String)], after: &[(String, String)]) -> bool {
    after.len() < before.len() && after.iter().all(|c| before.contains(c))
}

// ───────────── версии: правила Fabric Loader ─────────────

#[derive(Clone, Debug)]
struct SemVer {
    parts: Vec<u64>,
    /// `None` — релиз; `Some("")` — «раньше любой беты» (запись `1.0-`).
    pre: Option<String>,
}

impl SemVer {
    fn parse(text: &str) -> Option<Self> {
        let text = text.split('+').next()?;
        let (core, pre) = match text.split_once('-') {
            Some((core, pre)) => (core, Some(pre.to_string())),
            None => (text, None),
        };
        let parts = core.split('.').map(|p| p.parse().ok()).collect::<Option<Vec<u64>>>()?;
        Some(Self { parts, pre })
    }

    fn part(&self, i: usize) -> u64 {
        self.parts.get(i).copied().unwrap_or(0)
    }

    fn cmp(&self, other: &Self) -> Ordering {
        for i in 0..self.parts.len().max(other.parts.len()) {
            match self.part(i).cmp(&other.part(i)) {
                Ordering::Equal => {}
                o => return o,
            }
        }
        match (&self.pre, &other.pre) {
            (None, None) => Ordering::Equal,
            (None, Some(_)) => Ordering::Greater,
            (Some(_), None) => Ordering::Less,
            (Some(a), Some(b)) => cmp_pre(a, b),
        }
    }
}

fn cmp_pre(a: &str, b: &str) -> Ordering {
    let split = |s: &str| -> Vec<String> { s.split('.').filter(|p| !p.is_empty()).map(str::to_string).collect() };
    let (a, b) = (split(a), split(b));
    for (x, y) in a.iter().zip(&b) {
        let o = match (x.parse::<u64>(), y.parse::<u64>()) {
            (Ok(x), Ok(y)) => x.cmp(&y),
            (Ok(_), Err(_)) => Ordering::Less,
            (Err(_), Ok(_)) => Ordering::Greater,
            (Err(_), Err(_)) => x.cmp(y),
        };
        if o != Ordering::Equal {
            return o;
        }
    }
    a.len().cmp(&b.len())
}

/// Подходит ли версия под условие зависимости (непонятное условие — подходит).
fn matches(predicate: &str, version: &str) -> bool {
    test(predicate, version).unwrap_or(true)
}

/// Попадает ли версия под `breaks` (непонятное условие — не попадает).
fn breaks(predicate: &str, version: &str) -> bool {
    test(predicate, version).unwrap_or(false)
}

/// Условие вида `>=1.2 <2.0`: все части через пробел должны выполняться.
fn test(predicate: &str, version: &str) -> Option<bool> {
    let mut all = true;
    for part in predicate.split_whitespace() {
        all &= test_one(part, version)?;
    }
    Some(all)
}

fn test_one(part: &str, version: &str) -> Option<bool> {
    if part == "*" {
        return Some(true);
    }
    let (op, want) = [">=", "<=", ">", "<", "=", "~", "^"]
        .iter()
        .find_map(|op| part.strip_prefix(op).map(|rest| (*op, rest)))
        .unwrap_or(("=", part));
    // `0.9.x` — любая 0.9, `1.x` — любая 1, вместе с бетами.
    let core = want.split(['-', '+']).next().unwrap_or(want);
    let wild = core.split('.').position(|p| matches!(p, "x" | "X" | "*"));
    let (op, want) = match wild {
        Some(0) => return Some(true),
        Some(n) => {
            let kept: Vec<&str> = core.split('.').take(n).collect();
            (if n == 1 { "^" } else { "~" }, format!("{}-", kept.join(".")))
        }
        None => (op, want.to_string()),
    };
    let (Some(want_v), Some(have)) = (SemVer::parse(&want), SemVer::parse(version)) else {
        // Не семантические версии Fabric умеет сравнивать только на равенство.
        return matches!(op, "=").then_some(want == version);
    };
    let o = have.cmp(&want_v);
    Some(match op {
        ">=" => o != Ordering::Less,
        "<=" => o != Ordering::Greater,
        ">" => o == Ordering::Greater,
        "<" => o == Ordering::Less,
        "~" => o != Ordering::Less && have.part(0) == want_v.part(0) && have.part(1) == want_v.part(1),
        "^" => o != Ordering::Less && have.part(0) == want_v.part(0),
        _ => o == Ordering::Equal,
    })
}

// ───────────── версии: правила Maven (Forge и NeoForge) ─────────────

/// Попадает ли версия в диапазон `[1.0,2.0)`. Просто `1.0` — пожелание, подходит
/// любая. `None` — диапазон или версию не разобрать.
fn in_range(range: &str, version: &str) -> Option<bool> {
    let range: String = range.chars().filter(|c| !c.is_whitespace()).collect();
    if !range.starts_with(['[', '(']) {
        return Some(true);
    }
    // Версию подставляют при сборке мода; не подставили — сравнивать нечего.
    if version.is_empty() || version.contains("${") || range.contains("${") {
        return None;
    }
    let have = maven_key(version);
    let mut rest = range.as_str();
    let mut any = false;
    while !rest.is_empty() {
        let from_open = match rest.chars().next()? {
            '[' => false,
            '(' => true,
            _ => return None,
        };
        let end = rest.find([']', ')'])?;
        let to_open = rest[end..].starts_with(')');
        let body = &rest[1..end];
        any |= match body.split_once(',') {
            None => maven_cmp(&have, &maven_key(body)) == Ordering::Equal,
            Some((low, high)) => {
                let low_ok = low.is_empty()
                    || match maven_cmp(&have, &maven_key(low)) {
                        Ordering::Greater => true,
                        Ordering::Equal => !from_open,
                        Ordering::Less => false,
                    };
                let high_ok = high.is_empty()
                    || match maven_cmp(&have, &maven_key(high)) {
                        Ordering::Less => true,
                        Ordering::Equal => !to_open,
                        Ordering::Greater => false,
                    };
                low_ok && high_ok
            }
        };
        rest = rest[end + 1..].trim_start_matches(',');
    }
    Some(any)
}

/// Часть версии Maven в порядке старшинства: `1-beta` < `1` < `1-foo` < `1-1` < `1.1`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum MavenPart {
    /// Предварительные: alpha, beta, milestone, rc, snapshot.
    Pre(u8),
    /// Конец версии (и слова `final`, `ga`, `release`).
    End,
    Text(String),
    /// Число после дефиса.
    Dashed(u64),
    Number(u64),
}

fn maven_key(version: &str) -> Vec<MavenPart> {
    let mut out: Vec<MavenPart> = Vec::new();
    // Нули перед дефисом и в конце ничего не значат: `1.0-beta` = `1-beta`.
    let trim = |out: &mut Vec<MavenPart>| {
        while matches!(out.last(), Some(MavenPart::Number(0))) {
            out.pop();
        }
    };
    let lower = version.to_lowercase();
    let mut chars = lower.chars().peekable();
    let mut dash = false;
    while let Some(&c) = chars.peek() {
        if c == '.' || c == '-' || c == '_' {
            dash = c == '-';
            if dash {
                trim(&mut out);
            }
            chars.next();
            continue;
        }
        let digits = c.is_ascii_digit();
        let mut word = String::new();
        while let Some(&c) = chars.peek() {
            if matches!(c, '.' | '-' | '_') || c.is_ascii_digit() != digits {
                break;
            }
            word.push(c);
            chars.next();
        }
        if digits {
            let n = word.parse().unwrap_or(u64::MAX);
            out.push(if dash { MavenPart::Dashed(n) } else { MavenPart::Number(n) });
            // Буквы сразу после числа Maven читает так, будто перед ними дефис.
            dash = chars.peek().is_some_and(|c| !matches!(c, '.' | '-' | '_'));
            if dash {
                trim(&mut out);
            }
        } else {
            let short = chars.peek().is_some_and(char::is_ascii_digit);
            out.push(match word.as_str() {
                "alpha" => MavenPart::Pre(0),
                "beta" => MavenPart::Pre(1),
                "milestone" => MavenPart::Pre(2),
                "a" if short => MavenPart::Pre(0),
                "b" if short => MavenPart::Pre(1),
                "m" if short => MavenPart::Pre(2),
                "rc" | "cr" => MavenPart::Pre(3),
                "snapshot" => MavenPart::Pre(4),
                "final" | "ga" | "release" => MavenPart::End,
                _ => MavenPart::Text(word),
            });
            dash = short;
        }
    }
    trim(&mut out);
    out
}

/// Номер версии `new` меньше, чем `old`. Вышедшее позже не всегда новее: авторы
/// чинят и старые ветки.
pub(crate) fn is_older(new: &str, old: &str) -> bool {
    let core = |v: &str| v.split('+').next().unwrap_or_default().to_string();
    let (new, old) = (core(new), core(old));
    let numbered = |v: &str| v.starts_with(|c: char| c.is_ascii_digit()) && !v.contains("${");
    numbered(&new) && numbered(&old) && maven_cmp(&maven_key(&new), &maven_key(&old)) == Ordering::Less
}

fn maven_cmp(a: &[MavenPart], b: &[MavenPart]) -> Ordering {
    for i in 0..a.len().max(b.len()) {
        // Недостающее число — ноль, а он равен концу версии.
        let part = |v: &[MavenPart]| match v.get(i) {
            None | Some(MavenPart::Number(0) | MavenPart::Dashed(0)) => MavenPart::End,
            Some(p) => p.clone(),
        };
        match part(a).cmp(&part(b)) {
            Ordering::Equal => {}
            o => return o,
        }
    }
    Ordering::Equal
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maven_ranges() {
        for (range, version, want) in [
            ("[1.20.1,1.21)", "1.20.1", true),
            ("[1.20.1,1.21)", "1.21", false),
            ("[1.21,1.21.1]", "1.21.1", true),
            ("[47,)", "47.2.0", true),
            ("[47.3,)", "47.2.0", false),
            ("[21.1.80,)", "21.1.77", false),
            ("[0.6.0-beta.2,)", "0.6.0", true),
            ("[0.6.0,)", "0.6.0-beta.2", false),
            ("[0.6.0-beta.2,)", "0.6.0-beta.10", true),
            ("[0.6.9,0.6.10)", "0.6.9+mc1.21.1", true),
            ("[1.0.0]", "1.0", true),
            ("(,1.0],[1.2,)", "1.1", false),
            ("(,1.0],[1.2,)", "1.2", true),
            ("[1.0,2.0)", "1.0.1", true),
            ("[15.2,)", "15.20.0.106", true),
            // Без скобок это пожелание, а не требование.
            ("1.0", "0.5", true),
            ("", "0.5", true),
            ("*", "0.5", true),
        ] {
            assert_eq!(in_range(range, version), Some(want), "{range} ~ {version}");
        }
        assert_eq!(in_range("[1,)", "${file.jarVersion}"), None);
        assert!(is_older("11.1.165", "12.0.109") && is_older("0.6.0-beta.2+mc1.21", "0.6.0+mc1.20"));
        assert!(!is_older("0.8.15+mc1.21.1", "0.8.12+mc1.21.4") && !is_older("mc1.21-0.6", "0.7") && !is_older("1.0", "1.0"));
    }

    #[test]
    fn problems_see_missing_mods_and_platform() {
        let env = [ModInfo::builtin("minecraft", "1.21.1"), ModInfo::builtin("fabricloader", "0.16.5")];
        let m = info(r#"{"id":"m","version":"1","depends":{"fabricloader":">=0.17","minecraft":"1.21.x","java":">=21","lib":"*"}}"#);
        let pair = |a: &str, b: &str| (a.to_string(), b.to_string());
        let found = problems(std::slice::from_ref(&m), &env);
        assert!(found.contains(&pair("m", "fabricloader")) && found.contains(&pair("m", "lib")));
        assert_eq!(found.len(), 2, "версия Java неизвестна, игра подходит: {found:?}");
        let lib = info(r#"{"id":"lib","version":"2"}"#);
        assert_eq!(problems(&[m, lib], &env), [pair("m", "fabricloader")]);
    }

    fn info(json: &str) -> ModInfo {
        parse(&serde_json::from_str(json).unwrap()).unwrap()
    }

    #[test]
    fn predicates_like_fabric() {
        for (p, v, want) in [
            ("=0.9.2+mc26.1.2", "0.9.2+mc26.1.2", true),
            ("=0.9.2+mc26.1.2", "0.9.1-beta.3+mc26.1.2", false),
            ("0.9.x", "0.9.1-beta.3+mc26.1.2", true),
            ("0.9.x", "0.8.12", false),
            ("<=1.11.4", "1.11.4+mc26.1.2", true),
            ("<=1.11.3", "1.11.4+mc26.1.2", false),
            (">=0.9.1- <=0.9.1", "0.9.1-beta.3", true),
            (">=0.9.1- <=0.9.1", "0.9.2", false),
            ("~26.1-", "26.1.2", true),
            ("^1.2", "1.9", true),
            ("^1.2", "2.0", false),
            (">=1.0.0-beta.2", "1.0.0-beta.10", true),
            ("*", "что угодно", true),
            ("1.x", "1.21", true),
            // Версию «2.8e» Fabric не разбирает: сомнение — в пользу мода.
            (">=2.0", "2.8e", true),
        ] {
            assert_eq!(matches(p, v), want, "{p} ~ {v}");
        }
        assert!(!breaks("<3.0", "2.8e"));
    }

    #[test]
    fn finds_real_sodium_conflicts() {
        let reese = r#"{"id":"reeses-sodium-options","version":"2.2.9","depends":{"minecraft":"=26.1.2","sodium":"=0.9.4+mc26.1.2"}}"#;
        let iris = r#"{"id":"iris","version":"1.11.4+mc26.1.2","depends":{"sodium":["0.9.x"]}}"#;
        let old = info(r#"{"id":"sodium","version":"0.9.2+mc26.1.2","breaks":{"iris":"<=1.11.3"}}"#);
        let new = info(r#"{"id":"sodium","version":"0.9.4+mc26.1.2","breaks":{"iris":"<=1.11.4"}}"#);
        let ids = |list: &[ModInfo]| conflict_ids(list);
        let before = ids(&[info(reese), info(iris), old.clone()]);
        assert_eq!(before, [("reeses-sodium-options".to_string(), "sodium".to_string())]);
        // Новый Sodium чинит Reese's, но ломает Iris: это не улучшение.
        assert!(!improves(&before, &ids(&[info(reese), info(iris), new])));
        assert!(improves(&before, &ids(&[info(iris), old])));
        // Sodium нет вовсе: возвращать его — не наше дело.
        assert!(ids(&[info(reese), info(iris)]).is_empty());
    }

    #[test]
    fn nested_and_aliases_satisfy() {
        let mut api = info(r#"{"id":"fabric-api","version":"1.0"}"#);
        api.nested.push(("fabric-rendering-v1".into(), "3.0.0".into()));
        let old = info(r#"{"id":"lib","version":"1.0","provides":["oldlib"]}"#);
        let user = info(r#"{"id":"m","version":"1","depends":{"fabric-rendering-v1":">=2","oldlib":">=2"}}"#);
        assert_eq!(conflict_ids(&[api, old, user]), [("m".to_string(), "lib".to_string())]);
    }
}

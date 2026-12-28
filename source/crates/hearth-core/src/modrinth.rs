//! Modrinth API v2 (`https://api.modrinth.com/v2`): поиск модов,
//! подходящий файл под загрузчик и версию игры, опознание файлов по sha1 и
//! проверка обновлений. Ключ не нужен, User-Agent обязателен (его ставит общий HTTP-клиент).

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::error::Result;
use crate::net::{Checksum, Http};

const API: &str = "https://api.modrinth.com/v2";
const SERVICE: &str = "Modrinth";

#[derive(Deserialize, Debug, Clone)]
pub struct Version {
    pub id: String,
    pub project_id: String,
    pub version_number: String,
    #[serde(default)]
    pub version_type: String,
    #[serde(default)]
    pub game_versions: Vec<String>,
    #[serde(default)]
    pub loaders: Vec<String>,
    /// Когда вышла (ISO 8601, UTC): строки сравниваются как даты.
    #[serde(default)]
    pub date_published: String,
    pub files: Vec<VersionFile>,
    #[serde(default)]
    pub dependencies: Vec<Dependency>,
}

#[derive(Deserialize, Debug, Clone)]
pub struct VersionFile {
    pub url: String,
    pub filename: String,
    #[serde(default)]
    pub primary: bool,
    pub hashes: Hashes,
    #[serde(default)]
    pub size: u64,
}

#[derive(Deserialize, Debug, Clone)]
pub struct Hashes {
    pub sha1: Option<String>,
    pub sha512: Option<String>,
}

#[derive(Deserialize, Debug, Clone)]
pub struct Dependency {
    pub project_id: Option<String>,
    /// Точная версия зависимости, если автор мода её указал (так Iris
    /// привязан к совместимой сборке Sodium).
    #[serde(default)]
    pub version_id: Option<String>,
    pub dependency_type: String,
}

/// Зависимость, привязанная к точной версии.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pin {
    pub version_id: String,
    pub project_id: Option<String>,
}

impl Version {
    /// Обязательные зависимости, привязанные к точной версии.
    pub fn pinned(&self) -> Vec<Pin> {
        self.dependencies
            .iter()
            .filter(|d| d.dependency_type == "required")
            .filter_map(|d| Some(Pin { version_id: d.version_id.clone()?, project_id: d.project_id.clone() }))
            .collect()
    }

    pub fn is_release(&self) -> bool {
        self.version_type == "release"
    }
}

impl Version {
    /// Основной файл версии (у некоторых проектов есть ещё исходники и т.п.).
    pub fn primary_file(&self) -> Option<&VersionFile> {
        self.files.iter().find(|f| f.primary).or_else(|| self.files.first())
    }
}

/// Файл, который нужно скачать.
#[derive(Debug, Clone)]
pub struct ModFile {
    pub project_id: String,
    pub version_id: String,
    pub version: String,
    pub url: String,
    pub filename: String,
    pub checksum: Option<Checksum>,
    /// Размер файла в байтах (0 — неизвестен).
    pub size: u64,
    /// Обязательные зависимости без точной версии (id проектов Modrinth).
    pub required: Vec<String>,
    /// Обязательные зависимости с точной версией.
    pub pinned: Vec<Pin>,
    pub game_versions: Vec<String>,
    pub loaders: Vec<String>,
    /// Канал: `release`, `beta` или `alpha`.
    pub channel: String,
    /// Релиз, а не альфа или бета.
    pub stable: bool,
}

impl ModFile {
    pub fn sha1(&self) -> Option<&str> {
        match &self.checksum {
            Some(Checksum::Sha1(hash)) => Some(hash),
            _ => None,
        }
    }

    /// Подходит ли версия к загрузчику и версии игры (по данным Modrinth).
    pub fn fits(&self, loaders: &[&str], game_version: Option<&str>) -> bool {
        self.loaders.iter().any(|l| loaders.contains(&l.as_str()))
            && game_version.is_none_or(|g| self.game_versions.iter().any(|v| v == g))
    }

    pub fn from_version(v: &Version) -> Option<Self> {
        let file = v.primary_file()?;
        Some(Self {
            project_id: v.project_id.clone(),
            version_id: v.id.clone(),
            version: v.version_number.clone(),
            stable: v.version_type == "release",
            channel: v.version_type.clone(),
            url: file.url.clone(),
            filename: file.filename.clone(),
            checksum: file.hashes.sha1.clone().map(Checksum::Sha1),
            size: file.size,
            required: v
                .dependencies
                .iter()
                .filter(|d| d.dependency_type == "required" && d.version_id.is_none())
                .filter_map(|d| d.project_id.clone())
                .collect(),
            pinned: v.pinned(),
            game_versions: v.game_versions.clone(),
            loaders: v.loaders.clone(),
        })
    }
}

/// Конкретная версия мода по её id (`None`, если её удалили).
pub async fn version_file(http: &Http, version_id: &str) -> Result<Option<ModFile>> {
    match http.get_json::<Version>(SERVICE, &format!("{API}/version/{}", encode(version_id))).await {
        Ok(v) => Ok(ModFile::from_version(&v)),
        Err(e) if e.is_not_found() => Ok(None),
        Err(e) => Err(e),
    }
}

/// Несколько версий одним запросом. Удалённых на Modrinth в ответе нет.
pub async fn versions(http: &Http, ids: &[&str]) -> Result<Vec<Version>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    http.get_json(SERVICE, &format!("{API}/versions?ids={}", json_list(ids))).await
}

/// Список для query-параметров Modrinth: `["a","b"]`, закодированный для URL.
fn json_list(items: &[&str]) -> String {
    let inner: Vec<String> = items.iter().map(|s| format!("%22{}%22", encode(s))).collect();
    format!("%5B{}%5D", inner.join(","))
}

/// Процентное кодирование для query-параметров.
fn encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Версии проекта для загрузчиков (`loaders`) и версии игры (`None` — любой):
/// сначала релизы, потом беты, потом альфы, в каждой группе от новых к старым.
pub async fn project_versions(
    http: &Http,
    project: &str,
    loaders: &[&str],
    game_version: Option<&str>,
) -> Result<Vec<Version>> {
    let mut url = format!("{API}/project/{}/version?loaders={}", encode(project), json_list(loaders));
    if let Some(v) = game_version {
        url.push_str(&format!("&game_versions={}", json_list(&[v])));
    }
    let mut versions: Vec<Version> = match http.get_json(SERVICE, &url).await {
        Ok(v) => v,
        Err(e) if e.is_not_found() => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    // Modrinth отдаёт от новых к старым, сортировка этот порядок сохраняет.
    versions.sort_by_key(|v| match v.version_type.as_str() {
        "release" => 0,
        "beta" => 1,
        _ => 2,
    });
    Ok(versions)
}

/// Последний подходящий файл проекта. `None`, если подходящего файла нет.
pub async fn latest_file(
    http: &Http,
    project: &str,
    loaders: &[&str],
    game_version: Option<&str>,
) -> Result<Option<ModFile>> {
    let versions = project_versions(http, project, loaders, game_version).await?;
    Ok(versions.first().and_then(ModFile::from_version))
}

// ---- поиск ----

#[derive(Deserialize, Debug, Clone)]
pub struct SearchResponse {
    pub hits: Vec<SearchHit>,
    #[serde(default)]
    pub total_hits: u32,
}

#[derive(Deserialize, Debug, Clone)]
pub struct SearchHit {
    pub project_id: String,
    pub slug: Option<String>,
    pub title: String,
    #[serde(default)]
    pub description: String,
    pub icon_url: Option<String>,
    #[serde(default)]
    pub downloads: u64,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub client_side: String,
    #[serde(default)]
    pub server_side: String,
}

/// Что искать на Modrinth.
pub struct SearchQuery<'a> {
    pub query: &'a str,
    /// Загрузчики (на Modrinth это тоже категории): подходит любой из них.
    pub loaders: &'a [&'a str],
    pub project_type: &'a str,
    pub game_version: Option<&'a str>,
    /// Тематическая категория (`optimization`, `adventure`…).
    pub category: Option<&'a str>,
    pub offset: u32,
    pub limit: u32,
}

/// Поиск проектов для загрузчика и версии игры, которые работают в клиенте.
/// Пустой запрос — самые популярные.
pub async fn search(http: &Http, q: SearchQuery<'_>) -> Result<SearchResponse> {
    let SearchQuery { query, loaders: categories, project_type, game_version, category, offset, limit } = q;
    let loaders: Vec<String> = categories.iter().map(|c| format!("categories:{c}")).collect();
    let loaders: Vec<&str> = loaders.iter().map(String::as_str).collect();
    let kind = format!("project_type:{project_type}");
    // Фасеты: внутри списка — «или», между списками — «и».
    let mut facets = vec![
        json_list(&loaders),
        json_list(&[&kind]),
    ];
    // У модов на мир (Terralith, YUNG's) клиентская часть не отмечена, но в
    // одиночной игре они работают: прячем только серверные модпаки.
    if project_type != "mod" {
        facets.push(json_list(&["client_side:required", "client_side:optional", "client_side:unknown"]));
    }
    if let Some(v) = game_version {
        facets.push(json_list(&[&format!("versions:{v}")]));
    }
    if let Some(c) = category {
        facets.push(json_list(&[&format!("categories:{c}")]));
    }
    let facets = format!("%5B{}%5D", facets.join(","));
    let index = if query.trim().is_empty() { "downloads" } else { "relevance" };
    let url = format!(
        "{API}/search?query={}&facets={facets}&index={index}&offset={offset}&limit={limit}",
        encode(query.trim())
    );
    http.get_json(SERVICE, &url).await
}

// ---- проекты и файлы ----

#[derive(Deserialize, Debug, Clone)]
pub struct Project {
    pub id: String,
    pub slug: Option<String>,
    pub title: String,
    #[serde(default)]
    pub description: String,
    pub icon_url: Option<String>,
    #[serde(default)]
    pub client_side: String,
    #[serde(default)]
    pub server_side: String,
}

pub async fn projects(http: &Http, ids: &[&str]) -> Result<Vec<Project>> {
    let mut out = Vec::new();
    // id идут в адрес запроса, а в больших модпаках их сотни.
    for chunk in ids.chunks(100) {
        out.extend(http.get_json::<Vec<Project>>(SERVICE, &format!("{API}/projects?ids={}", json_list(chunk))).await?);
    }
    Ok(out)
}

#[derive(Serialize)]
struct HashesRequest<'a> {
    hashes: &'a [String],
    algorithm: &'static str,
}

/// Какие версии каких проектов лежат в папке: sha1 файла → версия Modrinth.
/// Файлов не с Modrinth в ответе нет.
pub async fn versions_by_hash(http: &Http, sha1: &[String]) -> Result<HashMap<String, Version>> {
    if sha1.is_empty() {
        return Ok(HashMap::new());
    }
    http.post_json(SERVICE, &format!("{API}/version_files"), &HashesRequest { hashes: sha1, algorithm: "sha1" })
        .await
}

#[derive(Serialize)]
struct UpdatesRequest<'a> {
    hashes: &'a [String],
    algorithm: &'static str,
    loaders: &'a [&'a str],
    game_versions: [&'a str; 1],
    #[serde(skip_serializing_if = "Option::is_none")]
    version_types: Option<&'a [&'a str]>,
}

/// Самая свежая версия для каждого файла под это ядро и версию игры: sha1 → версия.
/// `channels` — какие каналы годятся (пусто — любые): без этого бета, вышедшая
/// позже, закрыла бы собой релиз.
pub async fn latest_by_hash(
    http: &Http,
    sha1: &[String],
    loaders: &[&str],
    game_version: &str,
    channels: &[&str],
) -> Result<HashMap<String, Version>> {
    if sha1.is_empty() {
        return Ok(HashMap::new());
    }
    let body = UpdatesRequest { hashes: sha1, algorithm: "sha1", loaders, game_versions: [game_version], version_types: (!channels.is_empty()).then_some(channels) };
    http.post_json(SERVICE, &format!("{API}/version_files/update"), &body).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_query_lists() {
        assert_eq!(json_list(&["paper", "bukkit"]), "%5B%22paper%22,%22bukkit%22%5D");
        assert_eq!(encode("world edit/ё"), "world%20edit%2F%D1%91");
    }

    #[test]
    fn primary_file_and_dependencies() {
        let v: Version = serde_json::from_str(
            r#"{"id":"v1","project_id":"p1","version_number":"1.0","version_type":"release",
                "files":[{"url":"https://x/src.jar","filename":"src.jar","primary":false,"hashes":{"sha1":"a"}},
                         {"url":"https://x/mod.jar","filename":"mod.jar","primary":true,"hashes":{"sha1":"b"},"size":10}],
                "dependencies":[{"project_id":"P7dR8mSH","dependency_type":"required"},{"project_id":"x","dependency_type":"optional"}]}"#,
        )
        .unwrap();
        let f = ModFile::from_version(&v).unwrap();
        assert_eq!(f.filename, "mod.jar");
        assert_eq!(f.checksum, Some(Checksum::Sha1("b".into())));
        assert_eq!(f.required, ["P7dR8mSH"]);
    }

}

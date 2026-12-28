//! Код сборки: сборка одной строкой, чтобы переслать другу в любом чате.
//!
//! `HEARTHPACK1:<base64url(zlib(json))>`. Внутри — версия игры, загрузчик и
//! id версий модов Modrinth, без ссылок и файлов: через код нельзя подсунуть
//! ничего, чего нет на Modrinth. Моды не с Modrinth, настройки, шейдеры и
//! ресурспаки в код не попадают (для этого есть `.mrpack`).
//!
//! Код приходит от другого человека, поэтому всё из него проверяется: версии
//! игры и загрузчика идут в пути и ссылки, а id модов — в запросы.

use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use flate2::Compression;
use flate2::read::ZlibDecoder;
use flate2::write::ZlibEncoder;
use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::install::{FileTask, Progress, ProgressFn, Stage};
use crate::instances::Instance;
use crate::loaders::Loader;
use crate::modpacks::RemoveOnDrop;
use crate::mods::{ContentKind, Index, ModMeta, check_file_name, sha1_file};
use crate::{Launcher, modrinth};

const PREFIX: &str = "HEARTHPACK1:";
/// Пределы для чужого кода: настоящий код на сотни модов укладывается в них с запасом.
const MAX_CODE: usize = 32 * 1024;
const MAX_JSON: u64 = 64 * 1024;
const MAX_MODS: usize = 500;
/// Сколько id за один запрос к Modrinth (они идут в адрес запроса).
const BATCH: usize = 100;

#[derive(Serialize, Deserialize, Debug, PartialEq)]
struct Payload {
    #[serde(rename = "n")]
    name: String,
    #[serde(rename = "g")]
    game_version: String,
    #[serde(rename = "l")]
    loader: Loader,
    #[serde(rename = "lv", default, skip_serializing_if = "Option::is_none")]
    loader_version: Option<String>,
    /// Переключатель «Оптимизация» (Sodium + Iris).
    #[serde(rename = "o", default)]
    optimization: bool,
    /// Сборка из модпака: его название. Оптимизацией управляет он.
    #[serde(rename = "p", default, skip_serializing_if = "Option::is_none")]
    modpack: Option<String>,
    /// id версий модов на Modrinth.
    #[serde(rename = "m", default)]
    mods: Vec<String>,
}

/// Готовый код и то, что в него не вошло.
#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ShareCode {
    pub code: String,
    /// Сколько модов в коде.
    pub mods: u32,
    /// Моды, которых нет на Modrinth: друг их не получит.
    pub skipped: Vec<String>,
}

/// Что внутри кода (показываем перед установкой).
#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct CodeInfo {
    pub name: String,
    pub game_version: String,
    pub loader: Loader,
    pub loader_version: Option<String>,
    /// Названия модов.
    pub mods: Vec<String>,
    /// Сколько модов из кода уже нет на Modrinth.
    pub missing: u32,
}

fn bad_code() -> Error {
    Error::InvalidInput("Это не код сборки или он скопирован не целиком".into())
}

fn encode(payload: &Payload) -> Result<String> {
    let json = serde_json::to_vec(payload).expect("payload serializes");
    let mut zlib = ZlibEncoder::new(Vec::new(), Compression::best());
    zlib.write_all(&json)?;
    Ok(format!("{PREFIX}{}", URL_SAFE_NO_PAD.encode(zlib.finish()?)))
}

/// Буквы, цифры и `extra`; без `..` — значение идёт в путь и в ссылку.
pub(crate) fn safe_text(s: &str, max: usize, extra: &str) -> bool {
    !s.is_empty()
        && s.len() <= max
        && !s.starts_with(['.', ' '])
        && !s.ends_with(['.', ' '])
        && !s.contains("..")
        && s.chars().all(|c| c.is_ascii_alphanumeric() || extra.contains(c))
}

fn decode(code: &str) -> Result<Payload> {
    if code.len() > MAX_CODE {
        return Err(bad_code());
    }
    // Чаты переносят длинные строки и оборачивают в кавычки.
    let text: String = code.chars().filter(|c| !c.is_whitespace() && !"`\"'«»".contains(*c)).collect();
    let Some(start) = text.find("HEARTHPACK") else { return Err(bad_code()) };
    let Some(body) = text[start..].strip_prefix(PREFIX) else {
        return Err(Error::InvalidInput("Код от более новой версии лаунчера: обновите Hearth Launcher".into()));
    };
    // После кода в сообщении бывает точка или русский текст.
    let body = body.split(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_').next().unwrap_or_default();
    let packed = URL_SAFE_NO_PAD.decode(body).map_err(|_| bad_code())?;
    let mut json = Vec::new();
    ZlibDecoder::new(packed.as_slice()).take(MAX_JSON + 1).read_to_end(&mut json).map_err(|_| bad_code())?;
    if json.len() as u64 > MAX_JSON {
        return Err(bad_code());
    }
    let mut p: Payload = serde_json::from_slice(&json).map_err(|_| bad_code())?;

    // Пробел нужен старым снапшотам («1.14 Pre-Release 1»), а его выше вырезали
    // только из самого кода, не из того, что внутри.
    let ok = safe_text(&p.game_version, 40, ".-_ ")
        && p.loader_version.as_deref().is_none_or(|v| safe_text(v, 48, ".-_+"))
        && p.mods.len() <= MAX_MODS
        && p.mods.iter().all(|m| safe_text(m, 16, ""));
    if !ok {
        return Err(bad_code());
    }
    p.name = p.name.trim().chars().take(60).collect();
    p.modpack = p.modpack.map(|m| m.chars().take(80).collect());
    if p.loader == Loader::Vanilla {
        p.loader_version = None;
        p.mods.clear();
    }
    Ok(p)
}

/// Точная версия загрузчика: из id уже установленной версии, иначе заданная сборке.
pub(crate) fn loader_version(inst: &Instance) -> Option<String> {
    let installed = inst
        .installed
        .as_ref()
        .filter(|i| i.game_version == inst.game_version && i.loader == inst.loader)
        .and_then(|i| {
            let (id, game) = (i.version_id.as_str(), inst.game_version.as_str());
            match inst.loader {
                Loader::Vanilla => None,
                Loader::Fabric => id.strip_prefix("fabric-loader-")?.strip_suffix(&format!("-{game}")),
                Loader::Forge => id.strip_prefix(&format!("{game}-forge-")),
                Loader::NeoForge => {
                    id.strip_prefix("neoforge-").or_else(|| id.strip_prefix(&format!("{game}-forge-")))
                }
            }
        });
    installed.map(str::to_string).or_else(|| inst.loader_version.clone())
}

impl Launcher {
    /// Код сборки из её включённых модов. Нужен интернет: моды опознаём по
    /// sha1 файла, так что в код попадает ровно то, что лежит в папке.
    pub async fn share_code(&self, id: &str) -> Result<ShareCode> {
        let inst = self.instance(id).await?;
        let mut mods = Vec::new();
        let mut skipped = Vec::new();
        if inst.loader != Loader::Vanilla {
            let mut by_hash = HashMap::new();
            for (file, enabled) in self.content_files(id, ContentKind::Mod).await {
                if enabled {
                    let hash = sha1_file(&self.content_dir(id, ContentKind::Mod).join(&file)).await?;
                    by_hash.insert(hash, file);
                }
            }
            let hashes: Vec<String> = by_hash.keys().cloned().collect();
            let versions = modrinth::versions_by_hash(&self.http, &hashes).await?;
            let index = self.read_index(id, ContentKind::Mod).await;
            for (hash, file) in by_hash {
                // По id версии ставится её основной файл: если у нас другой, друг
                // получил бы не то же самое.
                let found = versions.get(&hash).filter(|v| {
                    v.primary_file().is_some_and(|f| f.hashes.sha1.as_deref() == Some(hash.as_str()))
                });
                match found {
                    Some(v) => mods.push(v.id.clone()),
                    None => skipped.push(index.get(&file).map(|m| m.title.clone()).unwrap_or(file)),
                }
            }
        }
        mods.sort();
        mods.dedup();
        skipped.sort_by_key(|s| s.to_lowercase());
        if mods.len() > MAX_MODS {
            return Err(Error::InvalidInput(format!("В коде помещается не больше {MAX_MODS} модов")));
        }
        let count = mods.len() as u32;
        let code = encode(&Payload {
            name: inst.name.chars().take(60).collect(),
            game_version: inst.game_version.clone(),
            loader: inst.loader,
            loader_version: loader_version(&inst),
            optimization: inst.optimization,
            modpack: inst.modpack.as_ref().map(|m| m.chars().take(80).collect()),
            mods,
        })?;
        Ok(ShareCode { code, mods: count, skipped })
    }

    /// Файлы модов по id версий (по одному на проект) и сколько id не нашлось.
    async fn code_files(&self, ids: &[String]) -> Result<(Vec<modrinth::ModFile>, u32)> {
        let mut versions = Vec::new();
        for chunk in ids.chunks(BATCH) {
            let chunk: Vec<&str> = chunk.iter().map(String::as_str).collect();
            versions.extend(modrinth::versions(&self.http, &chunk).await?);
        }
        let mut projects = HashSet::new();
        let mut names = HashSet::new();
        let files: Vec<modrinth::ModFile> = versions
            .iter()
            .filter_map(modrinth::ModFile::from_version)
            // Только моды (.jar с простым именем) и без двух версий одного проекта.
            .filter(|f| check_file_name(&f.filename, ContentKind::Mod).is_ok())
            .filter(|f| projects.insert(f.project_id.clone()) && names.insert(f.filename.to_lowercase()))
            .collect();
        let missing = ids.len().saturating_sub(files.len()) as u32;
        Ok((files, missing))
    }

    /// Названия и иконки проектов; без них поставится и так, подписи будут по именам файлов.
    async fn code_projects(&self, files: &[modrinth::ModFile]) -> HashMap<String, modrinth::Project> {
        let ids: Vec<&str> = files.iter().map(|f| f.project_id.as_str()).collect();
        let mut out = HashMap::new();
        for chunk in ids.chunks(BATCH) {
            let found = modrinth::projects(&self.http, chunk).await.unwrap_or_default();
            out.extend(found.into_iter().map(|p| (p.id.clone(), p)));
        }
        out
    }

    /// Что внутри кода — для окна «Установить сборку?».
    pub async fn inspect_code(&self, code: &str) -> Result<CodeInfo> {
        let p = decode(code)?;
        let (files, missing) = self.code_files(&p.mods).await?;
        let projects = self.code_projects(&files).await;
        let mut mods: Vec<String> = files
            .iter()
            .map(|f| projects.get(&f.project_id).map(|p| p.title.clone()).unwrap_or_else(|| f.filename.clone()))
            .collect();
        mods.sort_by_key(|s| s.to_lowercase());
        Ok(CodeInfo {
            name: p.name,
            game_version: p.game_version,
            loader: p.loader,
            loader_version: p.loader_version,
            mods,
            missing,
        })
    }

    /// Ставит сборку из кода как новую сборку лаунчера: моды тех же версий.
    /// Игру и загрузчик, как обычно, поставит первый запуск.
    pub async fn install_code(&self, code: &str, progress: ProgressFn<'_>) -> Result<Instance> {
        let p = decode(code)?;
        progress(Progress::new(Stage::Metadata, 0, 0));
        let (files, _) = self.code_files(&p.mods).await?;
        let projects = self.code_projects(&files).await;

        let mut inst = self.create_instance(&p.name, &p.game_version, p.loader).await?;
        let dir = self.instance_dir(&inst.id);
        // Недокачанную сборку убираем целиком (ошибка или «Отменить»).
        let mut guard = RemoveOnDrop(Some(dir.clone()));
        inst.loader_version = p.loader_version;
        inst.optimization = p.optimization && p.loader.supports_optimization() && p.modpack.is_none();
        inst.modpack = p.modpack;
        inst.installing = true;
        self.save_instance(&inst).await?;

        let mods_dir = self.mods_dir(&inst.id);
        let tasks = files
            .iter()
            .map(|f| FileTask {
                url: f.url.clone(),
                mirrors: Vec::new(),
                path: mods_dir.join(&f.filename),
                sha1: f.sha1().map(str::to_string),
                size: (f.size > 0).then_some(f.size),
            })
            .collect();
        self.download_all(tasks, progress).await?;

        let index: Index = files
            .into_iter()
            .map(|f| {
                let p = projects.get(&f.project_id);
                let meta = ModMeta {
                    title: p.map(|p| p.title.clone()).unwrap_or_else(|| f.filename.clone()),
                    description: p.map(|p| p.description.clone()).unwrap_or_default(),
                    icon_url: p.and_then(|p| p.icon_url.clone()),
                    project_id: Some(f.project_id),
                    version: Some(f.version),
                    version_id: Some(f.version_id),
                };
                (f.filename, meta)
            })
            .collect();
        self.write_index(&inst.id, ContentKind::Mod, &index).await?;
        inst.installing = false;
        self.save_instance(&inst).await?;
        guard.0 = None;
        Ok(inst)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::instances::InstalledVersion;

    fn payload() -> Payload {
        Payload {
            name: "Выживание с друзьями".into(),
            game_version: "1.21.1".into(),
            loader: Loader::Fabric,
            loader_version: Some("0.16.5".into()),
            optimization: true,
            modpack: None,
            mods: vec!["AAAAAAAA".into(), "bbbbbbbb".into()],
        }
    }

    #[test]
    fn code_round_trip_survives_chat_formatting() {
        let code = encode(&payload()).unwrap();
        assert!(code.starts_with(PREFIX));
        assert_eq!(decode(&code).unwrap(), payload());
        // Перенос строки посередине, кавычки и подпись перед кодом.
        let (a, b) = code.split_at(20);
        assert_eq!(decode(&format!("вот сборка: `{a}\n  {b}`.\nставь")).unwrap(), payload());
    }

    #[test]
    fn many_mods_fit_in_one_chat_message() {
        // Похоже на настоящие id: 8 случайных букв и цифр.
        let mods = (0u32..100)
            .map(|i| {
                let h = hex::encode(<sha1::Sha1 as sha1::Digest>::digest(i.to_le_bytes()).as_slice());
                h[..8].to_string()
            })
            .collect();
        let code = encode(&Payload { mods, ..payload() }).unwrap();
        assert!(code.len() < 2000, "{}", code.len());
    }

    #[test]
    fn rejects_broken_and_hostile_codes() {
        let code = encode(&payload()).unwrap();
        assert!(decode("").is_err());
        assert!(decode("привет").is_err());
        assert!(decode(&code[..code.len() - 6]).is_err(), "скопирован не целиком");
        assert!(decode(&code.replace("HEARTHPACK1:", "HEARTHPACK2:")).unwrap_err().to_string().contains("новой"));

        for bad in [
            Payload { game_version: "../../evil".into(), ..payload() },
            Payload { game_version: "1.21/..".into(), ..payload() },
            Payload { loader_version: Some("..\\x".into()), ..payload() },
            Payload { loader_version: Some("1?a=b".into()), ..payload() },
            Payload { mods: vec!["a\"],[\"b".into()], ..payload() },
            Payload { mods: vec!["aaaaaaaa".into(); MAX_MODS + 1], ..payload() },
            // Архив-бомба: мало на входе, много на выходе.
            Payload { name: "a".repeat(10 * MAX_JSON as usize), ..payload() },
        ] {
            assert!(decode(&encode(&bad).unwrap()).is_err());
        }
    }

    #[test]
    fn vanilla_code_has_no_mods() {
        let code = encode(&Payload { loader: Loader::Vanilla, ..payload() }).unwrap();
        let p = decode(&code).unwrap();
        assert!(p.mods.is_empty() && p.loader_version.is_none());
    }

    #[test]
    fn loader_version_from_installed_id() {
        let mut inst: Instance =
            serde_json::from_str(r#"{"id":"a","name":"a","gameVersion":"1.20.1","loader":"fabric"}"#).unwrap();
        assert_eq!(loader_version(&inst), None, "ещё не запускали");
        for (loader, id, expected) in [
            (Loader::Fabric, "fabric-loader-0.16.5-1.20.1", "0.16.5"),
            (Loader::Forge, "1.20.1-forge-47.2.0", "47.2.0"),
            (Loader::NeoForge, "neoforge-21.1.77", "21.1.77"),
        ] {
            inst.loader = loader;
            inst.installed =
                Some(InstalledVersion { game_version: "1.20.1".into(), loader, version_id: id.into() });
            assert_eq!(loader_version(&inst).as_deref(), Some(expected));
        }
        // Версию игры сменили и ещё не запускали: старый загрузчик не в счёт.
        inst.game_version = "1.21.1".into();
        assert_eq!(loader_version(&inst), None);
    }
}

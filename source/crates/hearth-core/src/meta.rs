//! Формат данных Mojang: список версий и JSON отдельной версии.
//!
//! JSON версий загрузчиков (Fabric, Forge) устроены так же, но ссылаются на
//! ванильную версию через `inheritsFrom`; [`merge`] склеивает их в одну.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::rules::Rule;

pub const MANIFEST_URL: &str = "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json";
pub const LIBRARIES_URL: &str = "https://libraries.minecraft.net/";
pub const RESOURCES_URL: &str = "https://resources.download.minecraft.net/";

#[derive(Deserialize, Serialize, Clone, Debug)]
pub struct Manifest {
    pub latest: Latest,
    pub versions: Vec<ManifestEntry>,
}

#[derive(Deserialize, Serialize, Clone, Debug)]
pub struct Latest {
    pub release: String,
    pub snapshot: String,
}

#[derive(Deserialize, Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ManifestEntry {
    pub id: String,
    /// `release`, `snapshot`, `old_beta`, `old_alpha`.
    #[serde(rename = "type")]
    pub kind: String,
    pub url: String,
    pub sha1: String,
    pub release_time: String,
}

#[derive(Deserialize, Serialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct VersionJson {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inherits_from: Option<String>,
    #[serde(rename = "type", default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub main_class: Option<String>,
    /// Старый формат аргументов (до 1.13): одна строка.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub minecraft_arguments: Option<String>,
    /// Новый формат аргументов (1.13+): списки с правилами.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arguments: Option<Arguments>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asset_index: Option<AssetIndexRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assets: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub downloads: Option<VersionDownloads>,
    #[serde(default)]
    pub libraries: Vec<Library>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub java_version: Option<JavaVersion>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logging: Option<Logging>,
    /// Чей `client.jar` использовать (после склейки: id ванильной версии).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jar: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_time: Option<String>,
}

#[derive(Deserialize, Serialize, Clone, Debug, Default)]
pub struct Arguments {
    #[serde(default)]
    pub game: Vec<Argument>,
    #[serde(default)]
    pub jvm: Vec<Argument>,
}

#[derive(Deserialize, Serialize, Clone, Debug)]
#[serde(untagged)]
pub enum Argument {
    Plain(String),
    Conditional { rules: Vec<Rule>, value: ArgValue },
}

#[derive(Deserialize, Serialize, Clone, Debug)]
#[serde(untagged)]
pub enum ArgValue {
    One(String),
    Many(Vec<String>),
}

impl ArgValue {
    pub fn values(&self) -> Vec<&str> {
        match self {
            ArgValue::One(s) => vec![s.as_str()],
            ArgValue::Many(v) => v.iter().map(String::as_str).collect(),
        }
    }
}

#[derive(Deserialize, Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct AssetIndexRef {
    pub id: String,
    pub sha1: String,
    pub size: u64,
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_size: Option<u64>,
}

#[derive(Deserialize, Serialize, Clone, Debug, Default)]
pub struct VersionDownloads {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client: Option<Download>,
}

#[derive(Deserialize, Serialize, Clone, Debug)]
pub struct Download {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha1: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    pub url: String,
}

#[derive(Deserialize, Serialize, Clone, Debug)]
pub struct Library {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub downloads: Option<LibraryDownloads>,
    /// Базовый адрес Maven-репозитория (так описывают библиотеки Fabric и Forge).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// Старый формат нативных библиотек: `{"windows": "natives-windows-${arch}"}`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub natives: Option<HashMap<String, String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extract: Option<Extract>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rules: Option<Vec<Rule>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha1: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
}

#[derive(Deserialize, Serialize, Clone, Debug, Default)]
pub struct LibraryDownloads {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact: Option<Artifact>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub classifiers: Option<HashMap<String, Artifact>>,
}

#[derive(Deserialize, Serialize, Clone, Debug)]
pub struct Artifact {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha1: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    #[serde(default)]
    pub url: String,
}

#[derive(Deserialize, Serialize, Clone, Debug, Default)]
pub struct Extract {
    #[serde(default)]
    pub exclude: Vec<String>,
}

#[derive(Deserialize, Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct JavaVersion {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub component: Option<String>,
    pub major_version: u32,
}

#[derive(Deserialize, Serialize, Clone, Debug, Default)]
pub struct Logging {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client: Option<LoggingClient>,
}

#[derive(Deserialize, Serialize, Clone, Debug)]
pub struct LoggingClient {
    pub argument: String,
    pub file: LogFile,
}

#[derive(Deserialize, Serialize, Clone, Debug)]
pub struct LogFile {
    pub id: String,
    pub sha1: String,
    pub size: u64,
    pub url: String,
}

/// Индекс ассетов: имя файла в игре → хэш (он же имя файла на диске).
#[derive(Deserialize, Serialize, Clone, Debug)]
pub struct AssetIndex {
    pub objects: HashMap<String, AssetObject>,
    /// Версии 1.6–1.7.2: ассеты раскладываются по настоящим именам в `assets/virtual/<id>`.
    #[serde(default, rename = "virtual")]
    pub is_virtual: bool,
    /// Версии до 1.6: ассеты кладутся в `resources` папки игры.
    #[serde(default)]
    pub map_to_resources: bool,
}

#[derive(Deserialize, Serialize, Clone, Debug)]
pub struct AssetObject {
    pub hash: String,
    pub size: u64,
}

/// Разобранное Maven-имя `group:artifact:version[:classifier][@ext]`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MavenName {
    pub group: String,
    pub artifact: String,
    pub version: String,
    pub classifier: Option<String>,
    pub ext: String,
}

impl MavenName {
    pub fn parse(name: &str) -> Option<Self> {
        let (coords, ext) = match name.split_once('@') {
            Some((c, e)) => (c, e.to_string()),
            None => (name, "jar".to_string()),
        };
        let mut parts = coords.split(':');
        let group = parts.next()?.to_string();
        let artifact = parts.next()?.to_string();
        let version = parts.next()?.to_string();
        let classifier = parts.next().map(str::to_string);
        Some(Self { group, artifact, version, classifier, ext })
    }

    /// Путь внутри Maven-репозитория: `org/lwjgl/lwjgl/3.3.3/lwjgl-3.3.3-natives-windows.jar`.
    pub fn path(&self) -> String {
        self.path_with_classifier(self.classifier.as_deref())
    }

    pub fn path_with_classifier(&self, classifier: Option<&str>) -> String {
        let file = match classifier {
            Some(c) => format!("{}-{}-{}.{}", self.artifact, self.version, c, self.ext),
            None => format!("{}-{}.{}", self.artifact, self.version, self.ext),
        };
        format!(
            "{}/{}/{}/{}",
            self.group.replace('.', "/"),
            self.artifact,
            self.version,
            file
        )
    }

    /// Ключ без версии: по нему библиотека загрузчика заменяет ванильную.
    pub fn key(&self) -> String {
        match &self.classifier {
            Some(c) => format!("{}:{}:{}", self.group, self.artifact, c),
            None => format!("{}:{}", self.group, self.artifact),
        }
    }
}

/// Склеивает версию загрузчика (`child`) с ванильной версией (`parent`).
/// Mac с процессором Apple (M1 и новее): старые версии игры на нём не запускаются.
pub const MAC_ARM: bool = cfg!(all(target_os = "macos", target_arch = "aarch64"));

/// Выход 1.19 (7 июня 2022): с неё у Mojang есть LWJGL под Apple Silicon.
const MAC_ARM_FIRST_RELEASE: &str = "2022-06-07";

/// Есть ли у версии нативные библиотеки LWJGL под Mac с процессором Apple.
pub fn has_mac_arm64_natives(version: &VersionJson) -> bool {
    version
        .libraries
        .iter()
        .any(|l| l.name.starts_with("org.lwjgl:") && l.name.ends_with(":natives-macos-arm64"))
}

/// Можно ли показать версию в списке на этом компьютере: на Mac с процессором Apple
/// только 1.19 и новее (дата в `releaseTime` в формате ISO, строки сравнимы).
pub fn playable_on(entry: &ManifestEntry, mac_arm: bool) -> bool {
    !mac_arm || entry.release_time.as_str() >= MAC_ARM_FIRST_RELEASE
}

pub fn merge(parent: VersionJson, child: VersionJson) -> VersionJson {
    let arguments = match (parent.arguments, child.arguments) {
        (Some(mut p), Some(c)) => {
            p.game.extend(c.game);
            p.jvm.extend(c.jvm);
            Some(p)
        }
        (p, c) => c.or(p),
    };

    let child_keys: HashSet<String> = child
        .libraries
        .iter()
        .filter_map(|l| MavenName::parse(&l.name).map(|m| m.key()))
        .collect();
    let mut libraries = child.libraries;
    libraries.extend(parent.libraries.into_iter().filter(|l| {
        MavenName::parse(&l.name)
            .map(|m| !child_keys.contains(&m.key()))
            .unwrap_or(true)
    }));

    VersionJson {
        id: child.id,
        inherits_from: None,
        kind: child.kind.or(parent.kind),
        main_class: child.main_class.or(parent.main_class),
        minecraft_arguments: child.minecraft_arguments.or(parent.minecraft_arguments),
        arguments,
        asset_index: child.asset_index.or(parent.asset_index),
        assets: child.assets.or(parent.assets),
        downloads: child.downloads.or(parent.downloads),
        libraries,
        java_version: child.java_version.or(parent.java_version),
        logging: child.logging.or(parent.logging),
        jar: child.jar.or(parent.jar).or(Some(parent.id)),
        release_time: child.release_time.or(parent.release_time),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_libs(libs: &[&str]) -> VersionJson {
        let libraries: Vec<_> = libs.iter().map(|n| serde_json::json!({ "name": n })).collect();
        serde_json::from_value(serde_json::json!({ "id": "x", "libraries": libraries })).unwrap()
    }

    #[test]
    fn mac_arm64_natives() {
        // 1.19+: отдельные библиотеки под arm64.
        assert!(has_mac_arm64_natives(&with_libs(&["org.lwjgl:lwjgl:3.3.1", "org.lwjgl:lwjgl:3.3.1:natives-macos-arm64"])));
        // 1.18.2: только x86_64 (natives-macos), на Apple Silicon не загрузятся.
        assert!(!has_mac_arm64_natives(&with_libs(&["org.lwjgl:lwjgl:3.2.2", "org.lwjgl:lwjgl:3.2.2:natives-macos"])));
        assert!(!has_mac_arm64_natives(&with_libs(&["org.lwjgl.lwjgl:lwjgl:2.9.4-nightly-20150209"])));
    }

    #[test]
    fn mac_arm_version_list() {
        let entry = |time: &str| ManifestEntry {
            id: "v".into(),
            kind: "release".into(),
            url: String::new(),
            sha1: String::new(),
            release_time: time.into(),
        };
        let v1_18_2 = entry("2022-02-28T10:42:45+00:00");
        let v1_19 = entry("2022-06-07T09:42:18+00:00");
        assert!(!playable_on(&v1_18_2, true));
        assert!(playable_on(&v1_19, true));
        assert!(playable_on(&v1_18_2, false));
    }

    #[test]
    fn maven_paths() {
        let m = MavenName::parse("org.lwjgl:lwjgl:3.3.3:natives-windows").unwrap();
        assert_eq!(m.path(), "org/lwjgl/lwjgl/3.3.3/lwjgl-3.3.3-natives-windows.jar");
        assert_eq!(m.key(), "org.lwjgl:lwjgl:natives-windows");

        let m = MavenName::parse("net.fabricmc:fabric-loader:0.16.9").unwrap();
        assert_eq!(m.path(), "net/fabricmc/fabric-loader/0.16.9/fabric-loader-0.16.9.jar");

        let m = MavenName::parse("de.oceanlabs.mcp:mcp_config:1.20.1@zip").unwrap();
        assert_eq!(m.path(), "de/oceanlabs/mcp/mcp_config/1.20.1/mcp_config-1.20.1.zip");
    }

    #[test]
    fn merge_prefers_loader_libraries_and_appends_arguments() {
        let parent: VersionJson = serde_json::from_str(
            r#"{"id":"1.20.1","mainClass":"net.minecraft.client.main.Main",
                "arguments":{"game":["--username","${auth_player_name}"],"jvm":["-cp","${classpath}"]},
                "libraries":[{"name":"org.ow2.asm:asm:9.1"},{"name":"com.mojang:brigadier:1.1.8"}]}"#,
        )
        .unwrap();
        let child: VersionJson = serde_json::from_str(
            r#"{"id":"fabric-1.20.1","inheritsFrom":"1.20.1","mainClass":"net.fabricmc.loader.impl.launch.knot.KnotClient",
                "arguments":{"game":[],"jvm":["-DFabricMcEmu= net.minecraft.client.main.Main "]},
                "libraries":[{"name":"org.ow2.asm:asm:9.6","url":"https://maven.fabricmc.net/"}]}"#,
        )
        .unwrap();
        let merged = merge(parent, child);
        assert_eq!(merged.id, "fabric-1.20.1");
        assert_eq!(merged.jar.as_deref(), Some("1.20.1"));
        assert_eq!(merged.main_class.as_deref(), Some("net.fabricmc.loader.impl.launch.knot.KnotClient"));
        let names: Vec<_> = merged.libraries.iter().map(|l| l.name.as_str()).collect();
        assert_eq!(names, ["org.ow2.asm:asm:9.6", "com.mojang:brigadier:1.1.8"]);
        assert_eq!(merged.arguments.unwrap().jvm.len(), 3);
    }
}

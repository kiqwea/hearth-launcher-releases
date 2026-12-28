//! Сборка командной строки и запуск процесса игры.

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;

use serde::Serialize;
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::process::{Child, Command};

use crate::account::Account;
use crate::error::Result;
use crate::install::{LegacyAssets, Prepared, Progress, ProgressFn, Stage, copy_assets};
use crate::java;
use crate::meta::{Argument, VersionJson};
use crate::rules::{self, Features};
use crate::server::{DEFAULT_PORT, ServerAddr};
use crate::Launcher;

pub const LAUNCHER_NAME: &str = "hearth-launcher";

#[derive(Clone, Debug)]
pub struct LaunchOptions {
    pub version_id: String,
    /// Папка игры: миры, моды, настройки, скриншоты.
    pub game_dir: PathBuf,
    pub account: Account,
    /// Максимум памяти для игры (-Xmx), МБ.
    pub memory_mb: u32,
    /// Дополнительные аргументы JVM от пользователя.
    pub jvm_args: Vec<String>,
    /// Размер окна (ширина, высота). Полный экран задаёт `options.txt` сборки.
    pub resolution: Option<(u32, u32)>,
    /// Сервер, на который игра зайдёт сразу после запуска.
    pub server: Option<ServerAddr>,
}

#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum LogStream {
    Stdout,
    Stderr,
}

#[derive(Serialize, Clone, Debug)]
pub struct LogLine {
    pub stream: LogStream,
    pub text: String,
}

pub type LogFn = Arc<dyn Fn(LogLine) + Send + Sync>;

/// Запущенная игра. Процесс не привязан к лаунчеру: его можно закрыть, а игра продолжит работать.
pub struct Game {
    pub pid: Option<u32>,
    pub child: Child,
    /// Что лаунчер поменял в модах перед запуском (для сообщения игроку).
    pub mod_changes: crate::instances::ModChanges,
}

impl Launcher {
    /// Устанавливает недостающее и запускает игру.
    pub async fn launch(&self, opts: &LaunchOptions, progress: ProgressFn<'_>, on_log: LogFn) -> Result<Game> {
        let prepared = self.install(&opts.version_id, progress).await?;
        tokio::fs::create_dir_all(&opts.game_dir).await?;

        let game_assets = match &prepared.legacy_assets {
            LegacyAssets::None => self.paths.assets_dir(),
            LegacyAssets::Virtual(dir) => dir.clone(),
            LegacyAssets::Resources(index) => {
                let dir = opts.game_dir.join("resources");
                let objects = self.paths.assets_dir().join("objects");
                let index = index.clone();
                let dir_for_task = dir.clone();
                tokio::task::spawn_blocking(move || copy_assets(&index, &objects, &dir_for_task)).await??;
                dir
            }
        };

        let args = self.build_args(&prepared, opts, &game_assets);
        tracing::info!("Запуск {} через {}", opts.version_id, prepared.java.display());
        tracing::debug!("Аргументы: {args:?}");

        let mut cmd = Command::new(&prepared.java);
        cmd.args(&args)
            .current_dir(&opts.game_dir)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = cmd.spawn()?;
        progress(Progress::new(Stage::Starting, 0, 0));

        if let Some(out) = child.stdout.take() {
            tokio::spawn(pump(out, LogStream::Stdout, on_log.clone()));
        }
        if let Some(err) = child.stderr.take() {
            tokio::spawn(pump(err, LogStream::Stderr, on_log));
        }
        Ok(Game { pid: child.id(), child, mod_changes: Default::default() })
    }

    fn build_args(&self, p: &Prepared, opts: &LaunchOptions, game_assets: &std::path::Path) -> Vec<String> {
        let sep = if cfg!(windows) { ";" } else { ":" };
        let classpath = p
            .classpath
            .iter()
            .map(|c| c.to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join(sep);
        let (width, height) = opts.resolution.unwrap_or((854, 480));
        let acc = &opts.account;
        let path = |p: &std::path::Path| p.to_string_lossy().into_owned();

        let vars: HashMap<&str, String> = HashMap::from([
            ("auth_player_name", acc.name.clone()),
            ("auth_uuid", acc.uuid.clone()),
            ("auth_access_token", acc.access_token.clone()),
            ("auth_session", acc.access_token.clone()),
            ("auth_xuid", acc.xuid.clone().unwrap_or_else(|| "0".into())),
            ("clientid", "0".into()),
            ("user_type", acc.user_type().into()),
            ("user_properties", "{}".into()),
            ("profile_name", acc.name.clone()),
            ("version_name", p.version.id.clone()),
            ("version_type", "Hearth".into()),
            ("game_directory", path(&opts.game_dir)),
            ("assets_root", path(&self.paths.assets_dir())),
            ("game_assets", path(game_assets)),
            ("assets_index_name", p.assets_index_id.clone()),
            ("natives_directory", path(&p.natives_dir)),
            ("library_directory", path(&self.paths.libraries_dir())),
            ("classpath_separator", sep.into()),
            ("classpath", classpath),
            ("launcher_name", LAUNCHER_NAME.into()),
            ("launcher_version", env!("CARGO_PKG_VERSION").into()),
            ("resolution_width", width.to_string()),
            ("resolution_height", height.to_string()),
            ("quickPlayMultiplayer", opts.server.as_ref().map(ServerAddr::to_string).unwrap_or_default()),
        ]);
        let fill = |s: &str| -> String {
            let mut out = s.to_string();
            // Быстрый выход для аргументов без подстановок.
            if out.contains("${") {
                for (k, v) in &vars {
                    out = out.replace(&format!("${{{k}}}"), v);
                }
            }
            out
        };
        let features = Features {
            custom_resolution: opts.resolution.is_some(),
            quick_play_multiplayer: opts.server.is_some(),
        };
        let expand = |list: &[Argument]| -> Vec<String> {
            let mut out = Vec::new();
            for arg in list {
                match arg {
                    Argument::Plain(s) => out.push(fill(s)),
                    Argument::Conditional { rules: r, value } => {
                        if rules::allowed(Some(r), &features) {
                            out.extend(value.values().into_iter().map(fill));
                        }
                    }
                }
            }
            out
        };

        let mut args = vec![
            format!("-Xmx{}M", opts.memory_mb),
            format!("-Xms{}M", opts.memory_mb.min(512)),
            // Логи игры в UTF-8, иначе русские буквы в консоли превратятся в «кракозябры».
            "-Dstdout.encoding=UTF-8".to_string(),
            "-Dstderr.encoding=UTF-8".to_string(),
            "-Dsun.stdout.encoding=UTF-8".to_string(),
            "-Dsun.stderr.encoding=UTF-8".to_string(),
        ];
        args.extend(java::default_jvm_flags());
        args.extend(opts.jvm_args.iter().cloned());

        match p.version.arguments.as_ref().filter(|a| !a.jvm.is_empty()) {
            Some(a) => args.extend(expand(&a.jvm)),
            None => {
                // До 1.13 JSON не содержит аргументов JVM, их добавлял сам лаунчер.
                if cfg!(windows) {
                    args.push(
                        "-XX:HeapDumpPath=MojangTricksIntelDriversForPerformance_javaw.exe_minecraft.exe.heapdump"
                            .into(),
                    );
                }
                args.push(fill("-Djava.library.path=${natives_directory}"));
                args.push("-cp".into());
                args.push(fill("${classpath}"));
            }
        }
        if cfg!(target_os = "macos") {
            let extra = mac_jvm_args(&args, &p.version, p.dock_icon.as_deref());
            args.extend(extra);
        }
        if let Some(log) = &p.logging_arg {
            args.push(log.clone());
        }
        args.push(p.version.main_class.clone().unwrap_or_else(|| "net.minecraft.client.main.Main".into()));

        match (&p.version.arguments, &p.version.minecraft_arguments) {
            (_, Some(legacy)) => args.extend(legacy.split_whitespace().map(fill)),
            (Some(a), None) => args.extend(expand(&a.game)),
            (None, None) => {}
        }
        if opts.resolution.is_some() && p.version.minecraft_arguments.is_some() {
            args.extend(["--width".into(), width.to_string(), "--height".into(), height.to_string()]);
        }
        if let Some(server) = &opts.server {
            args.extend(legacy_server_args(&p.version, server));
        }
        args
    }
}

/// Флаги JVM для macOS, которых может не быть в JSON версии.
fn mac_jvm_args(existing: &[String], version: &VersionJson, dock_icon: Option<&std::path::Path>) -> Vec<String> {
    let has = |prefix: &str| existing.iter().any(|a| a.starts_with(prefix));
    let mut out = Vec::new();
    // GLFW (LWJGL 3) открывает окно только из главного потока, иначе игра падает сразу
    // при запуске. Mojang кладёт флаг в JSON с 1.13, но у собранных вручную JSON его
    // может не быть. LWJGL 2 (до 1.13), наоборот, с этим флагом зависает.
    if uses_lwjgl3(version) && !has("-XstartOnFirstThread") {
        out.push("-XstartOnFirstThread".into());
    }
    // Как у официального лаунчера: в Dock «Minecraft» с иконкой, а не «java».
    if !has("-Xdock:name") {
        out.push("-Xdock:name=Minecraft".into());
    }
    if let Some(icon) = dock_icon.filter(|_| !has("-Xdock:icon")) {
        out.push(format!("-Xdock:icon={}", icon.to_string_lossy()));
    }
    out
}

/// До 1.20 игра понимает только `--server` и `--port`. С 1.20 их заменил
/// `--quickPlayMultiplayer`: он есть в JSON версии и подставляется вместе с
/// остальными аргументами.
fn legacy_server_args(version: &VersionJson, server: &ServerAddr) -> Vec<String> {
    let quick_play = version.arguments.as_ref().is_some_and(|a| {
        a.game.iter().any(|arg| match arg {
            Argument::Plain(s) => s == "--quickPlayMultiplayer",
            Argument::Conditional { value, .. } => value.values().iter().any(|v| *v == "--quickPlayMultiplayer"),
        })
    });
    if quick_play {
        return Vec::new();
    }
    let port = server.port().unwrap_or(DEFAULT_PORT);
    // Скобки у IPv6 нужны только рядом с портом.
    let host = server.host().trim_start_matches('[').trim_end_matches(']');
    vec!["--server".into(), host.into(), "--port".into(), port.to_string()]
}

fn uses_lwjgl3(version: &VersionJson) -> bool {
    version.libraries.iter().any(|l| l.name.starts_with("org.lwjgl:lwjgl:3."))
}

async fn pump(reader: impl AsyncRead + Unpin, stream: LogStream, on_log: LogFn) {
    let mut reader = BufReader::new(reader);
    let mut buf = Vec::new();
    loop {
        buf.clear();
        match reader.read_until(b'\n', &mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(_) => {
                let text = String::from_utf8_lossy(&buf).trim_end_matches(['\r', '\n']).to_string();
                on_log(LogLine { stream, text });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn version(libs: &[&str], jvm: &[&str]) -> VersionJson {
        let libraries: Vec<_> = libs.iter().map(|n| serde_json::json!({"name": n})).collect();
        serde_json::from_value(serde_json::json!({
            "id": "test",
            "mainClass": "net.minecraft.client.main.Main",
            "arguments": {"game": [], "jvm": jvm},
            "libraries": libraries,
        }))
        .unwrap()
    }

    #[test]
    fn mac_adds_first_thread_for_lwjgl3() {
        let v = version(&["org.lwjgl:lwjgl:3.3.1", "org.lwjgl:lwjgl:3.3.1:natives-macos-arm64"], &[]);
        let icon = std::path::Path::new("/a/objects/99/99ab");
        let extra = mac_jvm_args(&["-Xmx2G".into()], &v, Some(icon));
        assert_eq!(extra, ["-XstartOnFirstThread", "-Xdock:name=Minecraft", "-Xdock:icon=/a/objects/99/99ab"]);
    }

    #[test]
    fn mac_does_not_duplicate_flags_from_json() {
        let v = version(&["org.lwjgl:lwjgl:3.3.3"], &["-XstartOnFirstThread"]);
        let existing = vec!["-XstartOnFirstThread".to_string(), "-Xdock:name=Fabric".to_string()];
        assert!(mac_jvm_args(&existing, &v, None).is_empty());
    }

    #[test]
    fn server_args_depend_on_version() {
        let server = ServerAddr::parse("mc.example.org:25570").unwrap();
        let old = version(&[], &[]);
        assert_eq!(legacy_server_args(&old, &server), ["--server", "mc.example.org", "--port", "25570"]);
        let new: VersionJson = serde_json::from_value(serde_json::json!({
            "id": "new",
            "arguments": {"jvm": [], "game": [{
                "rules": [{"action": "allow", "features": {"is_quick_play_multiplayer": true}}],
                "value": ["--quickPlayMultiplayer", "${quickPlayMultiplayer}"]
            }]},
            "libraries": [],
        }))
        .unwrap();
        assert!(legacy_server_args(&new, &server).is_empty());
    }

    #[test]
    fn mac_skips_first_thread_for_lwjgl2() {
        let v = version(&["org.lwjgl.lwjgl:lwjgl:2.9.4-nightly-20150209"], &[]);
        assert_eq!(mac_jvm_args(&[], &v, None), ["-Xdock:name=Minecraft"]);
    }
}

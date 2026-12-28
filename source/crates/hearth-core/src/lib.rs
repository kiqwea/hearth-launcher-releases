//! Ядро Hearth Launcher.
//!
//! Не знает ничего об интерфейсе: его используют и приложение Tauri, и
//! консольный пример `examples/play.rs` для проверки.

pub mod account;
pub mod backups;
pub mod cleanup;
mod compat;
pub mod elyby;
pub mod friends;
pub mod crash;
pub mod error;
mod fsx;
pub mod install;
pub mod instances;
pub mod java;
pub mod launch;
pub mod loaders;
pub mod meta;
pub mod modpacks;
pub mod modrinth;
pub mod mods;
pub mod net;
pub mod options;
pub mod paths;
pub mod rules;
pub mod server;
pub mod share;

pub use account::{Account, AccountKind};
pub use backups::WorldBackup;
pub use cleanup::{CleanupReport, DiskUsage};
pub use elyby::ElySession;
pub use friends::{Activity, Friends, FriendsEvent};
pub use crash::Culprit;
pub use error::{Error, Result};
pub use install::{Prepared, Progress, Stage};
pub use instances::{Instance, ModChanges, Retarget};
pub use launch::{Game, LaunchOptions, LogFn, LogLine, LogStream};
pub use loaders::Loader;
pub use modpacks::{PackInfo, PackUpdate};
pub use mods::{ContentKind, InstallReport, InstalledMod, ModHit, ModSearch, ModUpdate, UpdateReport, UpdateUndo};
pub use paths::Paths;
pub use server::{ServerAddr, ServerEvent};
pub use share::{CodeInfo, ShareCode};

use java::JavaManager;
use net::Http;

/// Точка входа: всё, что нужно для установки и запуска версий.
pub struct Launcher {
    paths: Paths,
    http: Http,
    java: JavaManager,
    /// Очередь на изменение `hearth.json` ([`Launcher::edit_instance`]).
    instance_lock: tokio::sync::Mutex<()>,
    /// Очередь на изменение модов: две установки сразу портили бы общий список.
    content_lock: tokio::sync::Mutex<()>,
}

impl Launcher {
    pub fn new(paths: Paths) -> Result<Self> {
        let http = Http::new(paths.cache_dir())?;
        let java = JavaManager::new(paths.java_dir(), &paths.cache_dir(), http.clone());
        Ok(Self { paths, http, java, instance_lock: Default::default(), content_lock: Default::default() })
    }

    pub fn paths(&self) -> &Paths {
        &self.paths
    }

    pub fn http(&self) -> &Http {
        &self.http
    }
}

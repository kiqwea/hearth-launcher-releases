//! Сборки: версия игры + загрузчик + свои моды, миры и настройки.
//!
//! Каждая сборка живёт в `instances\<id>\`: это одновременно папка игры
//! (saves, mods, options.txt) и место для `hearth.json` с её настройками.

use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::fsx;
use crate::install::{Progress, ProgressFn, Stage};
use crate::launch::{Game, LaunchOptions, LogFn};
use crate::loaders::Loader;
use crate::server::ServerAddr;
use crate::{Account, Launcher};

const META_FILE: &str = "hearth.json";

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Instance {
    pub id: String,
    pub name: String,
    pub game_version: String,
    #[serde(default)]
    pub loader: Loader,
    /// Точная версия загрузчика (так требует модпак); `None` — последняя стабильная.
    /// Сбрасывается, если в сборке сменили версию игры или загрузчик.
    #[serde(default)]
    pub loader_version: Option<String>,
    /// Модпак, из которого сделана сборка (название для подписи).
    #[serde(default)]
    pub modpack: Option<String>,
    /// Модпак из каталога Modrinth: id проекта (по нему ищем обновления).
    #[serde(default)]
    pub modpack_project: Option<String>,
    /// Установленная версия модпака: id на Modrinth и номер для подписи.
    #[serde(default)]
    pub modpack_version: Option<String>,
    #[serde(default)]
    pub modpack_version_name: Option<String>,
    /// Sodium + Iris (только для Fabric и NeoForge).
    #[serde(default)]
    pub optimization: bool,
    /// Своя память для сборки; `None` — «Авто», подбирает лаунчер.
    #[serde(default)]
    pub memory_mb: Option<u32>,
    /// Разрешение на полном экране и размер окна, если игрок перешёл в окно;
    /// `None` — как решит игра (на полном экране — как у монитора).
    #[serde(default)]
    pub resolution: Option<[u32; 2]>,
    /// Полный экран уже включили при первом запуске этим лаунчером: дальше
    /// режим экрана решает игрок в самой игре (F11 или настройки видео).
    #[serde(default)]
    pub screen_mode_set: bool,
    #[serde(default)]
    pub created_at: u64,
    #[serde(default)]
    pub last_played: Option<u64>,
    /// Что уже поставлено: если версия и загрузчик не менялись, повторно не ставим.
    #[serde(default)]
    pub installed: Option<InstalledVersion>,
    /// Модпак или сборка по коду ещё скачиваются.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub installing: bool,
    /// Моды остались от другой версии игры или загрузчика: перед запуском их надо
    /// заменить. Записано на диске, поэтому обрыв посередине не забывается.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retarget: Option<Retarget>,
}

/// Какие моды подбирать заново.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Retarget {
    All,
    /// Только добавленные игроком: свои модпак уже обновил сам.
    Own,
}

impl Instance {
    /// Меняет игру и загрузчик. Если сборку ещё не запускали, запоминает, под что
    /// в ней моды: иначе перед запуском их было бы не с чем сравнить.
    pub fn switch_to(&mut self, game_version: String, loader: Loader) {
        if self.game_version == game_version && self.loader == loader {
            return;
        }
        if self.installed.is_none() {
            self.installed = Some(InstalledVersion {
                game_version: self.game_version.clone(),
                loader: self.loader,
                version_id: String::new(),
            });
        }
        // Точная версия загрузчика из модпака больше не подходит.
        self.loader_version = None;
        self.game_version = game_version;
        self.loader = loader;
    }
}

/// Что лаунчер поменял в модах перед запуском (для сообщений игроку).
#[derive(Serialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct ModChanges {
    /// Подобрана другая версия.
    pub fixed: Vec<String>,
    /// Выключены: для этой версии игры их нет.
    pub disabled: Vec<String>,
}

/// id сборки — имя одной папки внутри `instances`, а не путь.
fn check_id(id: &str) -> Result<()> {
    if id.is_empty() || id.contains(['/', '\\', ':']) || id.ends_with(['.', ' ']) {
        return Err(Error::InvalidInput(format!("Некорректный id сборки: {id}")));
    }
    Ok(())
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct InstalledVersion {
    pub game_version: String,
    pub loader: Loader,
    pub version_id: String,
}

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Имя папки из названия: латиница, цифры и дефисы (Java и старый Forge
/// не всегда дружат с кириллицей в путях).
fn slug(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars().flat_map(char::to_lowercase) {
        if c.is_ascii_alphanumeric() || (c == '.' && !out.ends_with('.')) {
            out.push(c);
        } else if c != '.' && !out.ends_with('-') {
            out.push('-');
        }
    }
    // Длинное имя папки не влезло бы в путь Windows (260 знаков на всё).
    let out: String = out.trim_matches(['-', '.']).chars().take(48).collect();
    let out = out.trim_matches(['-', '.']).to_string();
    match out.as_str() {
        "" => "build".to_string(),
        name if reserved_name(name) => format!("build-{name}"),
        _ => out,
    }
}

/// Имена устройств Windows: файл или папку так назвать нельзя, даже с расширением.
pub(crate) fn reserved_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name).trim_end().to_ascii_lowercase();
    matches!(stem.as_str(), "con" | "prn" | "aux" | "nul")
        || (stem.len() == 4 && (stem.starts_with("com") || stem.starts_with("lpt")) && stem.ends_with(|c: char| c.is_ascii_digit()))
}

/// Записывает `hearth.json` в папку сборки (для кода внутри `spawn_blocking`).
pub(crate) fn save_instance_sync(dir: &std::path::Path, inst: &Instance) -> std::io::Result<()> {
    fsx::write_atomic_sync(&dir.join(META_FILE), &serde_json::to_vec_pretty(inst).expect("instance serializes"))
}

impl Launcher {
    pub fn instance_dir(&self, id: &str) -> PathBuf {
        self.paths.instances_dir().join(id)
    }

    pub fn mods_dir(&self, id: &str) -> PathBuf {
        self.instance_dir(id).join("mods")
    }

    /// Все сборки: новые сверху. Порядок, выбранный перетаскиванием, хранит интерфейс.
    pub async fn instances(&self) -> Result<Vec<Instance>> {
        let dir = self.paths.instances_dir();
        let mut list = Vec::new();
        let mut entries = match tokio::fs::read_dir(&dir).await {
            Ok(e) => e,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(list),
            // Не «сборок нет», а «не прочитали»: иначе очистка удалила бы их файлы.
            Err(e) => return Err(e.into()),
        };
        while let Some(entry) = entries.next_entry().await? {
            let path = entry.path().join(META_FILE);
            let Ok(text) = tokio::fs::read_to_string(&path).await else { continue };
            match serde_json::from_str::<Instance>(&text) {
                Ok(mut inst) => {
                    // Папку могли переименовать руками: id — это имя папки.
                    inst.id = entry.file_name().to_string_lossy().into_owned();
                    list.push(inst);
                }
                Err(e) => tracing::warn!("Не удалось прочитать {}: {e}", path.display()),
            }
        }
        list.sort_by(|a, b| b.created_at.cmp(&a.created_at).then_with(|| a.id.cmp(&b.id)));
        Ok(list)
    }

    pub async fn instance(&self, id: &str) -> Result<Instance> {
        check_id(id)?;
        let text = tokio::fs::read_to_string(self.instance_dir(id).join(META_FILE))
            .await
            .map_err(|_| Error::other(format!("Сборка «{id}» не найдена")))?;
        let mut inst: Instance = serde_json::from_str(&text).map_err(|e| Error::Parse {
            service: format!("сборки {id}"),
            message: e.to_string(),
        })?;
        inst.id = id.to_string();
        Ok(inst)
    }

    pub async fn create_instance(&self, name: &str, game_version: &str, loader: Loader) -> Result<Instance> {
        let name = name.trim();
        let name = if name.is_empty() {
            format!("{game_version} · {}", loader.title())
        } else {
            name.to_string()
        };
        let base = slug(&name);
        let mut id = base.clone();
        let mut n = 2;
        while self.instance_dir(&id).exists() {
            id = format!("{base}-{n}");
            n += 1;
        }
        let inst = Instance {
            id,
            name,
            game_version: game_version.to_string(),
            loader,
            loader_version: None,
            modpack: None,
            modpack_project: None,
            modpack_version: None,
            modpack_version_name: None,
            optimization: loader.supports_optimization(),
            memory_mb: None,
            resolution: None,
            screen_mode_set: false,
            created_at: now(),
            last_played: None,
            installed: None,
            installing: false,
            retarget: None,
        };
        self.save_instance(&inst).await?;
        Ok(inst)
    }

    /// Переносит в сборку `to` настройки игры и список серверов из сборки,
    /// в которую играли последней (если у неё они есть). Своё у `to` не трогает.
    pub async fn carry_settings_into(&self, to: &str) -> Result<Vec<&'static str>> {
        let source = self
            .instances()
            .await?
            .into_iter()
            .filter(|i| i.id != to && i.last_played.is_some())
            .filter(|i| self.instance_dir(&i.id).join("options.txt").is_file())
            .max_by_key(|i| i.last_played);
        match source {
            Some(src) => {
                let copied = crate::options::carry_over(&self.instance_dir(&src.id), &self.instance_dir(to)).await?;
                if !copied.is_empty() {
                    tracing::info!("Настройки из «{}» перенесены в {to}: {copied:?}", src.name);
                }
                Ok(copied)
            }
            None => Ok(Vec::new()),
        }
    }

    /// Убирает сборку (папку с мирами, модами и настройками) в корзину:
    /// если удалили по ошибке, миры можно вернуть.
    pub async fn delete_instance(&self, id: &str) -> Result<()> {
        check_id(id)?;
        let dir = self.instance_dir(id);
        if !dir.join(META_FILE).is_file() {
            return Err(Error::other(format!("Сборка «{id}» не найдена")));
        }
        // Мод, который ещё ставится, создал бы папку сборки заново.
        let _guard = self.content_lock.lock().await;
        tokio::task::spawn_blocking(move || recycle_dir(&dir)).await?
    }

    pub async fn save_instance(&self, inst: &Instance) -> Result<()> {
        let json = serde_json::to_vec_pretty(inst).expect("instance serializes");
        fsx::write_atomic(&self.instance_dir(&inst.id).join(META_FILE), &json).await?;
        Ok(())
    }

    /// Меняет сборку на диске: перечитывает, правит и сохраняет. Так запуск,
    /// который длится минуты, не затирает то, что игрок поменял тем временем.
    pub async fn edit_instance(&self, id: &str, edit: impl FnOnce(&mut Instance)) -> Result<Instance> {
        let _guard = self.instance_lock.lock().await;
        let mut inst = self.instance(id).await?;
        edit(&mut inst);
        self.save_instance(&inst).await?;
        Ok(inst)
    }

    /// Ставит всё нужное сборке (игру, загрузчик, оптимизацию). Возвращает id
    /// версии и что пришлось поменять в модах.
    pub async fn prepare_instance(
        &self,
        inst: &mut Instance,
        progress: ProgressFn<'_>,
    ) -> Result<(String, ModChanges)> {
        let mut changes = ModChanges::default();
        let wanted = |i: &InstalledVersion| i.game_version == inst.game_version && i.loader == inst.loader;
        let mut version_id = match &inst.installed {
            Some(done) if inst.retarget.is_none() && wanted(done) && self.version_ready(&done.version_id) => {
                done.version_id.clone()
            }
            _ => {
                // Доставляем ту же версию загрузчика, что уже стояла.
                let exact = crate::share::loader_version(inst);
                let id = self.install_loader(&inst.game_version, inst.loader, exact.as_deref(), progress).await?;
                // Версию или загрузчик сменили: моды от старой версии игру уронят.
                // Если пропали только файлы игры, моды не трогаем.
                if inst.installed.as_ref().is_some_and(|i| !wanted(i)) {
                    inst.retarget = Some(Retarget::All);
                }
                if let Some(which) = inst.retarget {
                    progress(Progress::new(Stage::Mods, 0, 0));
                    // Сначала отметка: если прервут, а игрок вернёт прежнюю версию,
                    // моды окажутся вперемешку, и подбирать их придётся снова.
                    self.edit_instance(&inst.id, |i| i.retarget = Some(which)).await?;
                    changes.disabled = self.retarget_mods(inst, which).await?;
                    if !changes.disabled.is_empty() {
                        tracing::warn!("Выключены моды без версии под {}: {:?}", inst.game_version, changes.disabled);
                    }
                    inst.retarget = None;
                }
                inst.installed = Some(InstalledVersion {
                    game_version: inst.game_version.clone(),
                    loader: inst.loader,
                    version_id: id.clone(),
                });
                let installed = inst.installed.clone();
                self.edit_instance(&inst.id, |i| {
                    i.installed = installed;
                    i.retarget = None;
                })
                .await?;
                id
            }
        };
        // В сборке из модпака Sodium/Iris — часть сборки: их не добавляем.
        // Выключенная «Оптимизация» здесь ничего не трогает: игрок может держать
        // Sodium в своей сборке сам. Моды выключаются в момент щелчка переключателя.
        if inst.modpack.is_none() && inst.optimization && inst.loader.supports_optimization() {
            self.ensure_optimization(inst, progress).await?;
        }
        if let Some(id) = self.refresh_fabric(inst, progress).await {
            version_id = id;
        }
        // Несовместимые версии модов загрузчик не простит: подбираем подходящие
        // до запуска. Без сети просто пропускаем.
        if inst.loader != Loader::Vanilla {
            match self.reconcile_mods(inst).await {
                Ok(fixed) => changes.fixed = fixed,
                Err(e) => tracing::warn!("Не удалось сверить версии модов: {e}"),
            }
        }
        Ok((version_id, changes))
    }

    /// Новый мод может требовать Fabric Loader новее того, что поставили вместе со
    /// сборкой. Тогда ставим последний (если версию не задал модпак).
    async fn refresh_fabric(&self, inst: &mut Instance, progress: ProgressFn<'_>) -> Option<String> {
        if inst.loader != Loader::Fabric || inst.loader_version.is_some() || self.mods_checked(inst).await {
            return None;
        }
        let have = crate::share::loader_version(inst)?;
        if !self.needs_newer_fabric(inst, &have).await {
            return None;
        }
        let latest = self.latest_fabric(&inst.game_version).await.ok().filter(|v| *v != have)?;
        let id = self.install_loader(&inst.game_version, inst.loader, Some(&latest), progress).await.ok()?;
        tracing::info!("Fabric Loader {have} → {latest}: этого требуют моды");
        let installed =
            Some(InstalledVersion { game_version: inst.game_version.clone(), loader: inst.loader, version_id: id.clone() });
        inst.installed = installed.clone();
        self.edit_instance(&inst.id, |i| i.installed = installed).await.ok()?;
        Some(id)
    }

    /// Записывает, что в сборку играли. Отдельно от запуска: пока он сохранял бы
    /// это сам, его ещё можно отменить, и лаунчер забыл бы об уже идущей игре.
    pub async fn mark_played(&self, id: &str) {
        let played = Some(now());
        let saved = self
            .edit_instance(id, |i| {
                i.last_played = played;
                i.screen_mode_set = true;
            })
            .await;
        if let Err(e) = saved {
            tracing::warn!("Не удалось сохранить сборку {id}: {e}");
        }
    }

    /// Убирает сборки, установку которых оборвало закрытие лаунчера. Вызывать
    /// при старте, пока ничего не ставится.
    pub async fn remove_incomplete(&self) {
        for inst in self.instances().await.unwrap_or_default().into_iter().filter(|i| i.installing) {
            tracing::info!("Убираю недокачанную сборку «{}»", inst.name);
            let _ = tokio::fs::remove_dir_all(self.instance_dir(&inst.id)).await;
        }
        for inst in self.instances().await.unwrap_or_default() {
            crate::backups::rescue_saves(&self.instance_dir(&inst.id));
        }
    }

    /// Готовит сборку и запускает игру. `language` (например `ru_ru`) ставится
    /// игре только при первом запуске сборки, дальше игрок меняет его сам.
    pub async fn launch_instance(
        &self,
        inst: &mut Instance,
        account: Account,
        memory_mb: u32,
        language: Option<&str>,
        server: Option<ServerAddr>,
        progress: ProgressFn<'_>,
        on_log: LogFn,
    ) -> Result<Game> {
        let (version_id, mod_changes) = self.prepare_instance(inst, progress).await?;
        let game_dir = self.instance_dir(&inst.id);
        // Полный экран — только при первом запуске (и один раз у сборок прежних
        // версий лаунчера), дальше игрок переключает его в игре, и это остаётся.
        // Разрешение — каждый раз: его выбирают в лаунчере.
        let lang = language.map(|l| lang_code(&inst.game_version, l));
        crate::options::sync(
            &game_dir.join("options.txt"),
            &crate::options::GameOptions {
                game_version: &inst.game_version,
                language: lang.as_deref(),
                fullscreen: (!inst.screen_mode_set).then_some(true),
                resolution: inst.resolution.map(|[w, h]| (w, h)),
                skip_onboarding: server.is_some(),
            },
        )
        .await?;
        inst.screen_mode_set = true;
        // Аккаунт Ely.by: игра идёт через authlib-injector (скин, вход на серверы Ely.by).
        let jvm_args = if account.kind == crate::account::AccountKind::ElyBy {
            self.ely_jvm_args().await?
        } else {
            Vec::new()
        };
        let opts = LaunchOptions {
            version_id,
            game_dir,
            account,
            memory_mb,
            jvm_args,
            resolution: inst.resolution.map(|[w, h]| (w, h)),
            server,
        };
        let mut game = self.launch(&opts, progress, on_log).await?;
        game.mod_changes = mod_changes;
        inst.last_played = Some(now());
        Ok(game)
    }
}

/// Папка целиком (одним элементом) в корзину (Windows и macOS) — как «Удалить» в Проводнике,
/// чтобы её можно было восстановить одним щелчком.
#[cfg(windows)]
pub(crate) fn recycle_dir(dir: &std::path::Path) -> Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::UI::Shell::{
        FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, FOF_WANTNUKEWARNING, SHFILEOPSTRUCTW, SHFileOperationW,
    };
    use windows::core::PCWSTR;

    // pFrom — список путей, каждый с нулём на конце, и ещё один ноль в конце списка.
    let mut from: Vec<u16> = dir.as_os_str().encode_wide().collect();
    from.extend([0, 0]);
    let mut op = SHFILEOPSTRUCTW {
        wFunc: FO_DELETE,
        pFrom: PCWSTR(from.as_ptr()),
        // Не помещается в корзину — Windows спросит, а не сотрёт миры молча.
        fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI | FOF_WANTNUKEWARNING).0 as u16,
        ..Default::default()
    };
    let code = unsafe { SHFileOperationW(&mut op) };
    if code != 0 || op.fAnyOperationsAborted.as_bool() || dir.exists() {
        return Err(Error::other(format!("Не удалось переместить сборку в корзину (код {code})")));
    }
    Ok(())
}

#[cfg(target_os = "macos")]
pub(crate) fn recycle_dir(dir: &std::path::Path) -> Result<()> {
    trash::delete(dir).map_err(|e| Error::other(format!("Не удалось переместить сборку в корзину: {e}")))?;
    if dir.exists() {
        return Err(Error::other("Не удалось переместить сборку в корзину"));
    }
    Ok(())
}

#[cfg(not(any(windows, target_os = "macos")))]
pub(crate) fn recycle_dir(dir: &std::path::Path) -> Result<()> {
    std::fs::remove_dir_all(dir)?;
    Ok(())
}

/// До 1.11 коды языков писались с заглавным регионом: `ru_RU`, потом `ru_ru`.
pub fn lang_code(game_version: &str, lang: &str) -> String {
    let parts: Vec<u32> = game_version.split(['.', '-']).map_while(|p| p.parse().ok()).collect();
    // Снапшоты 1.11 начались с 16w32a.
    let snapshot = game_version.split_once('w').and_then(|(y, w)| Some((y.parse::<u32>().ok()?, w.get(..2)?.parse::<u32>().ok()?)));
    let old = matches!(parts.as_slice(), [1, minor, ..] if *minor < 11) || snapshot.is_some_and(|s| s < (16, 32));
    match lang.split_once('_') {
        Some((l, region)) if old => format!("{l}_{}", region.to_uppercase()),
        _ => lang.to_lowercase(),
    }
}

#[cfg(test)]
mod tests {
    use super::{lang_code, slug};

    #[test]
    fn language_codes() {
        assert_eq!(lang_code("1.21.4", "ru_ru"), "ru_ru");
        assert_eq!(lang_code("26.3", "ru_ru"), "ru_ru");
        assert_eq!(lang_code("1.11", "ru_ru"), "ru_ru");
        assert_eq!(lang_code("1.10.2", "ru_ru"), "ru_RU");
        assert_eq!(lang_code("1.7.10", "en_us"), "en_US");
        assert_eq!(lang_code("15w14a", "ru_ru"), "ru_RU");
        assert_eq!(lang_code("24w14a", "ru_RU"), "ru_ru");
    }

    #[tokio::test]
    async fn concurrent_edits_and_incomplete_installs() {
        use crate::{Launcher, Loader, Paths};
        let root = std::env::temp_dir().join(format!("hearth-instances-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let l = Launcher::new(Paths::new(root.clone())).unwrap();
        let a = l.create_instance("a", "1.21.1", Loader::Fabric).await.unwrap();
        let mut b = l.create_instance("b", "1.21.1", Loader::Fabric).await.unwrap();
        b.installing = true;
        l.save_instance(&b).await.unwrap();

        // Игрок меняет память, пока запуск записывает своё: остаётся и то и другое.
        let (x, ()) = tokio::join!(l.edit_instance(&a.id, |i| i.memory_mb = Some(4096)), l.mark_played(&a.id));
        x.unwrap();
        let saved = l.instance(&a.id).await.unwrap();
        assert!(saved.memory_mb == Some(4096) && saved.last_played.is_some() && saved.screen_mode_set);

        l.remove_incomplete().await;
        let left: Vec<String> = l.instances().await.unwrap().into_iter().map(|i| i.id).collect();
        assert_eq!(left, ["a"]);
        for bad in ["../a", "..", ".", "a/../b", "..\\a", ""] {
            assert!(l.instance(bad).await.is_err(), "{bad}");
        }
        // Такие папки создавали прежние версии: они должны открываться.
        let mut dots = l.create_instance("dots", "1.21.1", Loader::Fabric).await.unwrap();
        dots.id = "v1..2".into();
        l.save_instance(&dots).await.unwrap();
        assert!(l.instance("v1..2").await.is_ok());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn slugs() {
        assert_eq!(slug("1.21.4 · Fabric"), "1.21.4-fabric");
        assert_eq!(slug("Моя сборка"), "build");
        assert_eq!(slug("Survival  with friends!"), "survival-with-friends");
        assert_eq!(slug("CON"), "build-con");
        assert_eq!(slug("lpt1.x"), "build-lpt1.x");
        assert_eq!(slug("Console"), "console");
        assert_eq!(slug("Выживание... 2"), "2");
        assert_eq!(slug("v1..2 beta...x"), "v1.2-beta.x");
        assert_eq!(slug(&"a".repeat(300)).len(), 48);
    }
}

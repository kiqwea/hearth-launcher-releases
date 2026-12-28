//! Приложение Tauri: команды для интерфейса поверх `hearth-core`.

mod ely_store;
mod friends_store;
mod hearth_app;
mod settings;

use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use hearth_core::friends::{self, Added, ElyLink, InviteKind, Me, Snapshot, Supabase};
use hearth_core::{
    Activity, Friends,
    Account, CodeInfo, ContentKind, Culprit, Error, Instance, InstallReport, InstalledMod, Launcher, Loader, LogLine, ModChanges, ModSearch, ModUpdate, PackInfo, UpdateReport, UpdateUndo,
    ElySession, PackUpdate, Paths, Progress, ServerAddr, ServerEvent, ShareCode, Stage, WorldBackup,
};
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_opener::OpenerExt;

use settings::Settings;

struct AppState {
    launcher: Arc<Launcher>,
    settings: Mutex<Settings>,
    settings_path: PathBuf,
    total_memory_mb: u32,
    /// Идёт установка или запуск (вторую не начинаем).
    busy: AtomicBool,
    /// Сборка, игра которой сейчас запущена.
    running: Mutex<Option<String>>,
    /// `.mrpack`, с которым открыли лаунчер: интерфейс заберёт его при старте.
    pending_import: Mutex<Option<String>>,
    /// Кнопки «Отменить»: `launch` — подготовка игры, `pack` — установка модпака.
    cancels: Mutex<HashMap<&'static str, Option<tokio::sync::oneshot::Sender<()>>>>,
    /// Идёт установка серверного Hearth.
    hearth_installing: AtomicBool,
    /// Идёт очистка места: запуск и установки ждут её окончания.
    cleaning: AtomicBool,
    /// «Друзья»: аккаунт, список, статусы, приглашения.
    friends: Friends,
    /// Во что сейчас играют (подпись для друзей); `None` — игра не запущена.
    playing: Mutex<Option<String>>,
    /// Сервер, на котором сейчас игра (по её логу).
    server: Mutex<Option<ServerAddr>>,
}

/// Отправляет друзьям текущее состояние. Сервер — только если его разрешено
/// показывать и по этому адресу друг сможет зайти.
fn publish_activity(state: &AppState) {
    let game = state.playing.lock().unwrap().clone();
    let activity = match game {
        None => Activity::Online,
        Some(game) => {
            let server = state.server.lock().unwrap().clone();
            let share = state.settings.lock().unwrap().share_server;
            let server = server.filter(|_| share).and_then(|s| hearth_app::public_address(&s));
            Activity::Playing { game, server }
        }
    };
    state.friends.set_activity(activity);
}

/// Игра зашла на сервер или ушла с него.
fn on_server_event(state: &AppState, event: ServerEvent) {
    let next = match event {
        ServerEvent::Joined(addr) => Some(addr),
        ServerEvent::Left => None,
    };
    {
        let mut server = state.server.lock().unwrap();
        if *server == next {
            return;
        }
        *server = next;
    }
    publish_activity(state);
}

/// Ждёт, пока закончится очистка (обычно секунды): иначе она могла бы убрать
/// файлы, которые как раз скачиваются.
async fn wait_cleanup(state: &AppState) {
    while state.cleaning.load(Ordering::SeqCst) {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

type CmdResult<T> = Result<T, Error>;

/// Выполняет `fut`, пока не нажали «Отменить» с этим `key`. При отмене future
/// бросается: загрузки обрываются, недокачанное остаётся в `*.part` и не
/// считается скачанным.
async fn cancellable<T>(state: &AppState, key: &'static str, fut: impl Future<Output = CmdResult<T>>) -> CmdResult<T> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    {
        let mut cancels = state.cancels.lock().unwrap();
        if cancels.contains_key(key) {
            return Err(Error::InvalidInput("Уже ставится другая сборка: дождитесь её".into()));
        }
        cancels.insert(key, Some(tx));
    }
    // Запись убираем в конце, даже если команду бросили.
    let _forget = Forget(state, key);
    let result = tokio::select! {
        r = fut => r,
        Ok(()) = rx => Err(Error::Cancelled),
    };
    result
}

struct Forget<'a>(&'a AppState, &'static str);

impl Drop for Forget<'_> {
    fn drop(&mut self) {
        self.0.cancels.lock().unwrap().remove(self.1);
    }
}

#[tauri::command]
fn cancel(state: State<'_, AppState>, what: String) {
    let key = if what == "pack" { "pack" } else { "launch" };
    if let Some(tx) = state.cancels.lock().unwrap().get_mut(key).and_then(Option::take) {
        let _ = tx.send(());
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Bootstrap {
    settings: Settings,
    instances: Vec<Instance>,
    total_memory_mb: u32,
    app_version: String,
    hearth: hearth_app::HearthStatus,
    running: Option<String>,
    /// Вход в Ely.by, если есть.
    ely: Option<ElyProfile>,
    /// `macos`, `windows` или `other`: интерфейс прячет то, чего на платформе нет.
    platform: &'static str,
}

/// Чей аккаунт Ely.by (для интерфейса; ключа входа здесь нет).
#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct ElyProfile {
    name: String,
    uuid: String,
}

impl From<&ElySession> for ElyProfile {
    fn from(s: &ElySession) -> Self {
        Self { name: s.name.clone(), uuid: s.uuid.clone() }
    }
}

/// Вход в Ely.by. `code` — код двухфакторной проверки, если Ely.by его попросил
/// (ошибка вида `twoFactor`). Пароль не сохраняется.
#[tauri::command]
async fn ely_login(
    state: State<'_, AppState>,
    login: String,
    password: String,
    code: Option<String>,
) -> CmdResult<ElyProfile> {
    let session = state.launcher.ely_login(&login, &password, code.as_deref()).await?;
    ely_store::save(&session)?;
    // Ник аккаунта сразу в поле ника: с ним игра и пойдёт через Ely.by.
    let mut s = state.settings.lock().unwrap();
    s.nick = session.name.clone();
    let _ = s.save(&state.settings_path);
    Ok(ElyProfile::from(&session))
}

/// Выход из Ely.by: ключ отзывается и удаляется, игра снова «без лицензии».
#[tauri::command]
async fn ely_logout(state: State<'_, AppState>) -> CmdResult<()> {
    if let Some(session) = ely_store::load() {
        state.launcher.ely_logout(&session).await;
    }
    ely_store::clear();
    Ok(())
}

// ───────────── «Друзья» ─────────────
// Изменения приходят событием `friends` (см. `hearth_core::FriendsEvent`, поле `type`).

/// Всё, что известно сейчас: вошли ли, профиль, друзья и заявки, приглашения.
#[tauri::command]
async fn friends_state(state: State<'_, AppState>) -> CmdResult<Snapshot> {
    Ok(state.friends.snapshot().await)
}

/// Перечитать всё из базы.
#[tauri::command]
async fn friends_refresh(state: State<'_, AppState>) -> CmdResult<Snapshot> {
    state.friends.refresh().await
}

/// Завести аккаунт без пароля. Имя по умолчанию — ник из настроек.
#[tauri::command]
async fn friends_sign_in(state: State<'_, AppState>, name: Option<String>) -> CmdResult<Me> {
    let name = name.filter(|n| !n.trim().is_empty()).unwrap_or_else(|| state.settings.lock().unwrap().nick.clone());
    state.friends.sign_in(&name).await
}

#[tauri::command]
async fn friends_set_name(state: State<'_, AppState>, name: String) -> CmdResult<Me> {
    state.friends.set_name(&name).await
}

/// Заявка по коду друга.
#[tauri::command]
async fn friends_add(state: State<'_, AppState>, code: String) -> CmdResult<Added> {
    state.friends.add_friend(&code).await
}

#[tauri::command]
async fn friends_accept(state: State<'_, AppState>, user_id: String) -> CmdResult<()> {
    state.friends.accept_friend(&user_id).await
}

/// Отклонить заявку, отозвать свою или удалить из друзей.
#[tauri::command]
async fn friends_remove(state: State<'_, AppState>, user_id: String) -> CmdResult<()> {
    state.friends.remove_friend(&user_id).await
}

/// Пригласить друга: `pack` с кодом сборки или `server` с адресом. Возвращает id приглашения.
#[tauri::command]
async fn friends_send_invite(
    state: State<'_, AppState>,
    to: String,
    kind: InviteKind,
    pack_code: Option<String>,
    server: Option<String>,
) -> CmdResult<String> {
    state.friends.send_invite(&to, kind, pack_code.as_deref(), server.as_deref()).await
}

#[tauri::command]
async fn friends_answer_invite(state: State<'_, AppState>, invite_id: String, accept: bool) -> CmdResult<()> {
    state.friends.answer_invite(&invite_id, accept).await
}

#[tauri::command]
async fn friends_cancel_invite(state: State<'_, AppState>, invite_id: String) -> CmdResult<()> {
    state.friends.cancel_invite(&invite_id).await
}

/// Удалить аккаунт «Друзей» навсегда (код друга пропадёт, друзья — тоже).
#[tauri::command]
async fn friends_delete_account(state: State<'_, AppState>) -> CmdResult<()> {
    state.friends.delete_account().await
}

/// Привязать вход Ely.by к аккаунту «Друзей» (по нему аккаунт восстанавливается на
/// другом компьютере). `elsewhere` — Ely.by уже привязан к другому аккаунту, можно
/// `friends_restore_ely`.
#[tauri::command]
async fn friends_link_ely(state: State<'_, AppState>) -> CmdResult<ElyLink> {
    let session = ely_store::load().ok_or_else(|| Error::InvalidInput("Сначала войдите в Ely.by".into()))?;
    let session = ely_fresh(&state, session).await?;
    let launcher = &state.launcher;
    let s = &session;
    let r = state.friends.link_ely(&session.name, |sid| async move { launcher.ely_join(s, &sid).await }).await;
    if matches!(r, Err(Error::LoginExpired)) {
        ely_store::clear();
    }
    r
}

/// Перенести на этот компьютер аккаунт, к которому привязан Ely.by (после `elsewhere`).
#[tauri::command]
async fn friends_restore_ely(state: State<'_, AppState>) -> CmdResult<Me> {
    state.friends.restore_ely().await
}

#[tauri::command]
async fn friends_unlink_ely(state: State<'_, AppState>) -> CmdResult<Me> {
    state.friends.unlink_ely().await
}

/// Вход Ely.by с действующим ключом (продлевает и сохраняет; устаревший забывает).
async fn ely_fresh(state: &AppState, session: ElySession) -> CmdResult<ElySession> {
    match state.launcher.ely_ready(&session).await {
        Ok(next) => {
            if next.access_token != session.access_token {
                ely_store::save(&next)?;
            }
            Ok(next)
        }
        Err(Error::LoginExpired) => {
            ely_store::clear();
            Err(Error::LoginExpired)
        }
        Err(e) => Err(e),
    }
}

#[tauri::command]
async fn bootstrap(app: AppHandle, state: State<'_, AppState>) -> CmdResult<Bootstrap> {
    let instances = state.launcher.instances().await?;
    Ok(Bootstrap {
        settings: state.settings.lock().unwrap().clone(),
        instances,
        total_memory_mb: state.total_memory_mb,
        app_version: app.package_info().version.to_string(),
        hearth: hearth_app::status(),
        running: state.running.lock().unwrap().clone(),
        ely: ely_store::load().as_ref().map(ElyProfile::from),
        platform: if cfg!(target_os = "macos") {
            "macos"
        } else if cfg!(windows) {
            "windows"
        } else {
            "other"
        },
    })
}

#[tauri::command]
fn save_settings(state: State<'_, AppState>, settings: Settings) -> CmdResult<()> {
    // Сначала память, потом диск, и всё под одним замком: запуск игры пишет тот же
    // файл, а скрыть сервер надо, даже если записать не вышло.
    let (privacy_changed, saved) = {
        let mut current = state.settings.lock().unwrap();
        let changed = current.share_server != settings.share_server;
        *current = settings;
        (changed, current.save(&state.settings_path))
    };
    // Выключили показ сервера во время игры: друзья должны увидеть это сразу.
    if privacy_changed {
        publish_activity(&state);
    }
    Ok(saved?)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct VersionItem {
    id: String,
    kind: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct VersionList {
    latest_release: String,
    versions: Vec<VersionItem>,
}

/// Версии Mojang, для которых есть выбранный загрузчик.
#[tauri::command]
async fn list_versions(state: State<'_, AppState>, snapshots: bool, loader: Loader) -> CmdResult<VersionList> {
    let manifest = state.launcher.manifest().await?;
    let supported = state.launcher.loader_game_versions(loader).await?;
    let versions = manifest
        .versions
        .into_iter()
        .filter(|v| v.kind == "release" || (snapshots && v.kind == "snapshot"))
        .filter(|v| supported.as_ref().is_none_or(|s| s.contains(&v.id)))
        // На Mac с процессором Apple старые версии не запускаются: не показываем их.
        .filter(|v| hearth_core::meta::playable_on(v, hearth_core::meta::MAC_ARM))
        .map(|v| VersionItem { id: v.id, kind: v.kind })
        .collect();
    Ok(VersionList { latest_release: manifest.latest.release, versions })
}

#[tauri::command]
async fn create_instance(
    state: State<'_, AppState>,
    name: String,
    game_version: String,
    loader: Loader,
) -> CmdResult<Instance> {
    let inst = state.launcher.create_instance(&name, &game_version, loader).await?;
    carry_settings(&state, &inst.id).await;
    Ok(inst)
}

/// Сохраняет изменённую сборку (версию, загрузчик, оптимизацию, память, имя).
#[tauri::command]
async fn update_instance(state: State<'_, AppState>, instance: Instance) -> CmdResult<Instance> {
    let before = state.launcher.instance(&instance.id).await?;
    let optimization = instance.optimization && instance.loader.supports_optimization();
    // Выключатель «Оптимизация» сразу включает/выключает Sodium и Iris в папке модов,
    // чтобы экран «Моды» показывал правду. Скачивание недостающих — при запуске.
    // У сборок из модпаков оптимизацию решает автор сборки. Сначала файлы, потом
    // запись: если файл занят, переключатель останется как был.
    if before.modpack.is_none() && before.optimization != optimization {
        ensure_mods_free(&state, &instance.id)?;
        state.launcher.set_optimization_enabled(&before, optimization).await?;
    }
    let name = match instance.name.trim() {
        "" => format!("{} · {}", instance.game_version, instance.loader.title()),
        name => name.chars().take(60).collect(),
    };
    state
        .launcher
        .edit_instance(&instance.id, |current| {
            current.switch_to(instance.game_version, instance.loader);
            current.name = name;
            current.optimization = optimization;
            current.memory_mb = instance.memory_mb;
            current.resolution = instance.resolution;
        })
        .await
}

/// Логи игры: последние осмысленные строки для окна «Игра закрылась с ошибкой»
/// и новые строки для консоли (их забирает [`flush_console`]).
#[derive(Default)]
struct LogTail {
    lines: VecDeque<String>,
    pending: Vec<String>,
}

impl LogTail {
    const MAX: usize = 400;
    /// Если интерфейс не забирает строки (окно свёрнуто), не копим бесконечно.
    const MAX_PENDING: usize = 2000;

    /// Игра пишет логи в XML log4j; оставляем только текст сообщений и стеки.
    fn push(&mut self, raw: &str) {
        let text = match raw.find("<![CDATA[") {
            Some(i) => &raw[i + 9..],
            None if raw.trim_start().starts_with('<') => return,
            None => raw,
        };
        let text = text
            .trim_end_matches("]]></log4j:Message>")
            .trim_end_matches("]]></log4j:Throwable>")
            .trim_end_matches("]]>");
        if text.trim().is_empty() {
            return;
        }
        if self.lines.len() == Self::MAX {
            self.lines.pop_front();
        }
        self.lines.push_back(text.to_string());
        if self.pending.len() == Self::MAX_PENDING {
            self.pending.remove(0);
        }
        self.pending.push(text.to_string());
    }
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct GameExit {
    instance_id: String,
    code: Option<i32>,
    /// Последние строки лога, если игра упала.
    log: Vec<String>,
    /// Мод, который, судя по логу, уронил игру.
    culprit: Option<Culprit>,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct GameLog {
    instance_id: String,
    lines: Vec<String>,
}

/// Отправляет консоли накопившиеся строки лога (событие `game-log`).
fn flush_console(app: &AppHandle, tail: &Mutex<LogTail>, instance_id: &str) {
    let lines = std::mem::take(&mut tail.lock().unwrap().pending);
    if !lines.is_empty() {
        let _ = app.emit("game-log", GameLog { instance_id: instance_id.to_string(), lines });
    }
}

/// Ставит недостающее и запускает сборку. Прогресс приходит событием
/// `launch-progress`, завершение игры — `game-exit`. Память считает интерфейс
/// (с учётом «Авто» и числа модов). Возвращает, что пришлось поменять в модах.
#[tauri::command]
async fn play(
    app: AppHandle,
    state: State<'_, AppState>,
    instance_id: String,
    nick: String,
    memory_mb: u32,
    server: Option<String>,
) -> CmdResult<ModChanges> {
    // Адрес мог прийти от друга: в аргументы игры он идёт только разобранным.
    let server = match server {
        None => None,
        Some(raw) => {
            Some(ServerAddr::parse(&raw).ok_or_else(|| Error::InvalidInput("Адрес сервера выглядит неправильно".into()))?)
        }
    };
    if state.running.lock().unwrap().is_some() {
        return Err(Error::InvalidInput("Игра уже запущена: сначала закройте её".into()));
    }
    // Ждать, возможно, придётся конца очистки: это ожидание тоже можно отменить.
    cancellable(&state, "launch", take_busy(&state)).await?;
    let result = async {
        // Ник совпадает с ником аккаунта Ely.by — играем через Ely.by (скин),
        // любой другой ник — без лицензии.
        let ely = ely_store::load().filter(|s| s.name.eq_ignore_ascii_case(nick.trim()));
        let account = match ely {
            Some(session) => cancellable(&state, "launch", ely_fresh(&state, session)).await?.account(),
            None => Account::offline(&nick)?,
        };
        start_game(&app, &state, &instance_id, account, memory_mb.max(1024), server).await
    }
    .await;
    state.busy.store(false, Ordering::SeqCst);
    result
}

/// Занимает лаунчер под запуск или долгую работу с файлами. Освободить —
/// `busy = false`.
async fn take_busy(state: &AppState) -> CmdResult<()> {
    loop {
        wait_cleanup(state).await;
        if state.busy.swap(true, Ordering::SeqCst) {
            return Err(Error::InvalidInput("Лаунчер ещё занят: дождитесь запуска или обновления".into()));
        }
        // Очистка могла начаться между проверкой и флагом: тогда уступаем ей.
        if !state.cleaning.load(Ordering::SeqCst) {
            return Ok(());
        }
        state.busy.store(false, Ordering::SeqCst);
    }
}

async fn start_game(
    app: &AppHandle,
    state: &AppState,
    instance_id: &str,
    account: Account,
    memory: u32,
    server: Option<ServerAddr>,
) -> CmdResult<ModChanges> {
    let (on_play, language) = {
        let mut s = state.settings.lock().unwrap();
        s.nick = account.name.clone();
        s.selected = Some(instance_id.to_string());
        let _ = s.save(&state.settings_path);
        (s.on_play.clone(), s.game_language.clone())
    };
    let minimize = on_play == "minimize";
    let mut inst = state.launcher.instance(instance_id).await?;

    // Не чаще 10 раз в секунду, но смену этапа отправляем сразу.
    let last: Mutex<(Instant, Option<Stage>)> = Mutex::new((Instant::now(), None));
    let progress_app = app.clone();
    let progress = move |p: Progress| {
        let mut last = last.lock().unwrap();
        let finished = p.total > 0 && p.done >= p.total;
        if last.1 == Some(p.stage) && last.0.elapsed() < Duration::from_millis(100) && !finished {
            return;
        }
        *last = (Instant::now(), Some(p.stage));
        let _ = progress_app.emit("launch-progress", p);
    };
    let tail = Arc::new(Mutex::new(LogTail::default()));
    let log_tail = tail.clone();
    let log_app = app.clone();
    let on_log = Arc::new(move |line: LogLine| {
        if let Some(event) = hearth_core::server::event_from_log(&line.text) {
            on_server_event(&log_app.state::<AppState>(), event);
        }
        log_tail.lock().unwrap().push(&line.text);
    });
    *state.server.lock().unwrap() = None;

    let launch = state
        .launcher
        .launch_instance(&mut inst, account, memory, Some(&language), server, &progress, on_log);
    let mut game = cancellable(state, "launch", launch).await?;
    let mod_changes = std::mem::take(&mut game.mod_changes);
    state.launcher.mark_played(instance_id).await;
    *state.running.lock().unwrap() = Some(instance_id.to_string());
    let _ = app.emit("game-started", instance_id);
    let label = friends::game_label(&inst);
    remember_running(state, instance_id, game.pid, label.clone());
    *state.playing.lock().unwrap() = Some(label);
    publish_activity(state);

    // Даём игре пару секунд показать окно, чтобы не было «пустоты».
    match on_play.as_str() {
        "close" => {
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(Duration::from_secs(2)).await;
                // Ещё что-то ставится: закроемся, когда закончим.
                while working(&app.state::<AppState>()) {
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
                // Игра — отдельный процесс и продолжит работать.
                app.exit(0);
            });
        }
        "minimize" => {
            if let Some(w) = app.get_webview_window("main") {
                let app = app.clone();
                tauri::async_runtime::spawn(async move {
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    // Игра уже упала: сворачиваться поверх окна с ошибкой нельзя.
                    if app.state::<AppState>().running.lock().unwrap().is_none() {
                        return;
                    }
                    if let Err(e) = w.minimize() {
                        tracing::warn!("Не удалось свернуть лаунчер: {e}");
                    }
                });
            }
        }
        _ => {}
    }

    // Консоль: новые строки лога раз в четверть секунды, пока игра работает.
    let exited = Arc::new(AtomicBool::new(false));
    {
        let (app, tail, exited, id) = (app.clone(), tail.clone(), exited.clone(), instance_id.to_string());
        tokio::spawn(async move {
            while !exited.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(250)).await;
                flush_console(&app, &tail, &id);
            }
        });
    }

    let app = app.clone();
    let id = instance_id.to_string();
    tokio::spawn(async move {
        let code = game.child.wait().await.ok().and_then(exit_code);
        exited.store(true, Ordering::SeqCst);
        // Потоки вывода дочитывают последние строки чуть позже выхода процесса.
        tokio::time::sleep(Duration::from_millis(300)).await;
        flush_console(&app, &tail, &id);
        let state = app.state::<AppState>();
        *state.running.lock().unwrap() = None;
        *state.playing.lock().unwrap() = None;
        *state.server.lock().unwrap() = None;
        let _ = std::fs::remove_file(running_file(&state));
        publish_activity(&state);
        let crashed = code.is_some_and(|c| c != 0);
        let log: Vec<String> = if crashed { tail.lock().unwrap().lines.iter().cloned().collect() } else { Vec::new() };
        let culprit = if crashed { state.launcher.find_culprit(&id, &log).await } else { None };
        if let Some(w) = app.get_webview_window("main") {
            if minimize || crashed {
                let _ = w.unminimize();
                let _ = w.set_focus();
            }
        }
        let _ = app.emit("game-exit", GameExit { instance_id: id, code, log, culprit });
    });
    Ok(mod_changes)
}

/// Запущенная игра на диске: лаунчер могли закрыть, а она работает дальше.
#[derive(Serialize, serde::Deserialize)]
struct RunningGame {
    instance: String,
    pid: u32,
    /// Когда начался процесс: по одному pid можно принять за игру чужую программу.
    started: u64,
    label: String,
}

fn running_file(state: &AppState) -> PathBuf {
    state.launcher.paths().root().join("running.json")
}

/// Когда начался процесс; `None` — такого нет.
fn process_started(pid: u32) -> Option<u64> {
    let pid = sysinfo::Pid::from_u32(pid);
    let mut sys = sysinfo::System::new().ok()?;
    sys.refresh_processes(sysinfo::ProcessesToUpdate::Some(&[pid]), true);
    sys.process(pid).map(|p| p.start_time())
}

fn remember_running(state: &AppState, instance: &str, pid: Option<u32>, label: String) {
    let Some((pid, started)) = pid.and_then(|p| Some((p, process_started(p)?))) else { return };
    let game = RunningGame { instance: instance.to_string(), pid, started, label };
    let _ = std::fs::write(running_file(state), serde_json::to_vec(&game).expect("running game serializes"));
}

/// При старте: если игра прошлого лаунчера ещё идёт, ждём её конца. До тех пор
/// её моды, миры и саму сборку трогать нельзя.
fn resume_running(app: &AppHandle) {
    let state = app.state::<AppState>();
    let path = running_file(&state);
    let game = std::fs::read(&path).ok().and_then(|b| serde_json::from_slice::<RunningGame>(&b).ok());
    let Some(game) = game.filter(|g| process_started(g.pid) == Some(g.started)) else {
        let _ = std::fs::remove_file(&path);
        return;
    };
    *state.running.lock().unwrap() = Some(game.instance.clone());
    *state.playing.lock().unwrap() = Some(game.label);
    publish_activity(&state);
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        while process_started(game.pid) == Some(game.started) {
            tokio::time::sleep(Duration::from_secs(3)).await;
        }
        let state = app.state::<AppState>();
        *state.running.lock().unwrap() = None;
        *state.playing.lock().unwrap() = None;
        publish_activity(&state);
        let _ = std::fs::remove_file(running_file(&state));
        let _ = app.emit("game-exit", GameExit { instance_id: game.instance, code: None, log: Vec::new(), culprit: None });
    });
}

/// Код выхода игры. На Mac и Linux упавшую в нативном коде игру завершает
/// сигнал, и кода нет: отдаём 128 + сигнал, как это делают оболочки.
/// SIGTERM — обычное закрытие.
#[cfg(unix)]
fn exit_code(s: std::process::ExitStatus) -> Option<i32> {
    use std::os::unix::process::ExitStatusExt;
    s.code().or_else(|| s.signal().filter(|s| *s != 15).map(|s| 128 + s))
}

#[cfg(not(unix))]
fn exit_code(s: std::process::ExitStatus) -> Option<i32> {
    s.code()
}

/// Открывает папку сборки в Проводнике: `game` — папка игры, `mods` — моды.
#[tauri::command]
async fn open_folder(app: AppHandle, state: State<'_, AppState>, instance_id: String, kind: String) -> CmdResult<()> {
    if kind != "root" {
        // Проверяет и id: из него получается путь.
        state.launcher.instance(&instance_id).await?;
    }
    let dir = match kind.as_str() {
        "root" => state.launcher.paths().root().to_path_buf(),
        "mods" => state.launcher.mods_dir(&instance_id),
        "shaderpacks" => state.launcher.instance_dir(&instance_id).join("shaderpacks"),
        "resourcepacks" => state.launcher.instance_dir(&instance_id).join("resourcepacks"),
        "crash-reports" => state.launcher.crash_reports_dir(&instance_id),
        _ => state.launcher.instance_dir(&instance_id),
    };
    tokio::fs::create_dir_all(&dir).await?;
    app.opener()
        .open_path(dir.to_string_lossy(), None::<&str>)
        .map_err(|e| Error::other(format!("Не удалось открыть папку: {e}")))
}

/// Удаляет сборку в корзину (кроме запущенной).
#[tauri::command]
async fn delete_instance(state: State<'_, AppState>, instance_id: String) -> CmdResult<()> {
    ensure_not_running(&state, &instance_id)?;
    // Пока папка уезжает в корзину, запустить эту сборку нельзя.
    take_busy(&state).await?;
    let result = state.launcher.delete_instance(&instance_id).await;
    state.busy.store(false, Ordering::SeqCst);
    result
}

#[tauri::command]
async fn list_content(state: State<'_, AppState>, instance_id: String, kind: ContentKind) -> CmdResult<Vec<InstalledMod>> {
    state.launcher.list_content(&instance_id, kind).await
}

#[tauri::command]
async fn search_content(
    state: State<'_, AppState>,
    instance_id: String,
    kind: ContentKind,
    query: String,
    category: Option<String>,
    offset: u32,
) -> CmdResult<ModSearch> {
    let inst = state.launcher.instance(&instance_id).await?;
    state.launcher.search_content(&inst, kind, &query, category.as_deref(), offset).await
}

#[tauri::command]
async fn install_content(
    state: State<'_, AppState>,
    instance_id: String,
    kind: ContentKind,
    project_id: String,
) -> CmdResult<InstallReport> {
    if kind == ContentKind::Mod {
        ensure_mods_free(&state, &instance_id)?;
    }
    let inst = state.launcher.instance(&instance_id).await?;
    state.launcher.install_content(&inst, kind, &project_id).await
}

#[tauri::command]
async fn set_content_enabled(
    state: State<'_, AppState>,
    instance_id: String,
    kind: ContentKind,
    file: String,
    enabled: bool,
) -> CmdResult<Option<Instance>> {
    if kind == ContentKind::Mod {
        ensure_mods_free(&state, &instance_id)?;
    }
    // Сначала сам файл: если он занят, «Оптимизация» останется как была.
    state.launcher.set_content_enabled(&instance_id, kind, &file, enabled).await?;
    if enabled { Ok(None) } else { state.launcher.release_optimization(&instance_id, kind, &file).await }
}

#[tauri::command]
async fn remove_content(
    state: State<'_, AppState>,
    instance_id: String,
    kind: ContentKind,
    file: String,
) -> CmdResult<Option<Instance>> {
    if kind == ContentKind::Mod {
        ensure_mods_free(&state, &instance_id)?;
    }
    let changed = state.launcher.release_optimization(&instance_id, kind, &file).await?;
    state.launcher.remove_content(&instance_id, kind, &file).await?;
    Ok(changed)
}

#[tauri::command]
async fn mod_updates(state: State<'_, AppState>, instance_id: String) -> CmdResult<Vec<ModUpdate>> {
    let inst = state.launcher.instance(&instance_id).await?;
    state.launcher.mod_updates(&inst).await
}

#[tauri::command]
async fn update_mods(state: State<'_, AppState>, instance_id: String) -> CmdResult<UpdateReport> {
    ensure_mods_free(&state, &instance_id)?;
    take_busy(&state).await?;
    let result = async {
        let inst = state.launcher.instance(&instance_id).await?;
        state.launcher.update_mods(&inst).await
    }
    .await;
    state.busy.store(false, Ordering::SeqCst);
    result
}

/// Можно ли отменить последнее «Обновить все».
#[tauri::command]
async fn mod_update_undo(state: State<'_, AppState>, instance_id: String) -> CmdResult<Option<UpdateUndo>> {
    let inst = state.launcher.instance(&instance_id).await?;
    Ok(state.launcher.mod_update_undo(&inst).await)
}

/// Возвращает прежние версии модов. Отдаёт их названия.
#[tauri::command]
async fn undo_mod_update(state: State<'_, AppState>, instance_id: String) -> CmdResult<Vec<String>> {
    ensure_mods_free(&state, &instance_id)?;
    take_busy(&state).await?;
    let result = async {
        let inst = state.launcher.instance(&instance_id).await?;
        state.launcher.undo_mod_update(&inst).await
    }
    .await;
    state.busy.store(false, Ordering::SeqCst);
    result
}

/// Возвращает прежнюю версию одного мода, который уронил игру после обновления.
#[tauri::command]
async fn undo_one_mod(state: State<'_, AppState>, instance_id: String, file: String) -> CmdResult<()> {
    ensure_mods_free(&state, &instance_id)?;
    take_busy(&state).await?;
    let result = async {
        let inst = state.launcher.instance(&instance_id).await?;
        state.launcher.undo_one_mod(&inst, &file).await
    }
    .await;
    state.busy.store(false, Ordering::SeqCst);
    result
}

/// Идёт ли работа с файлами: закрывать лаунчер (и обновлять его) сейчас нельзя.
fn working(state: &AppState) -> bool {
    state.busy.load(Ordering::SeqCst)
        || state.hearth_installing.load(Ordering::SeqCst)
        || !state.cancels.lock().unwrap().is_empty()
        || state.launcher.mods_busy()
}

#[tauri::command]
fn is_working(state: State<'_, AppState>) -> bool {
    working(&state)
}

#[tauri::command]
async fn search_modpacks(
    state: State<'_, AppState>,
    query: String,
    category: Option<String>,
    offset: u32,
) -> CmdResult<ModSearch> {
    state.launcher.search_modpacks(&query, category.as_deref(), offset).await
}

/// Прогресс установки модпака — тем же событием, что и запуск игры.
fn progress_emitter(app: &AppHandle) -> impl Fn(Progress) + Send + Sync + use<> {
    let last: Mutex<(Instant, Option<Stage>)> = Mutex::new((Instant::now(), None));
    let app = app.clone();
    move |p: Progress| {
        let mut last = last.lock().unwrap();
        let finished = p.total > 0 && p.done >= p.total;
        if last.1 == Some(p.stage) && last.0.elapsed() < Duration::from_millis(100) && !finished {
            return;
        }
        *last = (Instant::now(), Some(p.stage));
        let _ = app.emit("pack-progress", p);
    }
}

/// Ставит модпак из каталога Modrinth как новую сборку.
#[tauri::command]
async fn install_modpack(app: AppHandle, state: State<'_, AppState>, project_id: String) -> CmdResult<Instance> {
    let progress = progress_emitter(&app);
    let inst = cancellable(&state, "pack", async {
        wait_cleanup(&state).await;
        state.launcher.install_modpack(&project_id, &progress).await
    })
    .await?;
    carry_settings(&state, &inst.id).await;
    Ok(inst)
}

/// Что внутри файла сборки `.mrpack` (для окна подтверждения).
#[tauri::command]
async fn inspect_mrpack(state: State<'_, AppState>, path: String) -> CmdResult<PackInfo> {
    state.launcher.inspect_mrpack(std::path::Path::new(&path)).await
}

/// Ставит сборку из файла `.mrpack` (например, «сборку для друзей» из серверного Hearth).
#[tauri::command]
async fn install_mrpack(app: AppHandle, state: State<'_, AppState>, path: String) -> CmdResult<Instance> {
    let progress = progress_emitter(&app);
    let inst = cancellable(&state, "pack", async {
        wait_cleanup(&state).await;
        state.launcher.install_mrpack(std::path::Path::new(&path), &progress).await
    })
    .await?;
    carry_settings(&state, &inst.id).await;
    Ok(inst)
}

/// Код сборки, чтобы переслать другу.
#[tauri::command]
async fn share_code(state: State<'_, AppState>, instance_id: String) -> CmdResult<ShareCode> {
    state.launcher.share_code(&instance_id).await
}

/// Что внутри присланного кода (для окна подтверждения).
#[tauri::command]
async fn inspect_code(state: State<'_, AppState>, code: String) -> CmdResult<CodeInfo> {
    state.launcher.inspect_code(&code).await
}

/// Ставит сборку из кода (прогресс — `pack-progress`, отмена — `pack`).
#[tauri::command]
async fn install_code(app: AppHandle, state: State<'_, AppState>, code: String) -> CmdResult<Instance> {
    let progress = progress_emitter(&app);
    let inst = cancellable(&state, "pack", async {
        wait_cleanup(&state).await;
        state.launcher.install_code(&code, &progress).await
    })
    .await?;
    carry_settings(&state, &inst.id).await;
    Ok(inst)
}

/// Пока игра этой сборки запущена, её файлы не трогаем.
fn ensure_not_running(state: &AppState, instance_id: &str) -> CmdResult<()> {
    if state.running.lock().unwrap().as_deref() == Some(instance_id) {
        return Err(Error::InvalidInput("Сначала закройте игру этой сборки".into()));
    }
    Ok(())
}

/// Ни игра этой сборки, ни запуск не идут: папку можно менять целиком.
fn ensure_idle(state: &AppState, instance_id: &str) -> CmdResult<()> {
    ensure_not_running(state, instance_id)?;
    if state.busy.load(Ordering::SeqCst) {
        return Err(Error::InvalidInput("Дождитесь, пока лаунчер закончит запуск или обновление".into()));
    }
    Ok(())
}

/// Моды запущенной игры заняты: Windows не даст их ни переименовать, ни удалить.
fn ensure_mods_free(state: &AppState, instance_id: &str) -> CmdResult<()> {
    if state.running.lock().unwrap().as_deref() == Some(instance_id) {
        return Err(Error::InvalidInput("Моды нельзя менять, пока игра запущена: сначала закройте её".into()));
    }
    ensure_idle(state, instance_id)
}

/// Новая версия модпака, если вышла (сборки из каталога Modrinth).
#[tauri::command]
async fn modpack_update(state: State<'_, AppState>, instance_id: String) -> CmdResult<Option<PackUpdate>> {
    let inst = state.launcher.instance(&instance_id).await?;
    state.launcher.modpack_update(&inst).await
}

/// Обновляет сборку до новой версии модпака (прогресс — `pack-progress`).
#[tauri::command]
async fn update_modpack(app: AppHandle, state: State<'_, AppState>, instance_id: String) -> CmdResult<Instance> {
    ensure_not_running(&state, &instance_id)?;
    take_busy(&state).await?;
    let progress = progress_emitter(&app);
    let result = async {
        let mut inst = state.launcher.instance(&instance_id).await?;
        cancellable(&state, "pack", state.launcher.update_modpack(&mut inst, &progress)).await?;
        Ok(inst)
    }
    .await;
    state.busy.store(false, Ordering::SeqCst);
    result
}

#[tauri::command]
async fn list_backups(state: State<'_, AppState>, instance_id: String) -> CmdResult<Vec<WorldBackup>> {
    state.launcher.list_backups(&instance_id).await
}

#[tauri::command]
async fn backup_worlds(state: State<'_, AppState>, instance_id: String) -> CmdResult<WorldBackup> {
    ensure_not_running(&state, &instance_id)?;
    take_busy(&state).await?;
    let result = state.launcher.backup_worlds(&instance_id).await;
    state.busy.store(false, Ordering::SeqCst);
    result
}

#[tauri::command]
async fn restore_backup(state: State<'_, AppState>, instance_id: String, file: String) -> CmdResult<()> {
    ensure_not_running(&state, &instance_id)?;
    take_busy(&state).await?;
    let result = state.launcher.restore_backup(&instance_id, &file).await;
    state.busy.store(false, Ordering::SeqCst);
    result
}

#[tauri::command]
async fn delete_backup(state: State<'_, AppState>, instance_id: String, file: String) -> CmdResult<()> {
    state.launcher.delete_backup(&instance_id, &file).await
}

/// Окно выбора файла `.mrpack`.
#[tauri::command]
async fn pick_mrpack(app: AppHandle) -> Option<String> {
    use tauri_plugin_dialog::DialogExt;
    app.dialog()
        .file()
        .add_filter("Сборка Minecraft", &["mrpack"])
        .blocking_pick_file()
        .and_then(|p| p.into_path().ok())
        .map(|p| p.to_string_lossy().into_owned())
}

/// Файл `.mrpack`, с которым открыли лаунчер (двойной щелчок по файлу), один раз.
#[tauri::command]
fn take_pending_import(state: State<'_, AppState>) -> Option<String> {
    state.pending_import.lock().unwrap().take()
}

/// Просит интерфейс установить файл. Если он ещё грузится, заберёт путь сам
/// ([`take_pending_import`]).
fn offer_import(app: &AppHandle, path: String) {
    if let Some(state) = app.try_state::<AppState>() {
        *state.pending_import.lock().unwrap() = Some(path.clone());
    }
    let _ = app.emit("import-pack", path);
}

fn mrpack_arg<I: IntoIterator<Item = String>>(args: I) -> Option<String> {
    args.into_iter()
        .skip(1)
        .find(|a| a.to_lowercase().ends_with(".mrpack") && std::path::Path::new(a).is_file())
}

#[tauri::command]
fn hearth_status() -> hearth_app::HearthStatus {
    hearth_app::status()
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ServerTargets {
    /// Сервер, на котором сейчас игра.
    current: Option<String>,
    /// Свои серверы из серверного Hearth, у которых есть адрес для друзей.
    hearth: Vec<hearth_app::HearthServer>,
}

/// Что предложить в окне «Пригласить на сервер».
#[tauri::command]
fn server_targets(state: State<'_, AppState>) -> ServerTargets {
    let server = state.server.lock().unwrap().clone();
    ServerTargets {
        current: server.and_then(|s| hearth_app::public_address(&s)),
        hearth: hearth_app::servers(),
    }
}

/// Сколько места занимает лаунчер (для строки в настройках).
#[tauri::command]
async fn disk_usage(state: State<'_, AppState>) -> CmdResult<hearth_core::DiskUsage> {
    state.launcher.disk_usage().await
}

/// Очистка, когда игра не запущена и ничего не ставится. Пока она идёт,
/// запуск и установки ждут ([`wait_cleanup`]). Папки сборок не трогает.
async fn run_cleanup(state: &AppState, grace: Duration) -> CmdResult<hearth_core::CleanupReport> {
    if state.cleaning.swap(true, Ordering::SeqCst) {
        return Err(Error::InvalidInput("Очистка уже идёт".into()));
    }
    // Запуск или установка, начатые до флага, доводим без очистки.
    let idle = state.running.lock().unwrap().is_none()
        && !state.busy.load(Ordering::SeqCst)
        && state.cancels.lock().unwrap().is_empty();
    let result = if idle {
        state.launcher.cleanup(grace, false).await
    } else {
        Err(Error::InvalidInput("Сначала закройте игру и дождитесь конца загрузки".into()))
    };
    state.cleaning.store(false, Ordering::SeqCst);
    result
}

/// «Очистить» в настройках: сразу, без двух недель ожидания.
#[tauri::command]
async fn cleanup_now(state: State<'_, AppState>) -> CmdResult<hearth_core::CleanupReport> {
    run_cleanup(&state, Duration::ZERO).await
}

/// Очистка сама: через пару минут после запуска и раз в сутки. Удаляет только
/// то, что ни одной сборке не нужно две недели подряд.
fn start_cleanup(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_secs(120)).await;
        loop {
            let state = app.state::<AppState>();
            match run_cleanup(&state, hearth_core::cleanup::GRACE).await {
                Ok(_) | Err(Error::InvalidInput(_)) => {}
                Err(e) => tracing::warn!("Очистка не удалась: {e}"),
            }
            tokio::time::sleep(Duration::from_secs(24 * 60 * 60)).await;
        }
    });
}

fn start_hearth(exe: &std::path::Path) -> CmdResult<()> {
    std::process::Command::new(exe)
        .current_dir(exe.parent().unwrap_or(std::path::Path::new(".")))
        .spawn()
        .map_err(|e| Error::other(format!("Не удалось запустить Hearth: {e}")))?;
    Ok(())
}

/// Открывает серверный Hearth.
#[tauri::command]
fn open_hearth() -> CmdResult<()> {
    match hearth_app::find_exe() {
        Some(exe) => start_hearth(&exe),
        None => Err(Error::other("Hearth не установлен")),
    }
}

/// Скачивает, проверяет и ставит Hearth, затем открывает его. Прогресс —
/// событием `hearth-progress` (`{ done, total }` в байтах).
#[tauri::command]
async fn install_hearth(app: AppHandle, state: State<'_, AppState>) -> CmdResult<()> {
    if state.hearth_installing.swap(true, Ordering::SeqCst) {
        return Err(Error::InvalidInput("Hearth уже устанавливается".into()));
    }
    let emitter = app.clone();
    let progress = move |done: u64, total: Option<u64>| {
        let _ = emitter.emit("hearth-progress", serde_json::json!({ "done": done, "total": total.unwrap_or(0) }));
    };
    let result = hearth_app::install(state.launcher.http(), progress).await;
    state.hearth_installing.store(false, Ordering::SeqCst);
    start_hearth(&result?)
}

/// Страница релизов Hearth: запасной путь, если установка не удалась.
#[tauri::command]
fn open_hearth_page(app: AppHandle) -> CmdResult<()> {
    app.opener()
        .open_url(hearth_app::RELEASES_URL, None::<&str>)
        .map_err(|e| Error::other(format!("Не удалось открыть браузер: {e}")))
}

fn total_memory_mb() -> u32 {
    match sysinfo::System::new() {
        Ok(mut sys) => {
            sys.refresh_memory();
            (sys.total_memory() / 1_048_576) as u32
        }
        // Не смогли узнать: считаем, что 8 ГБ, это даст разумные 4 ГБ игре.
        Err(_) => 8192,
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tracing_subscriber::fmt()
        .with_env_filter(std::env::var("RUST_LOG").unwrap_or_else(|_| "info".into()))
        .init();

    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, args, _cwd| {
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.unminimize();
                let _ = window.set_focus();
            }
            // Двойной щелчок по .mrpack, когда лаунчер уже открыт.
            if let Some(path) = mrpack_arg(args) {
                offer_import(app, path);
            }
        }))
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_notification::init())
        .setup(|app| {
            let paths = Paths::from_system()?;
            let settings_path = paths.root().join("launcher.json");
            let total = total_memory_mb();
            let settings = Settings::load(&settings_path);
            let launcher = Launcher::new(paths)?;
            let emitter = app.handle().clone();
            let supabase = Supabase::new(launcher.http().client().clone(), Arc::new(friends_store::KeyringStore));
            let friends = Friends::new(supabase, move |e| {
                let _ = emitter.emit("friends", e);
            });
            tauri::async_runtime::spawn(friends.clone().run());
            app.manage(AppState {
                launcher: Arc::new(launcher),
                settings: Mutex::new(settings),
                settings_path,
                total_memory_mb: total,
                busy: AtomicBool::new(false),
                running: Mutex::new(None),
                // Лаунчер открыли двойным щелчком по .mrpack.
                pending_import: Mutex::new(mrpack_arg(std::env::args())),
                cancels: Mutex::new(HashMap::new()),
                hearth_installing: AtomicBool::new(false),
                cleaning: AtomicBool::new(false),
                friends,
                playing: Mutex::new(None),
                server: Mutex::new(None),
            });
            tauri::async_runtime::block_on(app.state::<AppState>().launcher.remove_incomplete());
            resume_running(app.handle());
            start_cleanup(app.handle().clone());
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            bootstrap,
            save_settings,
            list_versions,
            create_instance,
            update_instance,
            play,
            open_folder,
            delete_instance,
            list_content,
            search_content,
            install_content,
            set_content_enabled,
            remove_content,
            mod_updates,
            update_mods,
            mod_update_undo,
            undo_mod_update,
            undo_one_mod,
            is_working,
            search_modpacks,
            install_modpack,
            inspect_mrpack,
            install_mrpack,
            share_code,
            inspect_code,
            install_code,
            modpack_update,
            update_modpack,
            list_backups,
            backup_worlds,
            restore_backup,
            delete_backup,
            pick_mrpack,
            take_pending_import,
            hearth_status,
            server_targets,
            open_hearth,
            install_hearth,
            open_hearth_page,
            disk_usage,
            cleanup_now,
            ely_login,
            ely_logout,
            friends_state,
            friends_refresh,
            friends_sign_in,
            friends_set_name,
            friends_add,
            friends_accept,
            friends_remove,
            friends_send_invite,
            friends_answer_invite,
            friends_cancel_invite,
            friends_delete_account,
            friends_link_ely,
            friends_restore_ely,
            friends_unlink_ely,
            cancel,
        ])
        .build(tauri::generate_context!())
        .expect("не удалось собрать Hearth Launcher")
        .run(|app, event| {
            // Выход: друзья сразу видят «не в сети» (не дольше 3 секунд).
            if let tauri::RunEvent::Exit = &event {
                let friends = app.state::<AppState>().friends.clone();
                tauri::async_runtime::block_on(friends.shutdown());
            }
            // macOS: двойной щелчок по .mrpack приходит событием, а не аргументом.
            #[cfg(target_os = "macos")]
            if let tauri::RunEvent::Opened { urls } = &event {
                let path = urls
                    .iter()
                    .filter_map(|u| u.to_file_path().ok())
                    .map(|p| p.to_string_lossy().into_owned())
                    .find(|p| p.to_lowercase().ends_with(".mrpack"));
                if let Some(path) = path {
                    if let Some(w) = app.get_webview_window("main") {
                        let _ = w.set_focus();
                    }
                    offer_import(app, path);
                }
            }
        });
}

#[cfg(test)]
mod tests {
    use super::LogTail;

    #[test]
    fn log_tail_keeps_messages_only() {
        let mut t = LogTail::default();
        t.push(r#"<log4j:Event logger="x" level="INFO">"#);
        t.push("    <log4j:Message><![CDATA[Setting user: Steve]]></log4j:Message>");
        t.push("    <log4j:Throwable><![CDATA[java.lang.RuntimeException: boom");
        t.push("\tat a.b.C.run(C.java:1)");
        t.push("]]></log4j:Throwable>");
        t.push("plain line from an old version");
        assert_eq!(
            t.lines.iter().map(String::as_str).collect::<Vec<_>>(),
            [
                "Setting user: Steve",
                "java.lang.RuntimeException: boom",
                "\tat a.b.C.run(C.java:1)",
                "plain line from an old version"
            ]
        );
    }
}

/// Переносит настройки игры и список серверов из последней сборки в новую,
/// если это включено. Ошибка здесь не мешает созданию сборки.
async fn carry_settings(state: &AppState, id: &str) {
    let enabled = state.settings.lock().unwrap().carry_settings;
    if enabled {
        if let Err(e) = state.launcher.carry_settings_into(id).await {
            tracing::warn!("Не удалось перенести настройки в {id}: {e}");
        }
    }
}

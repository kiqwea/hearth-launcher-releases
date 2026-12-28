//! «Друзья»: аккаунт без пароля с кодом друга, заявки и список друзей, статусы,
//! приглашения, события в реальном времени.
//!
//! Устройство:
//! * [`supabase`] — вход и запросы к базе (вся защита — правила в базе, см. `supabase/`);
//! * [`realtime`] — приватный канал `user:<id>`, по нему приходят подсказки «что-то
//!   поменялось»; правда всегда в таблицах, поэтому после (пере)подключения список и
//!   приглашения перечитываются;
//! * [`Friends`] — служба для приложения: держит кэш списка и приглашений, раз в минуту
//!   шлёт сердцебиение статуса и перечитывает список (друг, у которого упал лаунчер,
//!   становится «не в сети» только по времени, события об этом нет). Всё, что меняется,
//!   уходит наружу через [`FriendsEvent`].

pub mod realtime;
pub mod supabase;

use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::watch;

use crate::error::{Error, Result};
pub use supabase::{MemoryStore, SessionStore, StoredSession, Supabase, is_uuid};

/// Сердцебиение статуса и перечитывание списка. В базе «в сети» = моложе 150 секунд.
const PULSE: Duration = Duration::from_secs(60);
/// Приглашения перечитываем реже: их приносят события, а по времени они только устаревают.
const INVITES_EVERY: u32 = 5;
/// Приглашение действует сутки (как в базе).
const INVITE_TTL_SECS: u64 = 24 * 60 * 60;

/// Ключи ошибок из базы (см. `supabase/README.md`) и русские тексты к ним.
const FAILS: &[(&str, &str)] = &[
    ("not_signed_in", "Вход в «Друзья» не выполнен"),
    ("self", "Это ваш собственный код друга"),
    ("already_friends", "Вы уже друзья"),
    ("request_exists", "Заявка уже отправлена, ждём ответа"),
    ("not_friends", "Этого человека нет в списке друзей"),
    ("not_found", "Не найдено: заявку или приглашение уже отозвали"),
    ("expired", "Приглашение устарело: оно действует сутки"),
    ("rate_limited", "Слишком часто, попробуйте чуть позже"),
    ("too_many_friends", "У вас уже 300 друзей и заявок, больше нельзя"),
    ("target_full", "У этого человека уже слишком много друзей и заявок"),
    ("too_many_invites", "Этому другу уже отправлено 5 приглашений, дождитесь ответа"),
    ("bad_input", "Неверные данные"),
    ("unknown_code", "Код не найден. Проверьте, что он введён без ошибок"),
    ("bad_code", "Код друга выглядит так: HEARTH-ABC234"),
    ("ely_not_verified", "Ely.by не подтвердил вход. Войдите в Ely.by заново и попробуйте ещё раз"),
    ("ely_unavailable", "Ely.by сейчас не отвечает, попробуйте чуть позже"),
];

pub(crate) fn known_fail(key: &str) -> Option<&'static str> {
    FAILS.iter().find(|(k, _)| *k == key).map(|(k, _)| *k)
}

pub(crate) fn fail_message(key: &str) -> &'static str {
    FAILS.iter().find(|(k, _)| *k == key).map(|(_, m)| *m).unwrap_or("Ошибка сервиса «Друзья»")
}

// ───────────────────────── типы ─────────────────────────

/// Свой профиль.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all(serialize = "camelCase"))]
pub struct Me {
    pub id: String,
    pub friend_code: String,
    pub name: String,
    /// Ник аккаунта Ely.by, привязанного к этому аккаунту (по нему его можно восстановить).
    #[serde(default)]
    pub ely: Option<String>,
}

/// Чем кончилась привязка Ely.by.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(tag = "status", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum ElyLink {
    /// Привязан к этому аккаунту.
    Linked { ely_name: String },
    /// Этот Ely.by уже привязан к другому аккаунту «Друзей» (`name`, `friend_code`):
    /// его можно перенести сюда через [`Friends::restore_ely`] в ближайшие 10 минут.
    Elsewhere { ely_name: String, name: String, friend_code: String },
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum FriendStatus {
    /// Заявка: `incoming` — нам, иначе наша.
    Pending,
    Accepted,
}

/// Друг или заявка (строка вида `friend_list`).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all(serialize = "camelCase"))]
pub struct Friend {
    pub id: String,
    pub name: String,
    pub friend_code: String,
    pub status: FriendStatus,
    /// Входящая заявка (её можно принять).
    pub incoming: bool,
    pub created_at: String,
    pub accepted_at: Option<String>,
    /// В сети: только у друзей, у заявок всегда `false`.
    pub online: bool,
    /// `online` (в лаунчере) или `playing`.
    pub activity: Option<String>,
    /// Во что играет: «Minecraft 1.21.4 · Fabric» или название модпака.
    pub game: Option<String>,
    /// Адрес сервера, если друг на сервере.
    pub server: Option<String>,
    pub last_seen: Option<String>,
}

/// Новая заявка: кому ушла и что вышло (`accepted`, если встречная уже была).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Added {
    pub id: String,
    pub name: String,
    pub status: FriendStatus,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum InviteKind {
    /// Поделиться сборкой: `pack_code` — код сборки.
    Pack,
    /// Позвать на сервер: `server` — адрес, `pack_code` — сборка для него, если нужна.
    Server,
}

/// Неотвеченное приглашение (входящее или своё), не старше суток.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all(serialize = "camelCase"))]
pub struct Invite {
    pub id: String,
    pub from_id: String,
    pub to_id: String,
    pub kind: InviteKind,
    pub pack_code: Option<String>,
    pub server: Option<String>,
    pub created_at: String,
    /// Нам (а не от нас). Считает лаунчер.
    #[serde(default)]
    pub incoming: bool,
}

/// Чем занят пользователь: это видят друзья.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum Activity {
    #[default]
    Online,
    Playing { game: String, server: Option<String> },
}

/// Что-то, о чём стоит сказать пользователю (всплывашка, системное уведомление).
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Notice {
    /// Пришла заявка в друзья.
    FriendRequest { user_id: String, name: String },
    /// Нашу заявку приняли.
    FriendAccepted { user_id: String, name: String },
    /// Пришло приглашение.
    Invite { invite_id: String, user_id: String, name: String, invite: InviteKind },
    /// На наше приглашение ответили.
    InviteAnswered { invite_id: String, user_id: String, name: String, accepted: bool },
}

/// События для интерфейса.
#[derive(Clone, Debug, Serialize)]
#[serde(tag = "type", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum FriendsEvent {
    /// Канал событий подключён или потерян (без него статусы приходят раз в минуту).
    Connection { online: bool },
    /// Свой профиль (после входа, смены имени).
    Me { me: Me },
    /// Список друзей и заявок целиком (после любого изменения).
    Friends { friends: Vec<Friend> },
    /// Неотвеченные приглашения целиком.
    Invites { invites: Vec<Invite> },
    Notice { notice: Notice },
    /// Аккаунта больше нет (удалён или сессию отозвали): показать вход заново.
    /// `moved` — его восстановили на другом компьютере через Ely.by.
    SignedOut { moved: bool },
}

/// Снимок для интерфейса при открытии вкладки.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    pub signed_in: bool,
    pub connected: bool,
    /// Список друзей уже получен (иначе пустой список ничего не значит).
    pub synced: bool,
    pub me: Option<Me>,
    pub friends: Vec<Friend>,
    pub invites: Vec<Invite>,
}

// ───────────────────────── служба ─────────────────────────

type Sink = Box<dyn Fn(FriendsEvent) + Send + Sync>;

#[derive(Default)]
struct Cache {
    me: Option<Me>,
    friends: Vec<Friend>,
    invites: Vec<Invite>,
    connected: bool,
    activity: Activity,
    /// Список друзей уже читали: пустой — значит, друзей правда нет.
    synced: bool,
    /// Входящие заявки и приглашения, о которых уже знаем. `None` — ещё не
    /// читали: о том, что ждёт с прошлого раза, напомнит значок, а не уведомления.
    known_requests: Option<HashSet<String>>,
    known_invites: Option<HashSet<String>>,
}

/// Что появилось с прошлого чтения.
fn fresh(known: &mut Option<HashSet<String>>, now: HashSet<String>) -> Vec<String> {
    let new = match known {
        Some(old) => now.difference(old).cloned().collect(),
        None => Vec::new(),
    };
    *known = Some(now);
    new
}

struct Inner {
    sb: Supabase,
    sink: Sink,
    cache: Mutex<Cache>,
    /// Перечитывания и правки кэша по событиям идут по одному: иначе старый ответ
    /// мог бы затереть более свежий статус.
    sync: tokio::sync::Mutex<()>,
    /// id вошедшего пользователя (`None` — не вошли). Фоновые циклы ждут его.
    account: watch::Sender<Option<String>>,
    /// Сменился статус: отправить сразу, не дожидаясь сердцебиения.
    status_changed: tokio::sync::Notify,
    /// Переподключить канал (смена аккаунта, `reconnect`).
    restart: watch::Sender<u64>,
    shutdown: watch::Sender<bool>,
}

/// Служба «Друзей». Дёшево клонируется. Фоновую работу запускает [`Friends::run`].
#[derive(Clone)]
pub struct Friends {
    inner: Arc<Inner>,
}

impl Friends {
    /// `sink` получает события для интерфейса; зовётся из фоновых задач.
    pub fn new(sb: Supabase, sink: impl Fn(FriendsEvent) + Send + Sync + 'static) -> Self {
        let (account, _) = watch::channel(sb.stored_user_id());
        let (restart, _) = watch::channel(0);
        let (shutdown, _) = watch::channel(false);
        Self {
            inner: Arc::new(Inner {
                sb,
                sink: Box::new(sink),
                cache: Mutex::new(Cache::default()),
                sync: tokio::sync::Mutex::new(()),
                account,
                status_changed: tokio::sync::Notify::new(),
                restart,
                shutdown,
            }),
        }
    }

    /// Фоновая работа: канал событий и сердцебиение. Работает до [`Friends::shutdown`].
    pub async fn run(self) {
        let a = self.clone();
        let b = self.clone();
        tokio::join!(a.realtime_loop(), b.pulse_loop());
    }

    /// Выход из лаунчера: друзья сразу видят «не в сети».
    pub async fn shutdown(&self) {
        self.inner.shutdown.send_replace(true);
        if self.inner.account.borrow().is_some() {
            let call = self.inner.sb.rpc::<Value>("go_offline", json!({}));
            match tokio::time::timeout(Duration::from_secs(3), call).await {
                Ok(Ok(_)) => {}
                Ok(Err(e)) => tracing::debug!("go_offline: {e}"),
                Err(_) => tracing::debug!("go_offline: нет ответа"),
            }
        }
    }

    pub fn signed_in(&self) -> bool {
        self.inner.account.borrow().is_some()
    }

    /// Переподключить канал событий (например, после выхода из сна).
    pub fn reconnect(&self) {
        self.inner.restart.send_modify(|n| *n += 1);
    }

    /// Для проверки: считать ключ доступа истёкшим, чтобы он обновился.
    #[doc(hidden)]
    pub async fn debug_expire_token(&self) {
        if let Ok(token) = self.inner.sb.access_token().await {
            self.inner.sb.expire_access(&token).await;
        }
    }

    /// Создать аккаунт без пароля (если его ещё нет). Имя видно друзьям.
    pub async fn sign_in(&self, name: &str) -> Result<Me> {
        let name = clean_name(name).unwrap_or_else(|| "Игрок".into());
        let id = self.inner.sb.sign_up(&name).await?;
        self.inner.account.send_replace(Some(id));
        self.inner.status_changed.notify_one();
        self.me().await
    }

    /// Свой профиль (из базы, если ещё не читали).
    pub async fn me(&self) -> Result<Me> {
        if let Some(me) = self.inner.cache.lock().unwrap().me.clone() {
            return Ok(me);
        }
        self.reload_me().await
    }

    async fn reload_me(&self) -> Result<Me> {
        let id = self.account()?;
        let rows: Vec<Me> = self
            .call(self.inner.sb.select(&format!("profiles?select=id,friend_code,name&id=eq.{id}")))
            .await?;
        let Some(mut me) = rows.into_iter().next() else {
            // Профиля больше нет: аккаунт удалён или перенесён на другой компьютер.
            self.signed_out(false).await;
            return Err(Error::FriendsSignedOut);
        };
        // Привязка Ely.by — подробность: без неё (сбой, база без 0002_ely.sql) профиль всё равно нужен.
        match self.inner.sb.rpc::<Option<String>>("ely_status", json!({})).await {
            Ok(ely) => me.ely = ely.and_then(|n| clean_name(&n)),
            Err(e) => {
                tracing::debug!("ely_status: {e}");
                me.ely = self.inner.cache.lock().unwrap().me.as_ref().and_then(|m| m.ely.clone());
            }
        }
        self.inner.cache.lock().unwrap().me = Some(me.clone());
        (self.inner.sink)(FriendsEvent::Me { me: me.clone() });
        Ok(me)
    }

    pub async fn set_name(&self, name: &str) -> Result<Me> {
        let name = clean_name(name).ok_or(Error::Friends("bad_input"))?;
        self.call(self.inner.sb.rpc::<Value>("set_name", json!({ "new_name": name }))).await?;
        self.reload_me().await
    }

    /// Всё, что знаем сейчас, без запросов: профиль придёт событием, когда прочитается.
    pub async fn snapshot(&self) -> Snapshot {
        let signed_in = self.signed_in();
        let c = self.inner.cache.lock().unwrap();
        Snapshot {
            signed_in,
            connected: c.connected,
            synced: c.synced,
            me: c.me.clone(),
            friends: c.friends.clone(),
            invites: c.invites.clone(),
        }
    }

    /// Перечитать всё из базы.
    pub async fn refresh(&self) -> Result<Snapshot> {
        self.reload_me().await?;
        self.reload_friends().await?;
        self.reload_invites().await?;
        Ok(self.snapshot().await)
    }

    /// Заявка по коду друга (`HEARTH-ABC234`, можно без `HEARTH-` и строчными).
    pub async fn add_friend(&self, code: &str) -> Result<Added> {
        let code = normalize_code(code).ok_or(Error::Friends("bad_code"))?;
        let added: Option<Added> =
            self.call(self.inner.sb.rpc("send_friend_request", json!({ "code": code }))).await?;
        let added = added.ok_or(Error::Friends("unknown_code"))?;
        let _ = self.reload_friends().await;
        Ok(added)
    }

    pub async fn accept_friend(&self, user_id: &str) -> Result<()> {
        let id = checked_id(user_id)?;
        let r = self.call(self.inner.sb.rpc::<Value>("accept_friend_request", json!({ "other": id }))).await;
        // И при отказе: заявку могли уже отозвать, из списка её надо убрать.
        let _ = self.reload_friends().await;
        r.map(|_| ())
    }

    /// Отклонить входящую заявку, отозвать свою или удалить друга.
    pub async fn remove_friend(&self, user_id: &str) -> Result<()> {
        let id = checked_id(user_id)?;
        let r = self.call(self.inner.sb.rpc::<Value>("remove_friend", json!({ "other": id }))).await;
        let _ = self.reload_friends().await;
        let _ = self.reload_invites().await;
        r.map(|_| ())
    }

    /// Что показывать друзьям. Шлётся сразу, дальше — сердцебиением.
    pub fn set_activity(&self, activity: Activity) {
        let activity = match activity {
            Activity::Online => Activity::Online,
            Activity::Playing { game, server } => Activity::Playing {
                game: clean_game(&game),
                server: server.as_deref().and_then(clean_server),
            },
        };
        let mut c = self.inner.cache.lock().unwrap();
        if c.activity != activity {
            c.activity = activity;
            drop(c);
            self.inner.status_changed.notify_one();
        }
    }

    /// Пригласить друга. Возвращает id приглашения.
    pub async fn send_invite(
        &self,
        to: &str,
        kind: InviteKind,
        pack_code: Option<&str>,
        server: Option<&str>,
    ) -> Result<String> {
        let to = checked_id(to)?;
        let kind_s = match kind {
            InviteKind::Pack => "pack",
            InviteKind::Server => "server",
        };
        let args = json!({ "p_to": to, "p_kind": kind_s, "p_pack_code": pack_code, "p_server": server });
        let id: String = self.call(self.inner.sb.rpc("send_invite", args)).await?;
        let _ = self.reload_invites().await;
        Ok(id)
    }

    pub async fn answer_invite(&self, invite_id: &str, accept: bool) -> Result<()> {
        let id = checked_id(invite_id)?;
        let r = self.call(self.inner.sb.rpc::<Value>("answer_invite", json!({ "p_id": id, "p_accept": accept }))).await;
        // И при отказе «устарело / не найдено» приглашение из списка надо убрать.
        let _ = self.reload_invites().await;
        r.map(|_| ())
    }

    pub async fn cancel_invite(&self, invite_id: &str) -> Result<()> {
        let id = checked_id(invite_id)?;
        let r = self.call(self.inner.sb.rpc::<Value>("cancel_invite", json!({ "p_id": id }))).await;
        let _ = self.reload_invites().await;
        r.map(|_| ())
    }

    /// Удалить аккаунт со всеми друзьями и приглашениями. Код друга пропадёт навсегда.
    pub async fn delete_account(&self) -> Result<()> {
        self.call(self.inner.sb.rpc::<Value>("delete_account", json!({}))).await?;
        self.signed_out(false).await;
        Ok(())
    }

    /// Привязать аккаунт Ely.by `ely_name`. `join(server_id)` — вход на сессионный сервер
    /// Ely.by с этим serverId ([`crate::Launcher::ely_join`]): база потом сама спросит у
    /// Ely.by, был ли такой вход, и так узнает, что аккаунт наш.
    pub async fn link_ely<F, Fut>(&self, ely_name: &str, join: F) -> Result<ElyLink>
    where
        F: FnOnce(String) -> Fut,
        Fut: std::future::Future<Output = Result<()>>,
    {
        let server_id: String = self.call(self.inner.sb.rpc("ely_challenge", json!({}))).await?;
        if server_id.len() != 40 || !server_id.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(Error::Friends("bad_input"));
        }
        join(server_id).await?;

        #[derive(Deserialize)]
        struct Reply {
            status: String,
            ely_name: Option<String>,
            name: Option<String>,
            friend_code: Option<String>,
        }
        let r: Reply = self.call(self.inner.sb.rpc("ely_link", json!({ "p_username": ely_name }))).await?;
        let ely_name = r.ely_name.as_deref().and_then(clean_name).unwrap_or_else(|| ely_name.to_string());
        match r.status.as_str() {
            "linked" => {
                let me = {
                    let mut c = self.inner.cache.lock().unwrap();
                    c.me.as_mut().map(|m| {
                        m.ely = Some(ely_name.clone());
                        m.clone()
                    })
                };
                if let Some(me) = me {
                    (self.inner.sink)(FriendsEvent::Me { me });
                }
                Ok(ElyLink::Linked { ely_name })
            }
            "elsewhere" => Ok(ElyLink::Elsewhere {
                ely_name,
                name: r.name.as_deref().and_then(clean_name).unwrap_or_else(|| "Игрок".into()),
                friend_code: r.friend_code.as_deref().and_then(normalize_code).unwrap_or_default(),
            }),
            other => Err(Error::Friends(known_fail(other).unwrap_or("ely_unavailable"))),
        }
    }

    /// Перенести сюда аккаунт, к которому привязан Ely.by (после [`ElyLink::Elsewhere`]):
    /// код друга, имя, друзья и приглашения. Лаунчер на старом компьютере выйдет из «Друзей».
    pub async fn restore_ely(&self) -> Result<Me> {
        self.call(self.inner.sb.rpc::<Value>("ely_restore", json!({}))).await?;
        let me = self.reload_me().await?;
        let _ = self.reload_friends().await;
        let _ = self.reload_invites().await;
        // Друзья видели старый аккаунт: статус нового — сразу.
        self.inner.status_changed.notify_one();
        Ok(me)
    }

    /// Отвязать Ely.by: восстановить аккаунт на другом компьютере будет нельзя.
    pub async fn unlink_ely(&self) -> Result<Me> {
        self.call(self.inner.sb.rpc::<Value>("ely_unlink", json!({}))).await?;
        self.reload_me().await
    }

    // ───────── внутреннее ─────────

    fn account(&self) -> Result<String> {
        self.inner.account.borrow().clone().ok_or(Error::FriendsSignedOut)
    }

    /// Запрос к базе; если оказалось, что аккаунта больше нет, — сбросить вход.
    async fn call<T>(&self, fut: impl std::future::Future<Output = Result<T>>) -> Result<T> {
        let r = fut.await;
        if matches!(r, Err(Error::FriendsSignedOut)) && self.signed_in() {
            self.signed_out(false).await;
        }
        r
    }

    async fn signed_out(&self, moved: bool) {
        self.inner.sb.forget().await;
        let was = self.inner.account.send_replace(None);
        {
            let mut c = self.inner.cache.lock().unwrap();
            let activity = std::mem::take(&mut c.activity);
            *c = Cache { activity, ..Cache::default() };
        }
        if was.is_some() {
            (self.inner.sink)(FriendsEvent::SignedOut { moved });
        }
    }

    async fn reload_friends(&self) -> Result<()> {
        let _g = self.inner.sync.lock().await;
        let me = self.account()?;
        let mut list: Vec<Friend> = self
            .call(self.inner.sb.select("friend_list?select=*&order=created_at.asc&limit=500"))
            .await?;
        // Пока ждали, из аккаунта вышли или вошли в другой: это уже чужой список.
        if self.account()? != me {
            return Ok(());
        }
        list.retain(|f| is_uuid(&f.id));
        self.put_friends(list);
        Ok(())
    }

    fn put_friends(&self, list: Vec<Friend>) {
        let mut c = self.inner.cache.lock().unwrap();
        c.synced = true;
        let requests = list.iter().filter(|f| f.status == FriendStatus::Pending && f.incoming);
        let requests = requests.map(|f| f.id.clone()).collect();
        let new = fresh(&mut c.known_requests, requests);
        let changed = c.friends != list;
        c.friends = list.clone();
        drop(c);
        if changed {
            (self.inner.sink)(FriendsEvent::Friends { friends: list });
        }
        // Уведомляем по самому списку, а не по событию канала: так не теряется то,
        // что пришло, пока связи не было.
        for user_id in new {
            let notice = Notice::FriendRequest { name: self.name_of(&user_id), user_id };
            (self.inner.sink)(FriendsEvent::Notice { notice });
        }
    }

    /// Связи нет: кто сейчас в сети, мы не знаем, и звать к ним на сервер нельзя.
    fn all_offline(&self) {
        let mut c = self.inner.cache.lock().unwrap();
        if c.connected || !c.friends.iter().any(|f| f.online) {
            return;
        }
        c.friends.iter_mut().for_each(|f| f.online = false);
        let friends = c.friends.clone();
        drop(c);
        (self.inner.sink)(FriendsEvent::Friends { friends });
    }

    async fn reload_invites(&self) -> Result<()> {
        let _g = self.inner.sync.lock().await;
        let me = self.account()?;
        let since = iso_utc(unix_now().saturating_sub(INVITE_TTL_SECS));
        let path = format!(
            "invites?select=id,from_id,to_id,kind,pack_code,server,created_at\
             &status=eq.pending&created_at=gt.{since}&order=created_at.desc&limit=200"
        );
        let mut list: Vec<Invite> = self.call(self.inner.sb.select(&path)).await?;
        if self.account()? != me {
            return Ok(());
        }
        list.retain(|i| is_uuid(&i.id));
        for i in &mut list {
            i.incoming = i.to_id == me;
        }
        let mut c = self.inner.cache.lock().unwrap();
        let new = fresh(&mut c.known_invites, list.iter().filter(|i| i.incoming).map(|i| i.id.clone()).collect());
        let changed = c.invites != list;
        c.invites = list.clone();
        drop(c);
        if changed {
            (self.inner.sink)(FriendsEvent::Invites { invites: list.clone() });
        }
        for i in list.into_iter().filter(|i| new.contains(&i.id)) {
            let notice =
                Notice::Invite { name: self.name_of(&i.from_id), invite_id: i.id, user_id: i.from_id, invite: i.kind };
            (self.inner.sink)(FriendsEvent::Notice { notice });
        }
        Ok(())
    }

    fn name_of(&self, user_id: &str) -> String {
        let c = self.inner.cache.lock().unwrap();
        c.friends.iter().find(|f| f.id == user_id).map(|f| f.name.clone()).unwrap_or_else(|| "Друг".into())
    }

    /// Применить событие `status` к другу в кэше. `false` — такого друга в кэше нет.
    fn patch_status(&self, user_id: &str, p: &Value) -> bool {
        let mut c = self.inner.cache.lock().unwrap();
        let Some(f) = c.friends.iter_mut().find(|f| f.id == user_id && f.status == FriendStatus::Accepted) else {
            return false;
        };
        let str_of = |k: &str| p.get(k).and_then(Value::as_str).map(str::to_string);
        // Событие задержалось, а список мы уже перечитали: оно старее.
        if let (Some(new), Some(have)) = (str_of("last_seen"), &f.last_seen) {
            if new < *have {
                return true;
            }
        }
        let before = f.clone();
        f.online = p.get("online").and_then(Value::as_bool).unwrap_or(false);
        f.activity = str_of("activity");
        f.game = str_of("game");
        f.server = str_of("server");
        f.last_seen = str_of("last_seen").or(f.last_seen.take());
        if *f != before {
            let list = c.friends.clone();
            drop(c);
            (self.inner.sink)(FriendsEvent::Friends { friends: list });
        }
        true
    }

    fn set_connected(&self, online: bool) {
        let mut c = self.inner.cache.lock().unwrap();
        if c.connected != online {
            c.connected = online;
            drop(c);
            (self.inner.sink)(FriendsEvent::Connection { online });
        }
    }

    /// Событие из канала. Данные — только подсказка: проверяем форму и перечитываем.
    async fn on_event(&self, name: &str, p: Value) {
        let id_of = |k: &str| p.get(k).and_then(Value::as_str).filter(|s| is_uuid(s)).map(str::to_string);
        match name {
            // О новой заявке уведомит само чтение списка.
            "friend_request" => {
                let _ = self.reload_friends().await;
            }
            "friend_accepted" => {
                let _ = self.reload_friends().await;
                if let Some(user_id) = id_of("by") {
                    let notice = Notice::FriendAccepted { name: self.name_of(&user_id), user_id };
                    (self.inner.sink)(FriendsEvent::Notice { notice });
                }
            }
            // friend_moved: друг восстановил аккаунт на другом компьютере, id у него новый.
            "friend_removed" | "friend_moved" => {
                let _ = self.reload_friends().await;
                let _ = self.reload_invites().await;
            }
            // Наш аккаунт восстановили на другом компьютере, здесь его больше нет.
            "account_moved" => self.signed_out(true).await,
            "status" => {
                let Some(user_id) = id_of("user_id") else { return };
                let known = {
                    let _g = self.inner.sync.lock().await;
                    self.patch_status(&user_id, &p)
                };
                if !known {
                    // Друга ещё нет в кэше (только что подружились): перечитать.
                    let _ = self.reload_friends().await;
                }
            }
            "invite" => {
                let _ = self.reload_invites().await;
            }
            "invite_answered" => {
                // Ответ уже не pending: кому отвечали, узнаём из кэша до перечитывания.
                let Some(invite_id) = id_of("id") else { return };
                let to = {
                    let c = self.inner.cache.lock().unwrap();
                    c.invites.iter().find(|i| i.id == invite_id).map(|i| i.to_id.clone())
                };
                let _ = self.reload_invites().await;
                let accepted = p.get("accepted").and_then(Value::as_bool).unwrap_or(false);
                if let Some(user_id) = to {
                    let name_ = self.name_of(&user_id);
                    let notice = Notice::InviteAnswered { invite_id, user_id, name: name_, accepted };
                    (self.inner.sink)(FriendsEvent::Notice { notice });
                }
            }
            "invite_cancelled" => {
                let _ = self.reload_invites().await;
            }
            _ => tracing::debug!("Realtime: неизвестное событие {name}"),
        }
    }

    /// Канал событий: пока вошли — держим, при смене аккаунта или `reconnect` — заново.
    async fn realtime_loop(self) {
        let url = realtime::socket_url(self.inner.sb.project_url(), self.inner.sb.api_key());
        let mut account = self.inner.account.subscribe();
        let mut restart = self.inner.restart.subscribe();
        let mut shutdown = self.inner.shutdown.subscribe();
        loop {
            if *shutdown.borrow() {
                return;
            }
            let id = account.borrow_and_update().clone();
            let Some(id) = id else {
                tokio::select! {
                    _ = account.changed() => continue,
                    _ = shutdown.changed() => return,
                }
            };
            // Остановить канал: выход, смена аккаунта или просьба переподключиться.
            let (stop_tx, mut stop_rx) = watch::channel(false);
            let host = Host(self.clone());
            let ended = {
                let run = realtime::run(&host, &url, &id, &mut stop_rx);
                tokio::pin!(run);
                loop {
                    tokio::select! {
                        end = &mut run => break Some(end),
                        r = account.changed() => if r.is_err() || account.borrow().as_deref() != Some(id.as_str()) {
                            stop_tx.send_replace(true);
                        },
                        r = restart.changed() => if r.is_ok() { stop_tx.send_replace(true); },
                        _ = shutdown.changed() => { stop_tx.send_replace(true); }
                    }
                }
            };
            self.set_connected(false);
            if ended == Some(realtime::End::SignedOut) {
                self.signed_out(false).await;
            }
        }
    }

    /// Раз в минуту (и сразу при смене) — статус; заодно перечитать список.
    async fn pulse_loop(self) {
        let mut account = self.inner.account.subscribe();
        let mut shutdown = self.inner.shutdown.subscribe();
        let mut tick = 0u32;
        loop {
            if *shutdown.borrow() {
                return;
            }
            if account.borrow_and_update().is_none() {
                tokio::select! {
                    _ = account.changed() => { tick = 0; continue }
                    _ = shutdown.changed() => return,
                }
            }
            if self.inner.cache.lock().unwrap().me.is_none() {
                let _ = self.reload_me().await;
            }
            let activity = self.inner.cache.lock().unwrap().activity.clone();
            let args = match &activity {
                Activity::Online => json!({ "p_activity": "online" }),
                Activity::Playing { game, server } => {
                    json!({ "p_activity": "playing", "p_game": game, "p_server": server })
                }
            };
            match self.call(self.inner.sb.rpc::<Value>("set_status", args)).await {
                Ok(_) => {}
                Err(Error::Friends("rate_limited")) => {}
                Err(e) => tracing::debug!("Статус не отправлен: {e}"),
            }
            if tick % INVITES_EVERY == 0 {
                let _ = self.reload_invites().await;
            }
            if self.reload_friends().await.is_err() {
                self.all_offline();
            }
            tick = tick.wrapping_add(1);
            tokio::select! {
                _ = tokio::time::sleep(PULSE) => {}
                _ = self.inner.status_changed.notified() => {
                    // Несколько смен подряд (запуск игры) — одной отправкой.
                    tokio::time::sleep(Duration::from_millis(300)).await;
                }
                _ = account.changed() => { tick = 0; }
                _ = shutdown.changed() => return,
            }
        }
    }
}

/// Мост к клиенту Realtime.
struct Host(Friends);

impl realtime::Host for Host {
    async fn token(&self) -> Result<String> {
        self.0.inner.sb.access_token().await
    }
    async fn joined(&self) {
        self.0.set_connected(true);
        // Пока были без канала, могли пропустить события — и перенос аккаунта тоже.
        let _ = self.0.reload_me().await;
        let _ = self.0.reload_friends().await;
        let _ = self.0.reload_invites().await;
    }
    fn left(&self) {
        self.0.set_connected(false);
    }
    async fn event(&self, name: &str, payload: Value) {
        self.0.on_event(name, payload).await;
    }
}

/// Как друзья видят игру: название модпака или «Minecraft 1.21.4 · Fabric».
pub fn game_label(inst: &crate::Instance) -> String {
    if let Some(pack) = inst.modpack.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        return clean_game(pack);
    }
    match inst.loader {
        crate::Loader::Vanilla => clean_game(&format!("Minecraft {}", inst.game_version)),
        l => clean_game(&format!("Minecraft {} · {}", inst.game_version, l.title())),
    }
}

// ───────────────────────── проверки ввода ─────────────────────────

fn checked_id(id: &str) -> Result<&str> {
    if is_uuid(id) { Ok(id) } else { Err(Error::Friends("bad_input")) }
}

/// `HEARTH-ABC234`, `hearth-abc234`, `abc234`, `HEARTH ABC 234` → `HEARTH-ABC234`.
pub fn normalize_code(raw: &str) -> Option<String> {
    let s: String = raw.chars().filter(|c| !c.is_whitespace() && *c != '-').collect::<String>().to_uppercase();
    let body = s.strip_prefix("HEARTH").unwrap_or(&s);
    let ok = body.len() == 6 && body.chars().all(|c| matches!(c, 'A'..='H' | 'J'..='N' | 'P'..='Z' | '2'..='9'));
    ok.then(|| format!("HEARTH-{body}"))
}

/// Имя для друзей: без управляющих символов и пробелов по краям, до 32 знаков.
pub fn clean_name(raw: &str) -> Option<String> {
    let s: String = raw.chars().filter(|c| !c.is_control()).collect();
    let s: String = s.trim().chars().take(32).collect();
    let s = s.trim().to_string();
    (!s.is_empty()).then_some(s)
}

fn clean_game(raw: &str) -> String {
    let s: String = raw.chars().filter(|c| !c.is_control()).collect();
    let s: String = s.trim().chars().take(64).collect();
    let s = s.trim().to_string();
    if s.is_empty() { "Minecraft".into() } else { s }
}

fn clean_server(raw: &str) -> Option<String> {
    let s = raw.trim();
    let ok = !s.is_empty()
        && s.len() <= 255
        && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | ':' | '[' | ']' | '_' | '-'));
    ok.then(|| s.to_string())
}

fn unix_now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Время UTC в виде `2026-12-13T10:20:30Z` (для фильтра PostgREST).
fn iso_utc(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    // Дни от 1970-01-01 → дата (алгоритм Говарда Хиннанта).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", rem / 3600, rem % 3600 / 60, rem % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes() {
        assert_eq!(normalize_code("HEARTH-ABC234").as_deref(), Some("HEARTH-ABC234"));
        assert_eq!(normalize_code(" hearth-abc234 ").as_deref(), Some("HEARTH-ABC234"));
        assert_eq!(normalize_code("abc234").as_deref(), Some("HEARTH-ABC234"));
        assert_eq!(normalize_code("HEARTH ABC 234").as_deref(), Some("HEARTH-ABC234"));
        assert_eq!(normalize_code("HEARTH-ABC23"), None);
        assert_eq!(normalize_code("HEARTH-ABC2340"), None);
        // I, O, 0, 1 в кодах не бывает
        assert_eq!(normalize_code("HEARTH-ABCI10"), None);
        assert_eq!(normalize_code("HEARTH-ABC23'"), None);
    }

    #[test]
    fn names() {
        assert_eq!(clean_name("  Стив \n").as_deref(), Some("Стив"));
        assert_eq!(clean_name("\u{7}"), None);
        assert_eq!(clean_name(&"я".repeat(40)).unwrap().chars().count(), 32);
        assert_eq!(clean_game("  "), "Minecraft");
        assert_eq!(clean_server("mc.example.org:25565").as_deref(), Some("mc.example.org:25565"));
        assert_eq!(clean_server("[::1]:25565").as_deref(), Some("[::1]:25565"));
        assert_eq!(clean_server("evil host/x"), None);
    }

    #[test]
    fn iso_dates() {
        assert_eq!(iso_utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(iso_utc(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(iso_utc(1_797_160_830), "2026-12-13T11:20:30Z");
    }

    #[test]
    fn fail_texts() {
        assert_eq!(known_fail("rate_limited"), Some("rate_limited"));
        assert_eq!(known_fail("drop table"), None);
        assert_eq!(Error::Friends("expired").to_string(), "Приглашение устарело: оно действует сутки");
    }

    #[test]
    fn friend_list_row_parses() {
        let row = r#"[{"id":"0b9c1f43-2f7e-4d0a-9a1e-3c5b8f6d7e21","name":"Стив","friend_code":"HEARTH-ABC234",
            "status":"accepted","incoming":false,"created_at":"2026-12-13T10:00:00+00:00",
            "accepted_at":"2026-12-13T10:01:00+00:00","online":true,"activity":"playing",
            "game":"Minecraft 1.21.4","server":null,"last_seen":"2026-12-13T10:02:00+00:00"}]"#;
        let list: Vec<Friend> = serde_json::from_str(row).unwrap();
        assert_eq!(list[0].status, FriendStatus::Accepted);
        let out = serde_json::to_value(&list[0]).unwrap();
        assert_eq!(out["friendCode"], "HEARTH-ABC234");
        assert_eq!(out["status"], "accepted");
        let ev = serde_json::to_value(FriendsEvent::Notice {
            notice: Notice::Invite {
                invite_id: "i".into(),
                user_id: "u".into(),
                name: "Стив".into(),
                invite: InviteKind::Pack,
            },
        })
        .unwrap();
        assert_eq!(ev["type"], "notice");
        assert_eq!(ev["notice"]["kind"], "invite");
        assert_eq!(ev["notice"]["inviteId"], "i");
        assert_eq!(ev["notice"]["invite"], "pack");
    }

    #[test]
    fn ely_shapes() {
        let v = serde_json::to_value(ElyLink::Elsewhere {
            ely_name: "Steve".into(),
            name: "Стив".into(),
            friend_code: "HEARTH-ABC234".into(),
        })
        .unwrap();
        assert_eq!(v["status"], "elsewhere");
        assert_eq!(v["elyName"], "Steve");
        assert_eq!(v["friendCode"], "HEARTH-ABC234");
        assert_eq!(serde_json::to_value(ElyLink::Linked { ely_name: "Steve".into() }).unwrap()["status"], "linked");
        let out = serde_json::to_value(FriendsEvent::SignedOut { moved: true }).unwrap();
        assert_eq!(out, json!({ "type": "signedOut", "moved": true }));
        // Профиль из базы приходит без поля ely.
        let me: Me = serde_json::from_str(r#"{"id":"x","friend_code":"HEARTH-ABC234","name":"Стив"}"#).unwrap();
        assert_eq!(me.ely, None);
        assert_eq!(fail_message("ely_unavailable"), "Ely.by сейчас не отвечает, попробуйте чуть позже");
    }
}

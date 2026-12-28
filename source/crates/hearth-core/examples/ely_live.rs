//! Проверка привязки Ely.by и восстановления на настоящих Supabase и Ely.by (этап 8).
//!
//! Нужен вход в Ely.by в самом лаунчере: пример берёт его из того же хранилища
//! (диспетчер учётных данных), ключ никуда, кроме Ely.by, не уходит. Пароль не нужен.
//!
//!   cargo run -p hearth-core --example ely_live
//!
//! Три анонимных аккаунта: «старый компьютер» (привязывает Ely.by), его друг и «новый
//! компьютер» (восстанавливает). В конце все удаляются. Если этот Ely.by уже привязан к
//! настоящему аккаунту «Друзей», проверка восстановления пропускается: его не трогаем.

use std::sync::Arc;
use std::time::Duration;

use hearth_core::friends::{ElyLink, Friends, FriendsEvent, MemoryStore, Supabase};
use hearth_core::{ElySession, Error, Launcher, Paths};
use tokio::sync::mpsc;

type Rx = mpsc::UnboundedReceiver<FriendsEvent>;

static mut PASSED: u32 = 0;
static mut FAILED: u32 = 0;

fn check(name: &str, ok: bool) {
    // Однопоточная проверка, гонок нет.
    unsafe {
        if ok {
            PASSED += 1;
            println!("✓ {name}");
        } else {
            FAILED += 1;
            println!("✗ {name}");
        }
    }
}

fn service() -> (Friends, Rx) {
    let client = reqwest::Client::builder().user_agent(hearth_core::net::USER_AGENT).build().unwrap();
    let (tx, rx) = mpsc::unbounded_channel();
    let f = Friends::new(Supabase::new(client, Arc::new(MemoryStore::default())), move |e| {
        let _ = tx.send(e);
    });
    tokio::spawn(f.clone().run());
    (f, rx)
}

async fn wait<T>(rx: &mut Rx, secs: u64, mut pick: impl FnMut(&FriendsEvent) -> Option<T>) -> Option<T> {
    let end = tokio::time::Instant::now() + Duration::from_secs(secs);
    loop {
        match tokio::time::timeout_at(end, rx.recv()).await {
            Ok(Some(e)) => {
                if let Some(v) = pick(&e) {
                    return Some(v);
                }
            }
            _ => return None,
        }
    }
}

fn keyring_entry() -> keyring::Entry {
    keyring::Entry::new("Hearth Launcher", "ely.by").expect("хранилище входа")
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt().with_env_filter("hearth_core=info").init();

    let Some(stored) = keyring_entry().get_password().ok().and_then(|t| serde_json::from_str::<ElySession>(&t).ok())
    else {
        println!("Нет входа в Ely.by: войдите в Ely.by в лаунчере (Настройки) и запустите снова.");
        std::process::exit(2);
    };
    let root = std::env::temp_dir().join(format!("hearth-ely-live-{}", std::process::id()));
    let launcher = Launcher::new(Paths::new(root.clone())).unwrap();
    let session = launcher.ely_ready(&stored).await.expect("вход Ely.by действует");
    if session.access_token != stored.access_token {
        // Ely.by выдал новый ключ, старый больше не работает: вернуть лаунчеру новый.
        keyring_entry().set_password(&serde_json::to_string(&session).unwrap()).expect("сохранить вход");
    }
    let name = session.name.clone();
    println!("Ely.by: {name}");

    let (old, mut r_old) = service();
    let (friend, _r_friend) = service();
    let (new, _r_new) = service();
    let me_old = old.sign_in("Тест старый ПК").await.expect("вход «старый»");
    let me_friend = friend.sign_in("Тест друг").await.expect("вход «друг»");
    let me_new = new.sign_in("Тест новый ПК").await.expect("вход «новый»");

    let join = |sid: String| {
        let (launcher, session) = (&launcher, &session);
        async move { launcher.ely_join(session, &sid).await }
    };

    // Без join база спрашивает Ely.by и получает отказ: заодно видно, что база ходит в сеть.
    match old.link_ely(&name, |_| async { Ok(()) }).await {
        Err(Error::Friends("ely_not_verified")) => check("без join — не подтверждено", true),
        Err(Error::Friends("ely_unavailable")) => {
            check("база достучалась до Ely.by (расширение http включено?)", false);
        }
        other => check(&format!("без join — не подтверждено (вышло {other:?})"), false),
    }

    match old.link_ely(&name, join).await {
        Ok(ElyLink::Linked { ely_name }) => {
            check("привязано", ely_name.eq_ignore_ascii_case(&name));
            let me = old.refresh().await.unwrap().me.unwrap();
            check("в профиле видна привязка", me.ely.as_deref().is_some_and(|n| n.eq_ignore_ascii_case(&name)));
            restore(&old, &mut r_old, &friend, &new, &me_old.id, &me_old.friend_code, &me_friend.friend_code, &me_new.id, &name, join).await;
        }
        Ok(ElyLink::Elsewhere { name: real, friend_code, .. }) => {
            println!("Этот Ely.by уже привязан к аккаунту «{real}» ({friend_code}): восстановление не проверяю, чтобы его не тронуть.");
            let _ = old.delete_account().await;
        }
        Err(e) => {
            check(&format!("привязка: {e}"), false);
            let _ = old.delete_account().await;
        }
    }

    let _ = new.delete_account().await;
    let _ = friend.delete_account().await;
    let _ = std::fs::remove_dir_all(&root);
    let (p, f) = unsafe { (PASSED, FAILED) };
    println!("\n{p} проверок прошло, {f} не прошло");
    std::process::exit(if f == 0 { 0 } else { 1 });
}

#[allow(clippy::too_many_arguments)]
async fn restore<F, Fut>(
    old: &Friends,
    r_old: &mut Rx,
    friend: &Friends,
    new: &Friends,
    old_id: &str,
    old_code: &str,
    friend_code: &str,
    new_id: &str,
    name: &str,
    join: F,
) where
    F: FnOnce(String) -> Fut,
    Fut: std::future::Future<Output = hearth_core::Result<()>>,
{
    old.add_friend(friend_code).await.expect("заявка другу");
    friend.accept_friend(old_id).await.expect("друг принял");

    match new.link_ely(name, join).await {
        Ok(ElyLink::Elsewhere { friend_code, name: n, .. }) => {
            check("новый компьютер нашёл старый аккаунт", friend_code == old_code && n == "Тест старый ПК");
        }
        other => {
            check(&format!("новый компьютер нашёл старый аккаунт (вышло {other:?})"), false);
            let _ = old.delete_account().await;
            return;
        }
    }
    // Канал старого должен быть подключён, чтобы услышать account_moved.
    tokio::time::sleep(Duration::from_secs(2)).await;

    let me = new.restore_ely().await.expect("восстановление");
    check("код друга перешёл", me.friend_code == old_code);
    check("имя перешло", me.name == "Тест старый ПК");
    check("привязка перешла", me.ely.as_deref().is_some_and(|n| n.eq_ignore_ascii_case(name)));
    let moved = wait(r_old, 15, |e| matches!(e, FriendsEvent::SignedOut { moved: true }).then_some(())).await;
    check("старый лаунчер вышел с пометкой «перенесён»", moved.is_some());
    check("старый аккаунт больше не работает", old.refresh().await.is_err());

    let list = friend.refresh().await.expect("список друга").friends;
    check(
        "у друга вместо старого — новый, с прежним именем",
        list.len() == 1 && list[0].id == new_id && list[0].name == "Тест старый ПК",
    );
    let me = new.unlink_ely().await.expect("отвязка");
    check("отвязка", me.ely.is_none());
}

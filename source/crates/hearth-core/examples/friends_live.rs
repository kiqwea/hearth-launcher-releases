//! Проверка «Друзей» на настоящем проекте Supabase: два анонимных пользователя,
//! заявка, дружба, статус, приглашение, переподключение канала, обновление ключа,
//! перезапуск лаунчера с тем же хранилищем, выход из сети. В конце оба аккаунта удаляются.
//!
//!   cargo run -p hearth-core --example friends_live

use std::sync::Arc;
use std::time::Duration;

use hearth_core::friends::{
    Activity, Friends, FriendsEvent, InviteKind, MemoryStore, Notice, SessionStore, Supabase,
};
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

fn service(store: Arc<MemoryStore>) -> (Friends, Rx) {
    let client = reqwest::Client::builder().user_agent(hearth_core::net::USER_AGENT).build().unwrap();
    let (tx, rx) = mpsc::unbounded_channel();
    let f = Friends::new(Supabase::new(client, store), move |e| {
        let _ = tx.send(e);
    });
    tokio::spawn(f.clone().run());
    (f, rx)
}

/// Ждать событие, для которого `pick` вернёт `Some`. Остальные пропускаются.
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

fn connected(e: &FriendsEvent) -> Option<()> {
    matches!(e, FriendsEvent::Connection { online: true }).then_some(())
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt().with_env_filter("hearth_core=info").init();

    let store_a = Arc::new(MemoryStore::default());
    let store_b = Arc::new(MemoryStore::default());
    let (a, mut ra) = service(store_a.clone());
    let (b, mut rb) = service(store_b.clone());

    let me_a = a.sign_in("Тест А").await.expect("вход А");
    let me_b = b.sign_in("  Тест Б\n").await.expect("вход Б");
    check("коды друга выданы", me_a.friend_code.starts_with("HEARTH-") && me_b.friend_code.starts_with("HEARTH-"));
    check("имя очищено", me_b.name == "Тест Б");
    check("сессия сохранена", store_a.load().is_some_and(|s| s.user_id == me_a.id));

    check("канал А подключён", wait(&mut ra, 20, connected).await.is_some());
    check("канал Б подключён", wait(&mut rb, 20, connected).await.is_some());

    let result = scenario(&a, &mut ra, &b, &mut rb, &me_a.id, &me_b, store_a.clone()).await;

    // Уборка: удаляем то, что осталось.
    let a2 = result;
    if let Err(e) = a2.delete_account().await {
        println!("! не удалось удалить А: {e}");
    }
    if let Err(e) = b.delete_account().await {
        println!("! не удалось удалить Б: {e}");
    }
    check("после удаления хранилище пусто", store_a.load().is_none() && store_b.load().is_none());

    let (p, f) = unsafe { (PASSED, FAILED) };
    println!("\n{p} прошло, {f} не прошло");
    std::process::exit(if f == 0 { 0 } else { 1 });
}

/// Возвращает действующую службу А (после «перезапуска» это новая).
async fn scenario(
    a: &Friends,
    ra: &mut Rx,
    b: &Friends,
    rb: &mut Rx,
    id_a: &str,
    me_b: &hearth_core::friends::Me,
    store_a: Arc<MemoryStore>,
) -> Friends {
    // ── заявка ──
    let bad = a.add_friend("HEARTH-ZZZZZ").await;
    check("кривой код не уходит в базу", matches!(bad, Err(hearth_core::Error::Friends("bad_code"))));
    let unknown = a.add_friend("hearth-zzzzzz").await;
    check("неизвестный код → «не найден»", matches!(unknown, Err(hearth_core::Error::Friends("unknown_code"))));
    let own = a.add_friend(&a.me().await.unwrap().friend_code).await;
    check("свой код → ошибка self", matches!(own, Err(hearth_core::Error::Friends("self"))));

    let added = a.add_friend(&me_b.friend_code.to_lowercase()).await;
    check("заявка А→Б", added.as_ref().is_ok_and(|x| x.name == "Тест Б"));
    let again = a.add_friend(&me_b.friend_code).await;
    check("повторная заявка → request_exists", matches!(again, Err(hearth_core::Error::Friends("request_exists"))));
    let req = wait(rb, 10, |e| match e {
        FriendsEvent::Notice { notice: Notice::FriendRequest { user_id, name } } => Some((user_id.clone(), name.clone())),
        _ => None,
    })
    .await;
    check("Б получил уведомление о заявке с именем", req.as_ref().is_some_and(|(id, n)| id == id_a && n == "Тест А"));
    let snap = b.snapshot().await;
    check("у Б входящая заявка в списке", snap.friends.iter().any(|f| f.id == id_a && f.incoming));

    // ── дружба ──
    check("Б принимает", b.accept_friend(id_a).await.is_ok());
    let acc = wait(ra, 10, |e| match e {
        FriendsEvent::Notice { notice: Notice::FriendAccepted { name, .. } } => Some(name.clone()),
        _ => None,
    })
    .await;
    check("А получил «заявку приняли»", acc.as_deref() == Some("Тест Б"));

    // ── статус ──
    a.set_activity(Activity::Playing { game: "Minecraft 1.21.4 · Fabric".into(), server: Some("mc.example.org".into()) });
    let playing = wait(rb, 15, |e| match e {
        FriendsEvent::Friends { friends } => friends
            .iter()
            .find(|f| f.id == id_a && f.activity.as_deref() == Some("playing"))
            .map(|f| (f.online, f.game.clone(), f.server.clone())),
        _ => None,
    })
    .await;
    check(
        "Б видит, что А играет и где",
        playing
            == Some((true, Some("Minecraft 1.21.4 · Fabric".into()), Some("mc.example.org".into()))),
    );

    // ── приглашение ──
    let inv = a.send_invite(&me_b.id, InviteKind::Pack, Some("HEARTHPACK1:abc_DEF-1"), None).await;
    check("А шлёт приглашение", inv.is_ok());
    let inv = inv.unwrap_or_default();
    let got = wait(rb, 10, |e| match e {
        FriendsEvent::Notice { notice: Notice::Invite { invite_id, name, invite, .. } } => {
            Some((invite_id.clone(), name.clone(), *invite))
        }
        _ => None,
    })
    .await;
    check("Б получил приглашение", got == Some((inv.clone(), "Тест А".into(), InviteKind::Pack)));
    let snap = b.snapshot().await;
    check(
        "приглашение у Б входящее, с кодом сборки",
        snap.invites.iter().any(|i| i.id == inv && i.incoming && i.pack_code.as_deref() == Some("HEARTHPACK1:abc_DEF-1")),
    );
    check("Б принимает приглашение", b.answer_invite(&inv, true).await.is_ok());
    let ans = wait(ra, 10, |e| match e {
        FriendsEvent::Notice { notice: Notice::InviteAnswered { invite_id, accepted, name, .. } } => {
            Some((invite_id.clone(), *accepted, name.clone()))
        }
        _ => None,
    })
    .await;
    check("А узнал, что приглашение приняли", ans == Some((inv.clone(), true, "Тест Б".into())));
    let twice = b.answer_invite(&inv, true).await;
    check("повторный ответ → not_found", matches!(twice, Err(hearth_core::Error::Friends("not_found"))));

    // ── переподключение канала ──
    b.reconnect();
    check("Б переподключился", wait(rb, 30, connected).await.is_some());
    a.set_activity(Activity::Online);
    let back = wait(rb, 15, |e| match e {
        FriendsEvent::Friends { friends } => {
            friends.iter().find(|f| f.id == id_a && f.activity.as_deref() == Some("online")).map(|_| ())
        }
        _ => None,
    })
    .await;
    check("после переподключения статусы доходят", back.is_some());

    // ── обновление ключа ──
    let before = store_a.load().map(|s| s.refresh_token);
    a.debug_expire_token().await;
    println!("  ждём проверку ключа каналом (до 40 с)…");
    tokio::time::sleep(Duration::from_secs(35)).await;
    let after = store_a.load().map(|s| s.refresh_token);
    check("ключ обновлён и новый ключ обновления сохранён", before.is_some() && after.is_some() && before != after);
    let inv2 = b.send_invite(id_a, InviteKind::Server, None, Some("play.example.org:25565")).await;
    let got2 = wait(ra, 10, |e| match e {
        FriendsEvent::Notice { notice: Notice::Invite { invite, .. } } => Some(*invite),
        _ => None,
    })
    .await;
    check("канал А жив после смены ключа", inv2.is_ok() && got2 == Some(InviteKind::Server));
    check("Б отзывает приглашение", b.cancel_invite(&inv2.unwrap_or_default()).await.is_ok());

    // ── перезапуск лаунчера: та же сессия из хранилища ──
    a.shutdown().await;
    let off = wait(rb, 10, |e| match e {
        FriendsEvent::Friends { friends } => friends.iter().find(|f| f.id == id_a && !f.online).map(|_| ()),
        _ => None,
    })
    .await;
    check("Б видит, что А вышел", off.is_some());

    let (a2, mut ra2) = service(store_a.clone());
    check("после перезапуска вход сохранён", a2.signed_in());
    check("тот же аккаунт", a2.me().await.is_ok_and(|m| m.id == id_a));
    check("канал после перезапуска", wait(&mut ra2, 20, connected).await.is_some());
    let on = wait(rb, 15, |e| match e {
        FriendsEvent::Friends { friends } => friends.iter().find(|f| f.id == id_a && f.online).map(|_| ()),
        _ => None,
    })
    .await;
    check("Б снова видит А в сети", on.is_some());
    let snap = a2.refresh().await;
    check("список друзей у А после перезапуска", snap.is_ok_and(|s| s.friends.iter().any(|f| f.id == me_b.id)));

    // ── удаление друга ──
    check("А удаляет Б из друзей", a2.remove_friend(&me_b.id).await.is_ok());
    let gone = wait(rb, 10, |e| match e {
        FriendsEvent::Friends { friends } => (!friends.iter().any(|f| f.id == id_a)).then_some(()),
        _ => None,
    })
    .await;
    check("у Б А пропал из списка", gone.is_some());
    a2
}

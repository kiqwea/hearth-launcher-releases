//! Запуск игры из консоли, без интерфейса. Нужен для проверки ядра.
//!
//! ```text
//! cargo run -p hearth-core --example play -- <версия|latest> <ник> [--fabric|--forge|--neoforge] [--opt] [--smoke] [--server адрес]
//! ```
//!
//! С загрузчиком игра запускается через сборку `instances\test-…`, как в
//! приложении; `--opt` ставит Sodium + Iris.
//!
//! С `--smoke` игра закрывается сама, как только дойдёт до главного меню
//! (запустится звуковой движок), и пример завершается с кодом 0.

use std::io::Write;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use hearth_core::{Account, LaunchOptions, Launcher, Loader, LogLine, Paths, Progress, ServerAddr, Stage};

static BROKEN: std::sync::OnceLock<Arc<AtomicBool>> = std::sync::OnceLock::new();

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(std::env::var("RUST_LOG").unwrap_or_else(|_| "hearth_core=info".into()))
        .init();

    let args: Vec<String> = std::env::args().skip(1).collect();
    let smoke = args.iter().any(|a| a == "--smoke");
    let positional: Vec<&String> = args.iter().filter(|a| !a.starts_with("--")).collect();
    let version = positional.first().map(|s| s.as_str()).unwrap_or("latest");
    let nick = positional.get(1).map(|s| s.as_str()).unwrap_or("Steve");
    let loader = args.iter().find_map(|a| match a.as_str() {
        "--fabric" => Some(Loader::Fabric),
        "--forge" => Some(Loader::Forge),
        "--neoforge" => Some(Loader::NeoForge),
        _ => None,
    });
    let opt = args.iter().any(|a| a == "--opt");

    if let Err(e) = run(version, nick, smoke, loader, opt).await {
        eprintln!("\nОшибка: {e}");
        std::process::exit(1);
    }
}

async fn run(version: &str, nick: &str, smoke: bool, loader: Option<Loader>, opt: bool) -> hearth_core::Result<()> {
    // `--server <адрес>`: зайти на сервер сразу после запуска.
    let server = std::env::args().skip_while(|a| a != "--server").nth(1).and_then(|a| ServerAddr::parse(&a));
    // HEARTH_ROOT — другая папка данных (например, копия для проверки очистки).
    let paths = match std::env::var_os("HEARTH_ROOT") {
        Some(root) => Paths::new(root.into()),
        None => Paths::from_system()?,
    };
    let launcher = Launcher::new(paths)?;
    let version = if version == "latest" {
        launcher.manifest().await?.latest.release
    } else {
        version.to_string()
    };
    println!("Версия {version}, ник {nick}, данные в {}", launcher.paths().root().display());

    let last = std::sync::Mutex::new(Instant::now() - Duration::from_secs(1));
    let progress = move |p: Progress| {
        let mut last = last.lock().unwrap();
        let finished = p.total > 0 && p.done >= p.total;
        if last.elapsed() < Duration::from_millis(250) && !finished {
            return;
        }
        *last = Instant::now();
        let mb = |b: u64| b as f64 / 1_048_576.0;
        match p.stage {
            Stage::Java | Stage::Files if p.total > 0 => {
                print!("\r{:?}: {:.1} / {:.1} МБ        ", p.stage, mb(p.done), mb(p.total))
            }
            stage => print!("\r{stage:?}...                         "),
        }
        let _ = std::io::stdout().flush();
    };

    let reached_menu = Arc::new(AtomicBool::new(false));
    let flag = reached_menu.clone();
    // Forge и NeoForge при несовместимых модах не падают, а показывают экран ошибки.
    let broken = Arc::new(AtomicBool::new(false));
    BROKEN.set(broken.clone()).expect("run once");
    let on_log = Arc::new(move |line: LogLine| {
        if ["Missing or unsupported mandatory dependencies", "failed to load correctly", "Incompatible mods found"]
            .iter()
            .any(|t| line.text.contains(t))
        {
            broken.store(true, Ordering::SeqCst);
        }
        if line.text.contains("Sound engine started") {
            flag.store(true, Ordering::SeqCst);
        }
        if let Some(event) = hearth_core::server::event_from_log(&line.text) {
            println!("[сервер] {event:?}");
        }
        println!("[игра] {}", line.text);
    });

    // `--modpack <проект Modrinth>`: поставить модпак и запустить его.
    if let Some(project) = std::env::args().skip_while(|a| a != "--modpack").nth(1) {
        let mut inst = launcher.install_modpack(&project, &progress).await?;
        println!("\nМодпак «{}»: {} · {:?} {:?}", inst.name, inst.game_version, inst.loader, inst.loader_version);
        let mods = launcher.list_mods(&inst.id).await?;
        println!("Модов: {}", mods.len());
        let mut game = launcher
            .launch_instance(&mut inst, Account::offline(nick)?, 6144, Some("ru_ru"), server, &progress, on_log)
            .await?;
        return wait_menu(&mut game, &reached_menu, &version, smoke).await;
    }

    // HEARTH_MEMORY — память игры в МБ: сборке на сотни модов трёх гигабайт мало.
    let memory = std::env::var("HEARTH_MEMORY").ok().and_then(|m| m.parse().ok()).unwrap_or(3072);
    let started = Instant::now();
    let mut game = match loader {
        // Без загрузчика: просто версия в тестовой папке.
        None => {
            let opts = LaunchOptions {
                version_id: version.clone(),
                game_dir: launcher.paths().instances_dir().join("test"),
                account: Account::offline(nick)?,
                memory_mb: memory,
                jvm_args: Vec::new(),
                resolution: None,
                server: server.clone(),
            };
            launcher.launch(&opts, &progress, on_log).await?
        }
        // С загрузчиком: через сборку, как это делает приложение.
        Some(loader) => {
            let name = format!("test {version} {}", loader.title());
            let existing = std::env::args().skip_while(|a| a != "--instance").nth(1);
            let mut inst = match existing {
                // Уже существующая сборка, как есть (её версия и моды).
                Some(id) => launcher.instance(&id).await?,
                None => {
                    let mut inst = match launcher.instances().await?.into_iter().find(|i| i.name == name) {
                        Some(i) => i,
                        None => launcher.create_instance(&name, &version, loader).await?,
                    };
                    inst.optimization = opt;
                    launcher.save_instance(&inst).await?;
                    inst
                }
            };
            let game = launcher
                .launch_instance(&mut inst, Account::offline(nick)?, memory, Some("ru_ru"), server.clone(), &progress, on_log)
                .await?;
            let mods = launcher.list_mods(&inst.id).await?;
            println!(
                "\nМоды сборки: {:?}",
                mods.iter().map(|m| m.meta.title.as_str()).collect::<Vec<_>>()
            );
            game
        }
    };
    println!("\nИгра запущена за {:.1} с, pid {:?}", started.elapsed().as_secs_f32(), game.pid);
    wait_menu(&mut game, &reached_menu, &version, smoke).await
}

async fn wait_menu(
    game: &mut hearth_core::Game,
    reached_menu: &AtomicBool,
    version: &str,
    smoke: bool,
) -> hearth_core::Result<()> {
    if !smoke {
        let status = game.child.wait().await?;
        println!("Игра завершилась: {status}");
        return Ok(());
    }

    let deadline = Instant::now() + Duration::from_secs(240);
    loop {
        if BROKEN.get().is_some_and(|b| b.load(Ordering::SeqCst)) {
            let _ = game.child.kill().await;
            return Err(hearth_core::Error::other("загрузчик не принял моды (см. лог)"));
        }
        if reached_menu.load(Ordering::SeqCst) {
            println!("\nSMOKE OK: {version} дошла до главного меню, закрываю игру");
            let _ = game.child.kill().await;
            return Ok(());
        }
        if let Some(status) = game.child.try_wait()? {
            return Err(hearth_core::Error::other(format!("игра завершилась раньше меню: {status}")));
        }
        if Instant::now() > deadline {
            let _ = game.child.kill().await;
            return Err(hearth_core::Error::other("игра не дошла до меню за 4 минуты"));
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

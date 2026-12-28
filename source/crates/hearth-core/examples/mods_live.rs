//! Проверка модов и модпаков на настоящем Modrinth, во временной папке:
//! `cargo run -p hearth-core --example mods_live [часть]`. Игру не запускает.
//! `HEARTH_ROOT=копия … mods_live update|undo|culprit <id сборки>` — то же с готовой сборкой.

use hearth_core::{ContentKind, Launcher, Loader, Paths, Retarget, modrinth};

/// `HEARTH_ROOT` — своя папка данных: она и готовые сборки в ней остаются.
fn keep() -> bool {
    std::env::var_os("HEARTH_ROOT").is_some()
}

type Res<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// Кладёт в сборку предпоследний релиз каждого мода, как будто игрок давно не обновлялся.
async fn put_old(l: &Launcher, id: &str, loader: &str, game: &str, slugs: &[&str]) -> Res {
    let dir = l.mods_dir(id);
    for slug in slugs {
        let list = modrinth::project_versions(l.http(), slug, &[loader], Some(game)).await?;
        let releases: Vec<_> = list.iter().filter(|v| v.is_release()).collect();
        let v = releases.get(3.min(releases.len().saturating_sub(1))).copied().or(list.last()).ok_or("нет версий")?;
        let f = v.primary_file().ok_or("нет файла")?;
        l.http().download(&f.url, &dir.join(&f.filename), None, |_, _| {}).await?;
        println!("  старый {slug}: {}", v.version_number);
    }
    Ok(())
}

fn files(l: &Launcher, id: &str) -> Vec<(String, u64)> {
    let mut out: Vec<_> = std::fs::read_dir(l.mods_dir(id))
        .map(|d| d.flatten().map(|e| (e.file_name().to_string_lossy().into_owned(), e.metadata().map_or(0, |m| m.len()))).collect())
        .unwrap_or_default();
    out.sort();
    out
}

async fn updates(l: &Launcher, loader: Loader, game: &str, slugs: &[&str]) -> Res {
    println!("\n== {loader:?} {game}: обновить и вернуть");
    let inst = l.create_instance("upd", game, loader).await?;
    put_old(l, &inst.id, loader.modrinth().unwrap(), game, slugs).await?;
    l.list_content(&inst.id, ContentKind::Mod).await?;
    let before = files(l, &inst.id);
    println!("  предложено: {:?}", l.mod_updates(&inst).await?.iter().map(|u| format!("{} → {}", u.title, u.to)).collect::<Vec<_>>());
    let report = l.update_mods(&inst).await?;
    println!("  обновлено {:?}\n  оставлено {:?}", report.updated, report.skipped);
    println!("  файлы: {:?}", files(l, &inst.id).into_iter().map(|f| f.0).collect::<Vec<_>>());
    println!("  предложено снова: {}", l.mod_updates(&inst).await?.len());
    // Сборку оставили, чтобы запустить её примером `play`.
    if keep() {
        return Ok(());
    }
    if let Some(undo) = l.mod_update_undo(&inst).await {
        println!("  возврат {} модов: {:?}", undo.mods, l.undo_mod_update(&inst).await?);
        assert_eq!(files(l, &inst.id), before, "после возврата файлы те же");
        assert!(l.mod_updates(&inst).await?.is_empty(), "отменённое снова не предлагаем");
    }
    Ok(())
}

/// Сборка с оптимизацией, потом та же сборка на другой версии игры (без установки самой игры).
async fn optimized(l: &Launcher, loader: Loader, game: &str, next: &str) -> Res {
    let mut inst = l.create_instance("opt", game, loader).await?;
    l.ensure_optimization(&inst, &|_| {}).await?;
    let fixed = l.reconcile_mods(&inst).await?;
    let names = |f: Vec<(String, u64)>| f.into_iter().map(|f| f.0).collect::<Vec<_>>();
    println!("\n== {loader:?} {game}: {:?} (починено {fixed:?})", names(files(l, &inst.id)));
    inst.switch_to(next.into(), loader);
    l.save_instance(&inst).await?;
    let off = l.retarget_mods(&inst, Retarget::All).await?;
    l.ensure_optimization(&inst, &|_| {}).await?;
    let fixed = l.reconcile_mods(&inst).await?;
    println!("  → {next}: {:?} (выключено {off:?}, починено {fixed:?})", names(files(l, &inst.id)));
    Ok(())
}

/// «Обновить все» у готовой сборки из `HEARTH_ROOT` (только на копии своей папки!).
/// `undo` — вместо этого отменить.
async fn existing(l: &Launcher, id: &str, undo: bool) -> Res {
    let inst = l.instance(id).await?;
    if undo {
        println!("возвращено: {}", l.undo_mod_update(&inst).await?.len());
        return Ok(());
    }
    println!("предложено: {}", l.mod_updates(&inst).await?.len());
    let started = std::time::Instant::now();
    let report = l.update_mods(&inst).await?;
    println!("за {:.0} с обновлено {}: {:?}", started.elapsed().as_secs_f32(), report.updated.len(), report.updated);
    println!("оставлено {}: {:?}", report.skipped.len(), report.skipped);
    println!("предложено снова: {}", l.mod_updates(&inst).await?.len());
    Ok(())
}

/// Подготовка к запуску: версию сменили до первого запуска, а Fabric Loader устарел.
async fn prepare(l: &Launcher) -> Res {
    let mut inst = l.create_instance("prep", "1.21.4", Loader::Fabric).await?;
    l.install_content(&inst, ContentKind::Mod, "lithium").await?;
    println!("\n== 1.21.4: {:?}", files(l, &inst.id).into_iter().map(|f| f.0).collect::<Vec<_>>());
    inst.switch_to("1.21.1".into(), Loader::Fabric);
    l.save_instance(&inst).await?;
    let (id, changes) = l.prepare_instance(&mut inst, &|_| {}).await?;
    let now = files(l, &inst.id);
    println!("  → 1.21.1: {id}, {changes:?}, {:?}", now.iter().map(|f| &f.0).collect::<Vec<_>>());
    assert!(now.iter().all(|f| f.0.contains("1.21.1")), "все моды под новую игру");

    let old = l.install_loader("1.21.1", Loader::Fabric, Some("0.15.11"), &|_| {}).await?;
    if let Some(i) = &mut inst.installed {
        i.version_id = old.clone();
    }
    l.save_instance(&inst).await?;
    let _ = std::fs::remove_file(l.instance_dir(&inst.id).join("hearth-mods-checked.txt"));
    let (id, _) = l.prepare_instance(&mut inst, &|_| {}).await?;
    println!("  загрузчик {old} → {id}");
    Ok(())
}

async fn install(l: &Launcher, loader: Loader, game: &str, slug: &str) -> Res {
    let inst = l.create_instance("one", game, loader).await?;
    println!("\n== {loader:?} {game}: поставить {slug}: {:?}", l.install_content(&inst, ContentKind::Mod, slug).await?);
    Ok(())
}

/// Ставит старую версию модпака, меняет кое-что руками игрока и обновляет.
async fn pack(l: &Launcher, slug: &str, game: &str, back: usize) -> Res {
    println!("\n== модпак {slug}");
    let list = modrinth::project_versions(l.http(), slug, &["fabric", "forge", "neoforge"], None).await?;
    let old: Vec<_> = list.iter().filter(|v| v.is_release() && v.game_versions.iter().any(|g| g == game)).collect();
    let v = old.get(back).or(old.last()).ok_or("нет версий")?;
    let f = v.primary_file().ok_or("нет файла")?;
    let path = l.paths().cache_dir().join("old.mrpack");
    l.http().download(&f.url, &path, None, |_, _| {}).await?;
    let mut inst = l.install_mrpack(&path, &|_| {}).await?;
    inst.modpack_project = Some(v.project_id.clone());
    inst.modpack_version = Some(v.id.clone());
    inst.modpack_version_name = Some(v.version_number.clone());
    l.save_instance(&inst).await?;
    let mods = l.list_mods(&inst.id).await?;
    println!("  {} на {} {:?}, модов {}", v.version_number, inst.game_version, inst.loader, mods.len());
    let known: Vec<_> = mods.iter().filter(|m| m.meta.project_id.is_some() && m.enabled).collect();
    let (gone, off) = (known[0], known[1]);
    println!("  удаляю {}, выключаю {}", gone.meta.title, off.meta.title);
    l.remove_content(&inst.id, ContentKind::Mod, &gone.file).await?;
    l.set_content_enabled(&inst.id, ContentKind::Mod, &off.file, false).await?;
    let Some(update) = l.modpack_update(&inst).await? else {
        println!("  обновления нет");
        return Ok(());
    };
    println!("  обновление {} (игра {:?})", update.version, update.game_version);
    l.update_modpack(&mut inst, &|_| {}).await?;
    let after = l.list_mods(&inst.id).await?;
    let find = |p: &Option<String>| after.iter().find(|m| m.meta.project_id == *p);
    println!(
        "  стало {} на {} {:?}, модов {}; удалённый вернулся: {}; выключенный: {:?}",
        inst.modpack_version_name.as_deref().unwrap_or_default(),
        inst.game_version,
        inst.loader,
        after.len(),
        find(&gone.meta.project_id).is_some(),
        find(&off.meta.project_id).map(|m| m.enabled),
    );
    let mut projects: Vec<_> = after.iter().filter(|m| m.enabled).filter_map(|m| m.meta.project_id.clone()).collect();
    let total = projects.len();
    projects.sort();
    projects.dedup();
    println!("  одинаковых модов: {}", total - projects.len());
    Ok(())
}

#[tokio::main]
async fn main() -> Res {
    tracing_subscriber::fmt().with_env_filter("hearth_core=info").init();
    let root = match std::env::var_os("HEARTH_ROOT") {
        Some(root) => root.into(),
        None => std::env::temp_dir().join(format!("hearth-mods-live-{}", std::process::id())),
    };
    let l = Launcher::new(Paths::new(root.clone()))?;
    // Без аргумента — всё по очереди, с аргументом — одна часть (их можно запускать разом).
    let only = std::env::args().nth(1);
    let part = |name: &str| only.as_deref().is_none_or(|o| o == name);
    let result = async {
        if part("game") {
            optimized(&l, Loader::Fabric, "26.1.1", "26.1.2").await?;
            optimized(&l, Loader::Fabric, "1.21.1", "1.15.2").await?;
            optimized(&l, Loader::NeoForge, "1.21.4", "1.21.1").await?;
        }
        // Кого лаунчер назовёт виновником последнего вылета (ничего не меняет).
        if let (true, Some(id)) = (only.as_deref() == Some("culprit"), std::env::args().nth(2)) {
            println!("{:#?}", l.find_culprit(&id, &[]).await);
            return Ok(());
        }
        if let Some((undo, id)) = std::env::args().nth(2).map(|id| (only.as_deref() == Some("undo"), id)) {
            return existing(&l, &id, undo).await;
        }
        if part("prepare") {
            prepare(&l).await?;
        }
        if part("install") {
            install(&l, Loader::Fabric, "1.21.1", "modmenu").await?;
            install(&l, Loader::NeoForge, "1.21.1", "sodium-extra").await?;
        }
        if part("fabric") {
            let mods = ["sodium", "iris", "reeses-sodium-options", "sodium-extra", "fabric-api", "lithium", "modmenu", "entityculling"];
            updates(&l, Loader::Fabric, "1.21.1", &mods).await?;
        }
        if part("neoforge") {
            let mods = ["sodium", "iris", "sodium-extra", "jei", "architectury-api", "geckolib"];
            updates(&l, Loader::NeoForge, "1.21.1", &mods).await?;
        }
        if part("forge") {
            updates(&l, Loader::Forge, "1.20.1", &["jei", "architectury-api", "cloth-config", "geckolib", "jade"]).await?;
        }
        if part("pack") {
            pack(&l, "fabulously-optimized", "1.21.1", 3).await?;
        }
        if part("pack2") {
            pack(&l, "cobblemon-fabric", "1.21.1", 2).await?;
        }
        Ok(())
    }
    .await;
    if !keep() {
        let _ = std::fs::remove_dir_all(&root);
    }
    result
}

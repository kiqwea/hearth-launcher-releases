//! Проверка очистки из консоли.
//!
//! ```text
//! cargo run -p hearth-core --example cleanup -- [--root <папка>] [--now] [--apply]
//! ```
//!
//! По умолчанию — папка лаунчера и только подсчёт (ничего не удаляется).
//! `--now` — без двух недель ожидания; `--apply` — удалить по-настоящему.

use std::time::Duration;

use hearth_core::cleanup::GRACE;
use hearth_core::{Launcher, Paths};

#[tokio::main]
async fn main() -> hearth_core::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let paths = match args.iter().position(|a| a == "--root") {
        Some(i) => Paths::new(args[i + 1].clone().into()),
        None => Paths::from_system()?,
    };
    let grace = if args.iter().any(|a| a == "--now") { Duration::ZERO } else { GRACE };
    let apply = args.iter().any(|a| a == "--apply");
    let launcher = Launcher::new(paths)?;
    let mb = |b: u64| b / 1_048_576;

    let usage = launcher.disk_usage().await?;
    println!(
        "Всего {} МБ, сборки {} МБ, не нужно сборкам {} МБ",
        mb(usage.total),
        mb(usage.instances),
        mb(usage.unused)
    );
    let report = launcher.cleanup(grace, !apply).await?;
    println!(
        "{} {} МБ: {:?}",
        if apply { "Удалено" } else { "Удалилось бы" },
        mb(report.freed),
        report.removed
    );
    Ok(())
}

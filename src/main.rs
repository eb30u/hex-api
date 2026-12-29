#![cfg_attr(all(target_os = "windows", not(test)), windows_subsystem = "windows")]

mod audio;
mod cloud;
mod config;
mod dictation;
mod gap;
mod hud;
mod live;
mod local;
mod offline;
mod picker;
mod proxy;
mod runtime;
mod sound;
mod win;

use std::fs::OpenOptions;
use std::sync::atomic::{AtomicBool, Ordering};

use color_eyre::Result;

use tracing_subscriber::EnvFilter;

use crate::config::Config;
use crate::win::instance::SingleInstance;

static SHUTDOWN: AtomicBool = AtomicBool::new(false);

fn main() -> Result<()> {
    color_eyre::install()?;
    init_logging();

    let Some(_instance) = SingleInstance::claim()? else {
        tracing::info!("hex-api is already running; exiting duplicate launch");
        return Ok(());
    };

    let config = Config::load()?;
    let hud_position = config.hud.position;
    SHUTDOWN.store(false, Ordering::Release);

    let hud = hud::install(hud_position)?;
    // Local preview for measuring the UI without opening the microphone or a cloud session.
    if std::env::args_os().any(|arg| arg == "--preview-hud") {
        let preview = hud.clone();
        std::thread::spawn(move || {
            use std::thread::sleep;
            use std::time::Duration;
            sleep(Duration::from_millis(850));
            let t = std::time::Instant::now();
            preview.begin();
            sleep(Duration::from_millis(100));
            preview.send(hud::HudEvent::Started);
            preview.show("آزمایش محلی نوار متن • Hex API");
            sleep(Duration::from_millis(1050));
            preview.end();
            preview.send(hud::HudEvent::Cancelled);
            tracing::info!(
                elapsed_ms = t.elapsed().as_millis() as u64,
                "local preview finished"
            );
        });
    }
    runtime::run(config, hud.clone(), hud, &SHUTDOWN);
    Ok(())
}
fn init_logging() {
    let dir = config::log_dir();
    let _ = std::fs::create_dir_all(&dir);
    let log_path = dir.join("hex-api.log");
    let filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("hex_api=info,warn"));
    if let Ok(file) = OpenOptions::new().create(true).append(true).open(&log_path) {
        let _ = tracing_subscriber::fmt()
            .with_env_filter(filter)
            .with_ansi(false)
            .with_writer(file)
            .try_init();
    } else {
        let _ = tracing_subscriber::fmt()
            .with_env_filter(filter)
            .with_ansi(false)
            .try_init();
    }
}

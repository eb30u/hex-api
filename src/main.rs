#![cfg_attr(all(target_os = "windows", not(test)), windows_subsystem = "windows")]

mod audio;
mod cloud;
mod config;
mod hud;
mod live;
mod proxy;
mod runtime;
mod sound;
mod win;

use std::fs::OpenOptions;
use std::sync::atomic::{AtomicBool, Ordering};

use color_eyre::Result;
use color_eyre::eyre::eyre;
use tracing_subscriber::EnvFilter;

use crate::config::Config;
use crate::win::instance::SingleInstance;

static SHUTDOWN: AtomicBool = AtomicBool::new(false);

fn on_quit(_: &mut (), _: &mut rune::Tx) {
    SHUTDOWN.store(true, Ordering::Release);
}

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

    rune::orderly_exit();
    let mut app = rune::App::new(rune::AppSpec {
        title: "Hex API",
        size: (320.0, 200.0),
        min_size: None,
        init: || (),
        view: |_: &(), _: &mut rune::Cx<()>| rune::el(),
        scenes: &[],
        fonts: &[],
        families: ("sans-serif", "monospace"),
        setup: None,
        poll: None,
        on_key: None,
    })
    .windowless()
    .on_quit(on_quit);

    let hud = hud::install(&mut app, hud_position);
    let live_text = hud::live_text::install(&mut app, hud_position);
    let quit = app.handle();
    let worker = std::thread::Builder::new()
        .name("hex-runtime".into())
        .spawn(move || {
            runtime::run(config, hud, live_text, &SHUTDOWN);
            quit.quit();
        })?;

    let result = app.try_run();
    SHUTDOWN.store(true, Ordering::Release);
    let _ = worker.join();
    result.map_err(|err| eyre!("Rune event loop failed: {err}"))
}

fn init_logging() {
    let dir = config::log_dir();
    let _ = std::fs::create_dir_all(&dir);
    let log_path = dir.join("hex-api.log");
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("hex_api=info,warn"));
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

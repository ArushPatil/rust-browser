//! The Rust browser: a small Rust shell around the system webview (Edge's WebView2 on
//! Windows, WebKit on macOS). The shell owns the window, the tabs, the address bar, the ad
//! blocker and the memory rules; the system webview draws the pages.
//!
//! Run: `cargo run -p browser --release [address]`.

// A release build on Windows opens no console window; its log goes to a file instead.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod activity;
mod address;
mod app;
mod modes;
mod policy;
mod tabs;
mod ui;

use anyhow::Result;
use winit::event_loop::EventLoop;

const LOG_FILTER: &str = "info";

fn main() -> Result<()> {
    init_logging();
    if std::env::args().nth(1).as_deref() == Some("--verify-log") {
        return verify_log(std::env::args().nth(2));
    }
    let start = std::env::args().nth(1).map(|text| address::parse(&text));
    log::info!("Rust Browser {} starting", env!("CARGO_PKG_VERSION"));

    let event_loop = EventLoop::<app::UserEvent>::with_user_event().build()?;
    let mut app = app::App::new(start, event_loop.create_proxy());
    event_loop.run_app(&mut app)?;
    let result = app.finish();
    if let Err(error) = &result {
        log::error!("{error:#}");
    }
    result
}

/// `browser --verify-log [file]`: checks Bank mode's signed activity log (by default the
/// one in the data folder) against the public key beside it.
fn verify_log(path: Option<String>) -> Result<()> {
    let (log, key) = match path {
        Some(path) => {
            let log = std::path::PathBuf::from(path);
            let key = activity::public_key_beside(&log);
            (log, key)
        }
        None => activity::default_paths(),
    };
    let lines = activity::verify(&log, &key)?;
    println!(
        "{}: all {lines} lines are signed and in order",
        log.display()
    );
    Ok(())
}

/// Logs to the terminal, or, in a Windows release build (which has no terminal), to
/// `browser.log` in the browser's data folder. Set `RUST_LOG` for more or less detail.
fn init_logging() {
    let mut builder =
        env_logger::Builder::from_env(env_logger::Env::default().default_filter_or(LOG_FILTER));
    if cfg!(all(windows, not(debug_assertions)))
        && let Some(file) =
            platform::data_dir().and_then(|dir| std::fs::File::create(dir.join("browser.log")).ok())
    {
        builder.target(env_logger::Target::Pipe(Box::new(file)));
    }
    builder.init();
}

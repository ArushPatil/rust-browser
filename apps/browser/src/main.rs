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
mod bookmarks;
mod modes;
mod policy;
mod tabs;
mod ui;

use anyhow::Result;
use winit::event_loop::EventLoop;

const LOG_FILTER: &str = "info";

fn main() -> Result<()> {
    let began = std::time::Instant::now();
    let first = std::env::args().nth(1);
    if first.as_deref() == Some("--self-test") {
        return self_test(began);
    }
    init_logging(None);
    log_panics();
    if first.as_deref() == Some("--verify-log") {
        return verify_log(std::env::args().nth(2));
    }
    let timing = first.as_deref() == Some("--startup-time");
    let start = first.filter(|_| !timing).map(|text| address::parse(&text));
    log::info!("Rust Browser {} starting", env!("CARGO_PKG_VERSION"));

    let event_loop = EventLoop::<app::UserEvent>::with_user_event().build()?;
    let mut app = app::App::new(start, event_loop.create_proxy());
    if timing {
        app = app.exit_when_ready();
    }
    event_loop.run_app(&mut app)?;
    let result = app.finish();
    if let Err(error) = &result {
        log::error!("{error:#}");
        log::logger().flush();
        let mut text =
            format!("Rust Browser couldn't start or stopped with an error:\n\n{error:#}");
        if format!("{error:#}").to_lowercase().contains("webview") {
            text.push_str(
                "\n\nRust Browser needs the Microsoft Edge WebView2 Runtime, which Windows 10 \
                 and 11 usually include. If it's missing, install it from Microsoft's \
                 WebView2 page, then try again.",
            );
        }
        if let Some(dir) = platform::data_dir() {
            text.push_str(&format!(
                "\n\nDetails are in {}",
                dir.join("browser.log").display()
            ));
        }
        platform::show_error("Rust Browser", &text);
    }
    result
}

/// Writes a panic to the log before the process stops, so a crash leaves a trace.
fn log_panics() {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let backtrace = std::backtrace::Backtrace::force_capture();
        log::error!("crashed: {info}\n{backtrace}");
        log::logger().flush();
        default(info);
    }));
}

/// `browser --self-test [report.json]`: see `app/selftest.rs`. Exits with 0 when every
/// check passed, 1 otherwise.
fn self_test(began: std::time::Instant) -> Result<()> {
    use app::selftest;
    let data_dir = selftest::prepare();
    let report = std::env::args()
        .nth(2)
        .map(std::path::PathBuf::from)
        .unwrap_or_else(selftest::default_report);
    init_logging(Some(report.with_extension("log")));
    log_panics();
    log::info!(
        "Rust Browser {} self-test; throwaway data in {}",
        env!("CARGO_PKG_VERSION"),
        data_dir.display()
    );
    let test = selftest::SelfTest::new(report.clone(), data_dir.clone(), began)?;
    let event_loop = EventLoop::<app::UserEvent>::with_user_event().build()?;
    let mut app = app::App::new(None, event_loop.create_proxy()).with_selftest(test);
    event_loop.run_app(&mut app)?;
    let result = app.finish();
    if let Err(error) = &result {
        log::error!("{error:#}");
        let _ = std::fs::write(
            &report,
            serde_json::json!({ "passed": false, "error": format!("{error:#}") }).to_string(),
        );
    }
    let _ = std::fs::remove_dir_all(&data_dir);
    if !selftest::PASSED.load(std::sync::atomic::Ordering::SeqCst) {
        log::logger().flush();
        std::process::exit(1);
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
fn init_logging(file: Option<std::path::PathBuf>) {
    let mut builder =
        env_logger::Builder::from_env(env_logger::Env::default().default_filter_or(LOG_FILTER));
    if let Some(file) = file.and_then(|path| std::fs::File::create(path).ok()) {
        builder.target(env_logger::Target::Pipe(Box::new(file)));
    } else if cfg!(all(windows, not(debug_assertions)))
        && let Some(file) = platform::data_dir().and_then(|dir| {
            // Keep the last run's log, so a crash's log survives the restart after it.
            let log = dir.join("browser.log");
            let _ = std::fs::rename(&log, dir.join("browser.previous.log"));
            std::fs::File::create(log).ok()
        })
    {
        builder.target(env_logger::Target::Pipe(Box::new(file)));
    }
    builder.init();
}

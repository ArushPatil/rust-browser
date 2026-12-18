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
mod downloads;
mod focus;
mod frames;
mod history;
mod lockdown;
mod modes;
mod policy;
mod session;
mod settings;
mod suggest;
mod tabs;
mod ui;

use anyhow::Result;
use winit::event_loop::EventLoop;

const LOG_FILTER: &str = "info";

/// How much memory `--self-test --low-memory` gives the browser: a 4 GB laptop's share
/// once Windows and a few other apps have theirs.
const LOW_MEMORY_TEST_CAP_MB: u64 = 1536;

fn main() -> Result<()> {
    let began = std::time::Instant::now();
    let (args, cap_mb, low_memory_test) = split_args(std::env::args().skip(1).collect());
    let first = args.first().cloned();
    if first.as_deref() == Some("--self-test") {
        return self_test(began, args.get(1).cloned(), cap_mb, low_memory_test);
    }
    let memory = memory_settings(cap_mb);
    init_logging(None);
    log_panics();
    if first.as_deref() == Some("--verify-log") {
        return verify_log(args.get(1).cloned());
    }
    for line in memory {
        log::info!("{line}");
    }
    let timing = first.as_deref() == Some("--startup-time");
    let start = first.filter(|_| !timing).map(|text| address::parse(&text));
    log::info!("Oxide {} starting", env!("CARGO_PKG_VERSION"));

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
        let mut text = format!("Oxide couldn't start or stopped with an error:\n\n{error:#}");
        if cfg!(windows) && format!("{error:#}").to_lowercase().contains("webview") {
            text.push_str(
                "\n\nOxide needs the Microsoft Edge WebView2 Runtime, which Windows 10 \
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
        platform::show_error("Oxide", &text);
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

/// Takes `--memory-cap-mb N` and `--low-memory` out of the arguments, wherever they are.
fn split_args(args: Vec<String>) -> (Vec<String>, Option<u64>, bool) {
    let mut rest = Vec::new();
    let mut cap = None;
    let mut low = false;
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--memory-cap-mb" => cap = args.next().and_then(|n| n.parse().ok()),
            "--low-memory" => low = true,
            _ => rest.push(arg),
        }
    }
    (rest, cap, low)
}

/// Caps the browser's memory if asked (`--memory-cap-mb`), and on a PC low on memory
/// makes tabs suspend and sleep sooner (unless set otherwise). Call before any other
/// thread starts. Returns lines for the log, which isn't set up yet.
fn memory_settings(cap_mb: Option<u64>) -> Vec<String> {
    let mut lines = Vec::new();
    if let Some(mb) = cap_mb {
        match platform::cap_memory(mb * 1024 * 1024) {
            Ok(()) => lines.push(format!("memory capped at {mb} MiB")),
            Err(error) => lines.push(format!("couldn't cap memory at {mb} MiB: {error}")),
        }
    }
    let Some(status) = platform::memory_status() else {
        return lines;
    };
    let usable = status.usable_bytes();
    lines.push(format!(
        "memory: {} usable, {}% of the PC's in use",
        platform::mib(usable),
        status.load_percent
    ));
    if usable > 0 && usable < app::LOW_MEMORY_BYTES {
        app::LOW_MEMORY.store(true, std::sync::atomic::Ordering::Relaxed);
        lines.push(
            "low on memory: hidden tabs suspend after 10 s and sleep after 10 minutes, \
             and memory is checked every second"
                .to_owned(),
        );
        for (name, value) in [
            ("RUST_BROWSER_SUSPEND_SECONDS", "10"),
            ("RUST_BROWSER_SLEEP_MINUTES", "10"),
        ] {
            if std::env::var_os(name).is_none() {
                // SAFETY: called first thing in `main`, before any other thread exists.
                unsafe { std::env::set_var(name, value) };
            }
        }
    }
    lines
}

/// `browser --self-test [report.json] [--low-memory]`: see `app/selftest.rs`. Exits with
/// 0 when every check passed, 1 otherwise. `--low-memory` runs the low-memory checks
/// instead, under a 1.5 GB cap unless `--memory-cap-mb` says otherwise.
fn self_test(
    began: std::time::Instant,
    report: Option<String>,
    cap_mb: Option<u64>,
    low_memory: bool,
) -> Result<()> {
    use app::selftest;
    let data_dir = selftest::prepare(low_memory);
    let cap_mb = cap_mb.or(low_memory.then_some(LOW_MEMORY_TEST_CAP_MB));
    let memory = memory_settings(cap_mb);
    let report = report
        .map(std::path::PathBuf::from)
        .unwrap_or_else(selftest::default_report);
    init_logging(Some(report.with_extension("log")));
    log_panics();
    log::info!(
        "Oxide {} self-test{}; throwaway data in {}",
        env!("CARGO_PKG_VERSION"),
        if low_memory { " (low memory)" } else { "" },
        data_dir.display()
    );
    for line in memory {
        log::info!("{line}");
    }
    let test = selftest::SelfTest::new(report.clone(), data_dir.clone(), began, low_memory)?;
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

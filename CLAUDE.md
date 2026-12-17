# CLAUDE.md

Guidance for Claude Code (and people) working in this repo. Read NEXT.md for where work
stands right now, and SETUP.md if this machine hasn't built the project yet.

## What this is

A desktop browser in Rust for Windows (macOS for development). Servo renders pages by
default; the system webview (WebView2 on Windows, WKWebView on macOS, through `wry`) is the
fallback for sites Servo can't render yet. The aim is a browser that is light on memory and
gives memory back when tabs close, with Rust's safety where it matters.

## Plan

1. **Validation spike (done; results in NEXT.md).** Servo and WebView2 in one window; measure memory returned
   to Windows after closing 9 of 10 tabs in each engine; load 30 real sites in Servo; watch
   for flicker and z-order problems between the two native views. Code: `apps/spike`.
2. **Real shell (current, branch `browser-ui`).** Tab strip, address bar, back/forward,
   per-tab engine choice, pop-ups as tabs, keyboard shortcuts; downloads still to do. The
   toolbar is a small system webview (`engine_system::ChromeView`) showing
   `apps/browser/src/ui/chrome.html`, above the page area, never on top of it. Code:
   `apps/browser`.
3. **Memory work.** Tab sleeping (`Engine::suspend_tab` / `resume_tab`), lower priority for
   background tabs, a per-process memory panel. Targets come from step 1's numbers.
4. **Site routing.** Rules for which sites open in the system webview (from step 1's site
   results), a one-click "open this tab in the other engine", remembered per site.
5. **Profile and polish.** History, bookmarks, settings, updates, installer.

Each step ends with results written into NEXT.md before the next one starts.

## Layout and rules

- `crates/engine-api`: the `Engine` trait and neutral types. No platform code, no Servo or
  wry types. The shell only talks to engines through this trait.
- `crates/engine-servo`: Servo behind the trait. **Servo is pinned to exactly `=0.9.0`**
  in the workspace `Cargo.toml`. Before using or changing any Servo API, read the pinned
  source in `~/.cargo/registry/src/*/servo-0.9.0/` (`examples/winit_minimal.rs`,
  `webview.rs`, `webview_delegate.rs`, and `servo-embedder-traits-0.9.0/` for input types).
  Don't guess the API from memory or from servo's git main; it changes between releases.
  Upgrading Servo is its own deliberate change with its own PR.
- `crates/engine-system`: wry child webviews, and `ChromeView` for the browser's toolbar.
  On Linux it builds stub types that can't be created (wry would need GTK), so the whole
  workspace still compiles and lints there. Each tab is its own child view.
- `crates/platform`: **all Windows API calls live here** (behind `cfg(windows)`), so every
  other crate builds on macOS and Linux unchanged. Add new OS-specific code here.
- `apps/spike`: the step 1 app. Keep it a test harness.
- `apps/browser`: the browser. `app.rs` owns windows, tabs and layout; `ui.rs` holds the
  commands the toolbar sends over IPC (JSON, `{"cmd": ...}`) and the state pushed back with
  `window.ui.update(...)`; `rules.rs` reads `sites/webview2-sites.txt`; `address.rs` turns
  typed text into a URL or a search. The toolbar page blocks navigation to any http, https,
  file or ftp address, so it can never become a web page.

Servo facts worth knowing (all from the 0.9.0 source):
- Every tab is a `WebView` on one shared `WindowRenderingContext`; a WebView always fills
  the context, so Servo's area is a native child window the shell positions.
- Dropping the last `WebView` handle closes it.
- Don't call `Servo::setup_logging()`: it installs a global logger and panics if the shell
  already set one.
- Default features are off; `engine-servo/Cargo.toml` lists what is on. No `multiprocess`
  (Servo runs inside our process), no media/gstreamer yet (no `<video>`).
- Install the rustls crypto provider before starting Servo (`install_crypto_provider()`).

## Conventions

- Rust 2024 edition, toolchain pinned in `rust-toolchain.toml`.
- `cargo fmt --all`, `cargo clippy --workspace -- -D warnings` and `cargo test --workspace`
  must pass; CI runs them on Windows and macOS.
- Every `unsafe` block gets a `// SAFETY:` comment (clippy enforces it).
- Errors: `thiserror` in library crates, `anyhow` in apps. No `unwrap()` on anything that
  can fail at runtime outside tests.
- Engines are single-threaded and live on the UI thread; cross-thread wakeups go through
  the waker the shell passes in.
- Use `std` `Mutex` and `mpsc` unless profiling says otherwise.
- Dev profile: our crates unoptimised, all dependencies `opt-level = 2`, so Servo is built
  optimised once and our code rebuilds in seconds. Quote memory numbers from `--release`.
- Commit messages: imperative mood, say why. Keep NEXT.md current at each milestone.

## Skills

`.claude/skills/` holds Rust skills (ownership, errors, concurrency, unsafe review,
performance, testing, memory, debugging). Sources and licenses are in
`.claude/skills/SOURCES.md`. `.claude/settings.json` enables the official
`rust-analyzer-lsp` plugin.

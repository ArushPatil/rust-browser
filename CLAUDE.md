# CLAUDE.md

Guidance for Claude Code (and people) working in this repo. Read NEXT.md for where work
stands right now, and SETUP.md if this machine hasn't built the project yet.

## What this is

A desktop browser for Windows (macOS for development): a Rust shell around the system
webview, Edge's WebView2 on Windows and WKWebView on macOS, through `wry`. The aim is a
browser that is light on memory and CPU, gives memory back when tabs close, and works with
enterprise sites (banks, company apps) exactly as Edge does. Servo was tried in step 1 and
removed in round 4 (see NEXT.md for why).

## Plan

1. **Validation spike (done; results in NEXT.md).**
2. **Real shell (current, branch `browser-ui`).** Tab strip, address bar, back/forward,
   pop-ups as tabs, keyboard shortcuts, ad blocking, tab suspending and sleeping.
3. **Polish.** Downloads list, history, bookmarks, a settings page.
4. **Enterprise.** WebView2 policies, MSI installer, auto-update.

Each step ends with results written into NEXT.md before the next one starts.

## Layout and rules

- `crates/engine-api`: the `Engine` trait and neutral types. No platform code, no wry
  types. The shell only talks to the engine through this trait.
- `crates/engine-system`: the engine. `imp.rs` holds the tabs (one wry child webview
  each, all sharing the toolbar's WebView2 environment); `win.rs` holds the WebView2-only
  parts (COM calls: shortcuts, request blocking, suspend, memory target, crash and full
  screen events); `chrome.rs` is the toolbar view. On Linux it builds stub types that
  can't be created (wry would need GTK), so the workspace still compiles and lints there.
- `crates/platform`: **all other Windows API calls live here** (behind `cfg(windows)`),
  so every other crate builds on macOS and Linux unchanged.
- `apps/browser`: `app.rs` owns the window, tabs, layout, sleeping and full screen;
  `tabs.rs` the tab list; `ui.rs` the commands the toolbar sends over IPC (JSON,
  `{"cmd": ...}`) and the state pushed back with `window.ui.update(...)`; `address.rs` turns
  typed text into a URL or a search. The toolbar page blocks navigation to any http,
  https, file or ftp address, so it can never become a web page.
- WebView2 APIs: read the `webview2-com-sys` source in `~/.cargo/registry/src/*/` before
  using an interface; check which `ICoreWebView2_N` adds it.

## Conventions

- Rust 2024 edition, toolchain pinned in `rust-toolchain.toml`.
- `cargo fmt --all`, `cargo clippy --workspace --all-targets -- -D warnings` and `cargo test --workspace`
  must pass; CI runs them on Windows and macOS.
- Every `unsafe` block gets a `// SAFETY:` comment (clippy enforces it).
- Errors: `thiserror` in library crates, `anyhow` in apps. No `unwrap()` on anything that
  can fail at runtime outside tests.
- Engines are single-threaded and live on the UI thread; cross-thread wakeups go through
  the waker the shell passes in.
- Use `std` `Mutex` and `mpsc` unless profiling says otherwise.
- Dev profile: our crates unoptimised, all dependencies `opt-level = 2`. Quote memory
  numbers from `--release`.
- Commit messages: imperative mood, say why. Keep NEXT.md current at each milestone.

## Skills

`.claude/skills/` holds Rust skills (ownership, errors, concurrency, unsafe review,
performance, testing, memory, debugging). Sources and licenses are in
`.claude/skills/SOURCES.md`. `.claude/settings.json` enables the official
`rust-analyzer-lsp` plugin.

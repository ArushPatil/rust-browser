# rust-browser

A desktop browser written in Rust. **Servo** (the Rust web engine) draws pages by default;
the **system webview** (WebView2 on Windows, WKWebView on macOS) is the fallback for sites
Servo can't handle yet. Windows is the main target; macOS works for development.

This repo is at **step 1: the validation spike**. It answers three questions before we
build the real shell:

1. Does closing tabs actually give memory back to Windows, in Servo and in WebView2?
2. Which real sites break in Servo today?
3. Do the two engines' native views flicker or fight over z-order when they sit side by side?

See [CLAUDE.md](CLAUDE.md) for the plan and conventions, [NEXT.md](NEXT.md) for where work
stands, and [SETUP.md](SETUP.md) for step-by-step setup (written so Claude Code on your own
machine can follow it).

## Quick start

Fastest path, no build: download the `spike-windows` or `spike-macos` artifact from the
latest run on the repo's **Actions** tab, unzip it, open a terminal in the unzipped folder
and run `target\debug\spike.exe` (Windows) or `./target/debug/spike` (macOS).

To build it yourself, install the prerequisites in [SETUP.md](SETUP.md), then:

```sh
cargo run -p spike                     # Servo left, system webview right
cargo run -p spike -- memory --engine servo
cargo run -p spike -- memory --engine system
cargo run -p spike -- sites            # loads every URL in sites/sites.txt in Servo
```

The first build compiles Servo and takes 15 to 40 minutes. Later builds take seconds,
because cargo caches Servo and only our own crates rebuild.

## The spike's three modes

| Command | What it does | Output |
|---|---|---|
| `spike` (or `spike side-by-side --left URL --right URL`) | One window, Servo on the left and the system webview on the right. Click the Servo half, then: **F1** swap sides, **F2** make the views overlap, **F3** print memory, **F4** reload both, **Esc** quit. | What you see: note any flicker, blank frames or a view drawing over the other. |
| `spike memory --engine servo\|system [--tabs 10] [--url URL] [--settle 10]` | Opens 10 tabs on 10 different sites, waits, closes 9, waits, and measures Private Bytes of the whole process tree (WebView2's child processes included) and the system commit charge at each stage. | `spike-results/memory-<engine>-<time>.json`, with `returned_fraction`: how much of the memory the extra tabs used came back after closing them. Windows only for the numbers. |
| `spike sites [--file sites/sites.txt] [--timeout 30]` | Loads each site in its own Servo tab, records load time, crashes and timeouts, runs a small script to count text and elements, and saves a screenshot. | `spike-results/sites-<time>.json`, `.csv` (with an empty `looks_right` column to fill in by eye) and `screens-<time>/NN.png`. |

## Layout

```
apps/spike/          the step 1 test app (winit window, layout, the three modes)
crates/engine-api/   the Engine trait every engine implements; no platform code
crates/engine-servo/ Servo 0.9.0 behind the trait (pinned to one exact version)
crates/engine-system/ WebView2 / WKWebView via wry (Windows and macOS only)
crates/platform/     OS-specific code: Windows memory measurement lives here only
sites/sites.txt      the 30 sites the site test loads
.claude/skills/      Rust skills for Claude Code (see .claude/skills/SOURCES.md)
```

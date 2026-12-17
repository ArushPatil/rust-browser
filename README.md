# rust-browser

A desktop browser with a Rust shell around the system webview: **Edge's WebView2** on
Windows (the main target) and WebKit on macOS. The Rust side owns the window, the tabs, the
address bar, ad blocking and the memory rules; WebView2 draws the pages, so sites (banks
and company apps included) behave as they do in Edge.

See [NEXT.md](NEXT.md) for where work stands, [CLAUDE.md](CLAUDE.md) for the plan and
conventions, and [SETUP.md](SETUP.md) for setup on a new machine.

## Quick start

No build: download the `browser-windows` or `browser-macos` artifact from the latest run
on the repo's **Actions** tab, unzip it and run `browser.exe` (Windows) or `./browser`
(macOS). To build it yourself (a few minutes):

```sh
cargo run -p browser --release                 # opens the new tab page
cargo run -p browser --release -- github.com   # opens an address or a search
```

| Shortcut | Does |
|---|---|
| Ctrl+T / Ctrl+W | new tab / close tab |
| Ctrl+L | address bar (type an address or search words, Enter; Esc goes back to the page) |
| Ctrl+R or F5 | reload |
| Alt+Left / Alt+Right, mouse back/forward buttons | back / forward |
| Ctrl+Tab, Ctrl+Shift+Tab, Ctrl+PageUp/PageDown, Ctrl+1..9 | switch tabs |
| Ctrl+= / Ctrl+- / Ctrl+0 | zoom in / out / back to 100% |
| Ctrl+F, Ctrl+P | find in page, print (WebView2's own) |

Middle-click a tab to close it; double-click the empty tab strip for a new tab. The
right-click menu and downloads are WebView2's own. Searches go to DuckDuckGo.

## Memory and CPU

All tabs share one WebView2 browser process. A tab you leave is told to use little memory
at once, is suspended (no CPU) after 2 minutes, and its page is closed after 30 minutes
unused; it reloads when picked. Closing a tab ends its renderer process. Details in
[NEXT.md](NEXT.md).

## Settings (environment variables)

| Variable | Default | Does |
|---|---|---|
| `RUST_BROWSER_ADBLOCK` | on | `0` turns ad blocking off |
| `RUST_BROWSER_FILTER_LISTS` | download | comma-separated local filter lists to use instead |
| `RUST_BROWSER_SUSPEND_SECONDS` | 120 | hidden tabs are suspended after this long |
| `RUST_BROWSER_SLEEP_MINUTES` | 30 | unused tabs' pages close after this long; `0` never |
| `RUST_LOG` | info | log detail; a Windows release build logs to `%LOCALAPPDATA%\RustBrowser\browser.log` |

Ads and trackers are blocked with Brave's adblock-rust and the EasyList and EasyPrivacy
lists, which download on first run and every 4 days.

## Layout

```
apps/browser/          the browser (tabs, address bar; toolbar UI in src/ui/chrome.html)
crates/content-filter/ ad and tracker blocking (Brave's adblock-rust)
crates/engine-api/     the Engine trait and neutral types; no platform code
crates/engine-system/  WebView2 / WKWebView via wry, plus the toolbar view (stubs on Linux)
crates/platform/       OS-specific code: data folders, memory measurement
spike-results/         step 1 measurements (Servo vs WebView2), kept for the record
.claude/skills/        Rust skills for Claude Code (see .claude/skills/SOURCES.md)
```

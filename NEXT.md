# NEXT

Last updated: 2026-12-17 (UTC), step 2 started on branch `browser-ui`.

## Step 2: the browser (branch `browser-ui`)

`apps/browser` is a browser to use day to day: tab strip, address bar that also searches
(DuckDuckGo), back/forward/reload, new tab page, keyboard shortcuts, and a button that
reopens the tab in the other engine. Servo is the default; hosts in
`sites/webview2-sites.txt` (from the sites test: YouTube, Spotify, Figma, Netflix, Stack
Overflow, plus partial ones and Google/WhatsApp/Teams/Outlook/Discord sign-in heavy sites)
open in the system webview. Pop-ups and `target=_blank` links open as tabs in both engines.

Servo fixes from the side-by-side feedback:
- Dark mode: Servo now gets the OS theme (`prefers-color-scheme`) at start, on every page
  load, and when Windows switches theme.
- Smooth scrolling: wheel notches become 100 px (times the display scale) eased over about
  45 ms, instead of a jump.
- Cursor: Servo's cursor changes (hand over links, text beam) now reach the window.

Verified in the cloud (Linux): everything builds, `cargo test`, `cargo clippy -D warnings`
and `cargo fmt` pass; `engine-system` and `platform` lint clean for
`x86_64-pc-windows-msvc`. The toolbar page was rendered and looked right in light and dark.
Not verified: running the browser itself, which needs Windows or macOS.

Known gaps:
- Shortcuts (Ctrl+T etc.) don't work while a WebView2 page has keyboard focus; click the
  toolbar first.
- No stop button, downloads, bookmarks, history or session restore yet.
- Servo gives back only about 37% of closed tabs' memory (step 1); tab sleeping is step 3.

## Where things stand

Step 1 (validation spike) code is written and pushed. Nothing has been measured on Windows
yet.

Verified in the cloud session (Linux, software OpenGL):
- Servo 0.9.0 builds and embeds: it opens a window, loads pages, reports load status,
  runs the script probe and takes screenshots (`spike sites` end to end).
- The memory test runs through all its stages (numbers are Windows-only by design).
- `engine-system` and `platform` compile for `x86_64-pc-windows-msvc` with no warnings.
- `cargo test` and `cargo clippy` pass.

CI (GitHub Actions):
- macOS: build, tests and clippy pass; the `spike-macos` artifact is uploaded.
- Windows: the first run on `windows-latest` failed after 47 minutes in `mozangle`'s
  bindgen step. That image now has Visual Studio 2026, whose C++ headers need Clang 22+,
  newer than the runner's LLVM. Our own Windows crates (engine-system, platform) compiled
  fine there. CI now uses `windows-2022` (Visual Studio 2022).
- Windows on `windows-2022`: build, tests and clippy pass (run 49914609756, 43 minutes
  from a cold cache); the `spike-windows` artifact is uploaded. Later runs reuse the cache.

Not verified yet:
- Anything involving WebView2 at runtime: side-by-side layout, F1/F2 z-order checks,
  WebView2 memory.
- Real sites: the cloud machine couldn't reach the internet from Servo.

## Next steps

1. Try the browser on Windows (`browser-windows` artifact from the latest Actions run on
   `browser-ui`, or `cargo run -p browser --release`) and record what works, what breaks
   and anything that feels worse than Edge. SETUP.md lists what to check.
2. Fix what that turns up, then merge `browser-ui` into `main`.
3. Step 1 leftovers, recorded below when done:
   - Side by side: flicker, blank frames, z-order with F1 (swap) and F2 (overlap).
   - Check the 7 sites whose screenshots timed out, at full size.
   - Rerun `memory --engine servo --settle 30` to see whether Servo's figure keeps falling.
4. Step 3: tab sleeping (`Engine::suspend_tab` / `resume_tab`) for background Servo tabs.

## Windows results (laptop, release build, one run each)

Memory test, `--release`, default `--settle` (10 s). Files in `spike-results/`.

| engine | one_tab | all_tabs (10) | after_close_settled | returned_fraction |
|---|---|---|---|---|
| servo | 184.1 MiB | 880.6 MiB | 619.8 MiB | 0.37 |
| system (WebView2) | 224.6 MiB | 1075.2 MiB | 347.0 MiB | 0.86 |

- Servo kept about 260 MiB of the roughly 700 MiB the extra tabs used. WebView2 gave back about 86% of its extra memory.
- Single runs. The JSON shows all 10 sites loaded `complete` in both runs. Rerun with `--settle 30` to see whether the Servo figure falls.
- Side-by-side checks (F1/F2): not run yet.

## Windows sites test (release, 30 sites)

Results in `spike-results/sites-1797494600.csv` and `.json`; screenshots in `spike-results/screens-1797494600/`; thumbnail sheet `spike-results/contact-sheet.png`.

- Outcome: all 30 reported `complete`, but 7 screenshots timed out (BBC, Guardian, Reuters, CodePen, IKEA India, Reddit, Netflix). `complete` alone does not mean the page worked.
- `looks_right` (suggested from thumbnails, to be checked at full size): yes 16, partly 3 (Amazon India, Flipkart, X), no 4 (Stack Overflow security check, Figma error page, YouTube blank, Spotify blank), blank 7 (no screenshot).

## Open problems and things to watch

- Servo child window positioning uses winit `set_outer_position` on a child window. On
  Windows that should be parent-relative; check it lines up in side-by-side mode.
- Servo's area is a separate child window with its own GL surface; WebView2 is a sibling
  child. Overlap (F2) is the case most likely to show z-order or flicker issues.
- `LoadState::Complete` is also reported for Servo's network error pages; the site test's
  probe (text length, element count) and the screenshot are what tell a real page apart.
- WebView2's renderer processes may take a while to exit after tabs close; the memory test
  waits `--settle` seconds (default 10). Try `--settle 30` if numbers look high.
- The process tree walk uses parent PIDs from a Toolhelp snapshot; PID reuse could in rare
  cases add an unrelated process. The JSON lists every process by name, so check it.
- Servo features off for now: media (no `<video>`/`<audio>`), WebGPU, WebXR, gamepad,
  geolocation. YouTube, Spotify and Netflix in the site list are expected to fail in Servo.

# NEXT

Last updated: 2026-12-16 (UTC), end of the first cloud session.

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

1. On the Windows laptop, either download the `spike-windows` artifact from the latest
   Actions run (no build needed) or follow SETUP.md to build it. Then run the three modes
   and record here:
   - `memory --engine servo` and `memory --engine system` (use `--release`):
     `one_tab`, `all_tabs`, `after_close_settled` MiB and `returned_fraction`.
   - `sites`: count of complete / timeout / crashed, and the `looks_right` column.
   - Side by side: flicker, blank frames, z-order with F1 (swap) and F2 (overlap).
2. Decide step 2's UI approach from what step 1 showed.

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

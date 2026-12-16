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

Not verified yet:
- The Windows build of the whole app (Servo needs MSVC + clang-cl; see the GitHub Actions
  run on main, and SETUP.md).
- Anything involving WebView2 at runtime: side-by-side layout, F1/F2 z-order checks,
  WebView2 memory.
- Real sites: the cloud machine couldn't reach the internet from Servo.

## Next steps

1. Check the latest GitHub Actions run. If the Windows or macOS job failed, fix it first.
2. On the Windows laptop, follow SETUP.md, then run the three modes and record here:
   - `memory --engine servo` and `memory --engine system` (use `--release`):
     `one_tab`, `all_tabs`, `after_close_settled` MiB and `returned_fraction`.
   - `sites`: count of complete / timeout / crashed, and the `looks_right` column.
   - Side by side: flicker, blank frames, z-order with F1 (swap) and F2 (overlap).
3. Decide step 2's UI approach from what step 1 showed.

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

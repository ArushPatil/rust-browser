# Setup: build, run and keep building

This file is written for **Claude Code running on Arush's own Windows laptop or MacBook**
(and works for a person too). The project was started in a cloud session, so nothing is
installed on your machine yet. Follow the section for your OS top to bottom, then
"Run it", then "Keep building".

Ask the user before installing anything system-wide (winget, brew, Visual Studio,
rustup). Each step below says what it installs.

## Windows 10/11 (the main target)

1. **Visual Studio 2022 Build Tools** with the C++ workload (MSVC v143 and a Windows 11
   or Windows 10 SDK, 10.0.19041 or newer). Servo's C/C++ parts compile with these.
   ```powershell
   winget install --id Microsoft.VisualStudio.2022.BuildTools --override "--quiet --wait --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"
   ```
2. **LLVM** (provides `clang-cl` and `libclang`, needed by SpiderMonkey's glue code):
   ```powershell
   winget install --id LLVM.LLVM
   setx LIBCLANG_PATH "C:\Program Files\LLVM\bin"
   ```
3. **Git** and **Rust**:
   ```powershell
   winget install --id Git.Git
   winget install --id Rustlang.Rustup
   ```
   Open a new terminal afterwards so PATH updates. `rustup` reads
   `rust-toolchain.toml` and installs Rust 1.97.0 with clippy, rustfmt and rust-analyzer on
   the first `cargo` command.
4. **WebView2 Runtime**: already part of Windows 11. On Windows 10, install
   "Microsoft Edge WebView2 Runtime" (Evergreen) if `spike` says it's missing.
5. Clone and build (use a short path; long paths can break C++ builds):
   ```powershell
   cd C:\
   git clone https://github.com/ArushPatil/rust-browser.git
   cd rust-browser
   $env:AWS_LC_SYS_PREBUILT_NASM = "1"
   cargo build -p browser -p spike
   ```
   The first build takes 15 to 40 minutes and about 15 GB of disk in `target\`.

**If the build fails:**
- `clang-cl` or `libclang` not found: check step 2 and open a new terminal.
- `aws-lc-sys` asks for NASM: set `AWS_LC_SYS_PREBUILT_NASM=1` (step 5) or `winget install NASM.NASM`.
- `link.exe` or Windows SDK errors: rerun step 1 and make sure the C++ workload is installed.
- `error STL1000: Unexpected compiler version, expected Clang NN or newer`: your Visual
  Studio's C++ headers are newer than your LLVM. Update LLVM (`winget upgrade LLVM.LLVM`),
  or use Visual Studio 2022 Build Tools as in step 1. As a last resort, set
  `BINDGEN_EXTRA_CLANG_ARGS=-D_ALLOW_COMPILER_AND_STL_VERSION_MISMATCH`.
- Path too long: clone to `C:\rb` instead.
- Out of disk: `cargo clean`, free space, rebuild.

## macOS (development machine)

1. Xcode command line tools: `xcode-select --install`
2. Homebrew packages Servo's build sometimes needs: `brew install cmake pkg-config`
3. Rust: `curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh` (or `brew install rustup`), then open a new terminal.
4. Clone and build:
   ```sh
   git clone https://github.com/ArushPatil/rust-browser.git
   cd rust-browser
   cargo build -p spike
   ```
On macOS the "system webview" is WKWebView, and memory numbers are not measured (the test
still runs and records load times). Memory results only count from Windows.

## Run it

### The browser (step 2)

```sh
cargo run -p browser --release            # or: cargo run -p browser --release -- example.com
```

Or download the `browser-windows` / `browser-macos` artifact from the latest Actions run on
the `browser-ui` branch. Shortcuts and the engine button are listed in README.md. To make a
site always open in the system webview, add its host to `sites/webview2-sites.txt` (one per
line, subdomains included) and rebuild.

What to check on Windows and write into NEXT.md:
- Tabs, address bar, back/forward/reload work in both engines.
- Switching a tab's engine with the button, and YouTube opening in Edge by itself.
- Dark mode in Servo pages (Windows set to dark), and wheel scrolling feels smooth.
- Anything that flickers, draws over the toolbar, or leaves keyboard focus stuck.

### The spike (step 1)

From the repo root:

```sh
cargo run -p spike                              # side by side; click Servo's half, F1/F2/F3/F4, Esc
cargo run -p spike -- memory --engine servo     # ~2 minutes
cargo run -p spike -- memory --engine system    # ~2 minutes
cargo run -p spike -- sites                     # ~15 minutes for 30 sites
```

Results land in `spike-results/`. After the site test, open the screenshots, fill in the
`looks_right` column of the CSV (yes / partly / no), and keep the files: step 2 decides
which sites default to the system webview from them. Use the release profile
(`cargo run --release -p spike -- ...`) for memory numbers you want to quote.

Step 1 is done when these are recorded in NEXT.md:
- Memory: `returned_fraction` and the MiB figures for both engines, from Windows.
- Sites: which of the 30 load and look right in Servo.
- Side by side: any flicker, blank frames or z-order problems seen with F1 and F2.

## Keep building

1. Read [CLAUDE.md](CLAUDE.md) (plan, conventions, rules for touching Servo) and
   [NEXT.md](NEXT.md) (where work stopped and what comes next).
2. The Rust skills in `.claude/skills/` load automatically in Claude Code from this repo.
   `.claude/settings.json` turns on the official `rust-analyzer-lsp` plugin; if Claude Code
   asks, install it with `/plugin install rust-analyzer-lsp@claude-plugins-official`.
   The language server itself comes from `rust-toolchain.toml` (component `rust-analyzer`).
3. Before changing how Servo is embedded, read the pinned source rather than guessing:
   `cargo fetch`, then look in `~/.cargo/registry/src/*/servo-0.9.0/` (on Windows
   `%USERPROFILE%\.cargo\registry\src\*\servo-0.9.0\`): `examples/winit_minimal.rs`,
   `webview.rs`, `webview_delegate.rs`.
4. Check your work the way CI does:
   ```sh
   cargo fmt --all
   cargo clippy --workspace -- -D warnings
   cargo test --workspace
   ```
5. Push to a branch and open a pull request; GitHub Actions builds Windows and macOS and
   uploads the browser and the spike for both. CI runs on pushes to `main` and on pull
   requests; for another branch, start it from the Actions tab (**Run workflow**) or with
   `gh workflow run build.yml --ref <branch>`.

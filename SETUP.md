# Setup: build, run and keep building

Written for **Claude Code on Arush's own Windows laptop or MacBook** (and works for a
person too). Follow the section for your OS, then "Run it", then "Keep building".

Ask the user before installing anything system-wide (winget, brew, Visual Studio,
rustup). Each step says what it installs.

## Windows 10/11 (the main target)

1. **Visual Studio 2022 Build Tools** (or newer) with the C++ workload, for the MSVC
   linker and the Windows SDK:
   ```powershell
   winget install --id Microsoft.VisualStudio.2022.BuildTools --override "--quiet --wait --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"
   ```
2. **Git** and **Rust**:
   ```powershell
   winget install --id Git.Git
   winget install --id Rustlang.Rustup
   ```
   Open a new terminal afterwards. `rustup` reads `rust-toolchain.toml` and installs
   Rust 1.97.0 with clippy, rustfmt and rust-analyzer on the first `cargo` command.
3. **WebView2 Runtime**: part of Windows 11. On Windows 10 install "Microsoft Edge
   WebView2 Runtime" (Evergreen) if the browser says it's missing.
4. Clone and build:
   ```powershell
   git clone https://github.com/ArushPatil/rust-browser.git
   cd rust-browser
   git checkout browser-ui
   cargo build -p browser --release
   ```
   A clean build takes a few minutes.

If `link.exe` or Windows SDK errors appear, rerun step 1 and check the C++ workload.

## macOS (development machine)

1. `xcode-select --install`
2. Rust: `curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh`, then a new terminal.
3. `git clone https://github.com/ArushPatil/rust-browser.git && cd rust-browser && git checkout browser-ui && cargo build -p browser --release`

Memory numbers are only measured on Windows.

## Run it

```sh
cargo run -p browser --release            # or: cargo run -p browser --release -- example.com
```

Or download the `browser-windows` / `browser-macos` artifact from the latest Actions run on
`browser-ui`. NEXT.md lists what to test on Windows and where to write the results.

## Keep building

1. Read [CLAUDE.md](CLAUDE.md) (plan, conventions) and [NEXT.md](NEXT.md) (where work
   stopped and what comes next).
2. The Rust skills in `.claude/skills/` load automatically in Claude Code from this repo.
   `.claude/settings.json` turns on the official `rust-analyzer-lsp` plugin; if asked,
   install it with `/plugin install rust-analyzer-lsp@claude-plugins-official`.
3. Check your work the way CI does:
   ```sh
   cargo fmt --all
   cargo clippy --workspace --all-targets -- -D warnings
   cargo test --workspace
   ```
4. Push to a branch and open a pull request; GitHub Actions builds, tests and uploads the
   browser for Windows and macOS. For a branch without a pull request, start it from the
   Actions tab (**Run workflow**) or with `gh workflow run build.yml --ref <branch>`.

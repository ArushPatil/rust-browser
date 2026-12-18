//! OS-specific helpers the shell needs. All Windows API calls in the project live in this
//! crate, so everything else builds on macOS and Linux unchanged.
//!
//! For step 1 this is memory measurement: Private Bytes for our own process and every
//! process it started (WebView2's browser, GPU, network and renderer processes are all
//! descendants of ours), plus the system-wide commit charge.

use serde::Serialize;

#[cfg(target_os = "macos")]
mod mac_impl;
#[cfg(windows)]
mod windows_impl;

/// Memory use of one process.
#[derive(Debug, Clone, Serialize)]
pub struct ProcessMemory {
    pub pid: u32,
    pub parent_pid: u32,
    pub name: String,
    /// Committed private memory ("Private Bytes" in Process Explorer, "Commit size" in
    /// Task Manager). This is what the spike compares.
    pub private_bytes: u64,
    /// Physical memory in use right now. Shown for context; Windows trims it freely.
    pub working_set_bytes: u64,
    /// Processor time used since the process started, in milliseconds (user and kernel).
    pub cpu_ms: u64,
}

/// Memory use of our process tree at one moment.
#[derive(Debug, Clone, Serialize)]
pub struct MemorySnapshot {
    /// Our process first, then its descendants.
    pub processes: Vec<ProcessMemory>,
    /// Sum of `private_bytes` over `processes`.
    pub total_private_bytes: u64,
    /// Sum of `working_set_bytes` over `processes`.
    pub total_working_set_bytes: u64,
    /// System-wide commit charge, in bytes.
    pub system_commit_bytes: u64,
    /// Sum of `cpu_ms` over `processes`.
    pub total_cpu_ms: u64,
}

/// Measures our process and every process descended from it.
pub fn snapshot_process_tree() -> Result<MemorySnapshot, String> {
    #[cfg(windows)]
    {
        windows_impl::snapshot_process_tree()
    }
    #[cfg(target_os = "linux")]
    {
        linux_snapshot()
    }
    #[cfg(target_os = "macos")]
    {
        mac_impl::snapshot_process_tree()
    }
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    {
        Err("memory measurement is only implemented on Windows, macOS and Linux".to_owned())
    }
}

/// Linux, for testing on build machines: our own process only.
/// `private_bytes` is resident anonymous memory, the closest match to Private Bytes.
#[cfg(target_os = "linux")]
fn linux_snapshot() -> Result<MemorySnapshot, String> {
    let status = std::fs::read_to_string("/proc/self/status").map_err(|e| e.to_string())?;
    let kib = |name: &str| -> u64 {
        status
            .lines()
            .find(|line| line.starts_with(name))
            .and_then(|line| line.split_whitespace().nth(1))
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(0)
            * 1024
    };
    let process = ProcessMemory {
        pid: std::process::id(),
        parent_pid: 0,
        name: "self".to_owned(),
        private_bytes: kib("RssAnon:"),
        working_set_bytes: kib("VmRSS:"),
        cpu_ms: linux_cpu_ms().unwrap_or(0),
    };
    Ok(MemorySnapshot {
        total_private_bytes: process.private_bytes,
        total_working_set_bytes: process.working_set_bytes,
        total_cpu_ms: process.cpu_ms,
        processes: vec![process],
        system_commit_bytes: 0,
    })
}

/// Processor time this process has used, from `/proc/self/stat` (clock ticks of 10 ms).
#[cfg(target_os = "linux")]
fn linux_cpu_ms() -> Option<u64> {
    let stat = std::fs::read_to_string("/proc/self/stat").ok()?;
    let after_name = stat.rsplit_once(')')?.1;
    let fields: Vec<&str> = after_name.split_whitespace().collect();
    let user: u64 = fields.get(11)?.parse().ok()?;
    let system: u64 = fields.get(12)?.parse().ok()?;
    Some((user + system) * 10)
}

/// How much memory the computer has and how full it is, and any cap on the browser's own
/// memory: a Windows job limit, from `--memory-cap-mb` or from whatever started us.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct MemoryStatus {
    /// Physical memory Windows can use (less than the label on the box when the graphics
    /// chip borrows some).
    pub total_bytes: u64,
    /// How full physical memory is, in percent.
    pub load_percent: u32,
    /// The most memory the browser and its processes may commit, when capped.
    pub cap_bytes: Option<u64>,
    /// Memory committed under the cap now, when Windows reports it.
    pub capped_used_bytes: Option<u64>,
    /// Processes running under the cap.
    pub capped_processes: Option<u32>,
}

impl MemoryStatus {
    /// The memory the browser can use at most: the computer's, or the cap if lower.
    pub fn usable_bytes(&self) -> u64 {
        match self.cap_bytes {
            Some(cap) if self.total_bytes > 0 => cap.min(self.total_bytes),
            Some(cap) => cap,
            None => self.total_bytes,
        }
    }

    /// How close the browser is to running out, in percent: the computer's memory load,
    /// or how much of its cap it has used, whichever is higher.
    pub fn pressure_percent(&self) -> u32 {
        let capped = match (self.capped_used_bytes, self.cap_bytes) {
            (Some(used), Some(cap)) if cap > 0 => (used.saturating_mul(100) / cap).min(100) as u32,
            _ => 0,
        };
        self.load_percent.max(capped)
    }
}

/// Reads [`MemoryStatus`], or `None` where this isn't implemented.
pub fn memory_status() -> Option<MemoryStatus> {
    #[cfg(windows)]
    {
        windows_impl::memory_status()
    }
    #[cfg(target_os = "macos")]
    {
        Some(MemoryStatus {
            total_bytes: mac_impl::total_memory()?,
            load_percent: mac_impl::memory_load_percent()?,
            ..MemoryStatus::default()
        })
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let total = linux_meminfo("MemTotal:")?;
        Some(MemoryStatus {
            total_bytes: total * 1024,
            load_percent: memory_load_percent()?,
            ..MemoryStatus::default()
        })
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
fn linux_meminfo(name: &str) -> Option<u64> {
    std::fs::read_to_string("/proc/meminfo")
        .ok()?
        .lines()
        .find(|line| line.starts_with(name))?
        .split_whitespace()
        .nth(1)?
        .parse()
        .ok()
}

/// Caps the memory this process and every process it starts from now on may commit, as
/// a small laptop would. Past the cap, allocations fail. Call before starting any
/// engine. Windows only.
pub fn cap_memory(bytes: u64) -> Result<(), String> {
    #[cfg(windows)]
    {
        windows_impl::cap_memory(bytes)
    }
    #[cfg(not(windows))]
    {
        let _ = bytes;
        Err("a memory cap needs Windows".to_owned())
    }
}

/// Stops a process at once (for the self-test's crash checks). Returns false if it
/// couldn't.
pub fn end_process(pid: u32) -> bool {
    #[cfg(windows)]
    {
        windows_impl::end_process(pid)
    }
    #[cfg(not(windows))]
    {
        std::process::Command::new("kill")
            .args(["-9", &pid.to_string()])
            .status()
            .is_ok_and(|status| status.success())
    }
}

/// How full the computer's physical memory is, in percent (0 to 100), or `None` where
/// this isn't implemented. The browser puts background tabs to sleep sooner when it's high.
pub fn memory_load_percent() -> Option<u32> {
    #[cfg(windows)]
    {
        windows_impl::memory_load_percent()
    }
    #[cfg(target_os = "linux")]
    {
        let meminfo = std::fs::read_to_string("/proc/meminfo").ok()?;
        let field = |name: &str| -> Option<u64> {
            meminfo
                .lines()
                .find(|line| line.starts_with(name))?
                .split_whitespace()
                .nth(1)?
                .parse()
                .ok()
        };
        let total = field("MemTotal:")?;
        let available = field("MemAvailable:")?;
        (total > 0).then(|| (100 - available.min(total) * 100 / total) as u32)
    }
    #[cfg(target_os = "macos")]
    {
        mac_impl::memory_load_percent()
    }
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    {
        None
    }
}

/// Hands memory the allocator is holding but no longer using back to the system. Freed
/// memory otherwise stays counted against the browser after tabs close: the Windows heap
/// and glibc's malloc keep it for reuse. Cheap enough to call after closing tabs.
pub fn release_free_memory() {
    #[cfg(windows)]
    windows_impl::release_free_memory();
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        unsafe extern "C" {
            fn malloc_trim(pad: usize) -> i32;
        }
        // SAFETY: glibc's malloc_trim only walks the allocator's own free lists.
        unsafe {
            malloc_trim(0);
        }
    }
}

/// A number that changes every time anything is copied to the clipboard, by any program.
/// `None` where the browser can't watch the clipboard (macOS and Linux for now).
pub fn clipboard_sequence() -> Option<u32> {
    #[cfg(windows)]
    {
        windows_impl::clipboard_sequence()
    }
    #[cfg(target_os = "macos")]
    {
        mac_impl::clipboard_sequence()
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        None
    }
}

/// Empties the clipboard. Returns whether it did.
pub fn clear_clipboard() -> bool {
    #[cfg(windows)]
    {
        windows_impl::clear_clipboard()
    }
    #[cfg(target_os = "macos")]
    {
        mac_impl::clear_clipboard()
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        false
    }
}

/// Keeps a window out of screenshots, screen recordings and screen sharing (it shows as
/// black), or lets it back in. `window` is the native handle (an `HWND` on Windows).
/// Returns whether it worked; only Windows can do this for now.
pub fn hide_from_capture(window: isize, hide: bool) -> bool {
    #[cfg(windows)]
    {
        windows_impl::hide_from_capture(window, hide)
    }
    #[cfg(target_os = "macos")]
    {
        mac_impl::hide_from_capture(window, hide)
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = (window, hide);
        false
    }
}

/// A key that went down while lockdown was on, as the system saw it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockKey {
    /// A letter in upper case, or a key's name: `Escape`, `Tab`, `F1`..`F24`, `Meta`
    /// (the Windows key), `Control`, `Shift`, `Alt`, `Command`, or `Other`.
    pub key: String,
    /// Ctrl, or Command on the Mac.
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    /// The key was swallowed so the system didn't act on it.
    pub blocked: bool,
}

/// Keys seen while lockdown is on, waiting to be read.
#[cfg(any(windows, target_os = "macos"))]
pub(crate) static LOCK_KEYS: std::sync::Mutex<Vec<LockKey>> = std::sync::Mutex::new(Vec::new());

#[cfg(any(windows, target_os = "macos"))]
pub(crate) fn push_lock_key(key: LockKey) {
    if let Ok(mut keys) = LOCK_KEYS.lock()
        && keys.len() < 256
    {
        keys.push(key);
    }
}

/// Turns off (or back on) the system's own ways of leaving the app while Focus lockdown
/// runs: on Windows the Windows key, Alt+Tab, Alt+Esc, Ctrl+Esc, Ctrl+Shift+Esc and
/// Alt+F4; on the Mac the Dock, the menu bar, app switching, Force Quit, logging out and
/// Command+Q/W/H/M. Ctrl+Alt+Delete and the power button always work. Every key that goes
/// down meanwhile is kept for [`take_lock_keys`]. Call it on the main thread. Returns
/// whether it took.
pub fn lockdown(on: bool) -> bool {
    #[cfg(windows)]
    {
        windows_impl::lockdown(on)
    }
    #[cfg(target_os = "macos")]
    {
        mac_impl::lockdown(on)
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = on;
        false
    }
}

/// The keys that went down since last asked, while lockdown is on.
pub fn take_lock_keys() -> Vec<LockKey> {
    #[cfg(any(windows, target_os = "macos"))]
    {
        LOCK_KEYS
            .lock()
            .map(|mut keys| std::mem::take(&mut *keys))
            .unwrap_or_default()
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        Vec::new()
    }
}

/// For the self-test: presses keys the way a keyboard does, from another thread, so
/// they pass through the system and lockdown's key watch. Each chord is held together,
/// then let go. Keys are Windows virtual-key codes. Only on Windows.
pub fn press_keys_for_test(chords: Vec<Vec<u16>>) -> bool {
    #[cfg(windows)]
    {
        windows_impl::press_keys(chords);
        true
    }
    #[cfg(not(windows))]
    {
        let _ = chords;
        false
    }
}

/// A picture of part of the screen, cut down by keeping every `step`th pixel each way.
/// Pixels are `[r, g, b]`, row by row from the top left.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScreenGrab {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<[u8; 3]>,
}

impl ScreenGrab {
    /// The pixel at `(x, y)`, or black outside the picture.
    pub fn at(&self, x: u32, y: u32) -> [u8; 3] {
        if x >= self.width || y >= self.height {
            return [0, 0, 0];
        }
        self.pixels[(y * self.width + x) as usize]
    }
}

/// Copies the screen rectangle at `(x, y)` (screen pixels), `width` by `height`, keeping
/// every `step`th pixel. The self-test records the window with this many times a second
/// to catch flashes and jumps. Only Windows can; elsewhere it returns `None`.
pub fn grab_screen(x: i32, y: i32, width: u32, height: u32, step: u32) -> Option<ScreenGrab> {
    #[cfg(windows)]
    {
        windows_impl::grab_screen(x, y, width, height, step.max(1))
    }
    #[cfg(not(windows))]
    {
        let _ = (x, y, width, height, step);
        None
    }
}

/// Takes away Windows' title bar so the browser's own tab strip is the top of the
/// window, keeping the window's resize edges, shadow, snapping and rounded corners.
/// The browser draws its own close, minimize and maximize buttons. Returns whether it
/// worked; only Windows does this.
pub fn merge_title_bar(window: isize) -> bool {
    #[cfg(windows)]
    {
        windows_impl::merge_title_bar(window)
    }
    #[cfg(not(windows))]
    {
        let _ = window;
        false
    }
}

/// Puts up the Mac menu bar (the app, Edit and Window menus), so copy and paste work in
/// pages. Does nothing elsewhere.
pub fn install_menu(app_name: &str) {
    #[cfg(target_os = "macos")]
    mac_impl::install_menu(app_name);
    #[cfg(not(target_os = "macos"))]
    let _ = app_name;
}

/// Tells the user something went wrong, in a window of its own (Windows) or on the
/// terminal (elsewhere). For failures before the browser window exists.
pub fn show_error(title: &str, text: &str) {
    #[cfg(windows)]
    {
        windows_impl::show_error(title, text);
    }
    #[cfg(target_os = "macos")]
    {
        mac_impl::show_error(title, text);
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        eprintln!("{title}: {text}");
    }
}

/// Whether a process is still running; `None` where this can't be told.
pub fn process_alive(pid: u32) -> Option<bool> {
    #[cfg(windows)]
    {
        Some(windows_impl::process_alive(pid))
    }
    #[cfg(unix)]
    {
        // Signal 0 checks the process is there without touching it.
        // SAFETY: kill with signal 0 sends nothing.
        let found = unsafe { libc_kill(pid as i32, 0) } == 0;
        Some(found || std::io::Error::last_os_error().raw_os_error() == Some(1))
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = pid;
        None
    }
}

/// Whether a window is kept out of screen capture now; `None` where this can't be told.
pub fn capture_hidden(window: isize) -> Option<bool> {
    #[cfg(windows)]
    {
        windows_impl::capture_hidden(window)
    }
    #[cfg(target_os = "macos")]
    {
        mac_impl::capture_hidden(window)
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = window;
        None
    }
}

/// Seals a secret so only this user on this PC can read it back (Windows DPAPI). Off
/// Windows it is returned as is for now; macOS should use the Keychain.
pub fn seal_secret(secret: &[u8]) -> Option<Vec<u8>> {
    #[cfg(windows)]
    {
        windows_impl::dpapi(secret, true)
    }
    #[cfg(not(windows))]
    {
        Some(secret.to_vec())
    }
}

/// Reads back a secret sealed by [`seal_secret`].
pub fn unseal_secret(sealed: &[u8]) -> Option<Vec<u8>> {
    #[cfg(windows)]
    {
        windows_impl::dpapi(sealed, false)
    }
    #[cfg(not(windows))]
    {
        Some(sealed.to_vec())
    }
}

/// How asking the user to confirm it's them (Windows Hello) went.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verification {
    Verified,
    /// No Windows Hello on this machine or for this user, or a policy turns it off.
    NotSetUp,
    /// Cancelled, too many tries, the device busy, or an error.
    NotConfirmed,
}

/// Asks the user to confirm it's them with Windows Hello (face, fingerprint or PIN), over
/// `window`. `done` runs once with the answer, on another thread. Off Windows it answers
/// [`Verification::NotSetUp`] at once.
pub fn verify_user(window: isize, message: &str, done: Box<dyn FnOnce(Verification) + Send>) {
    #[cfg(windows)]
    windows_impl::verify_user(window, message, done);
    #[cfg(target_os = "macos")]
    {
        let _ = window;
        mac_impl::verify_user(message, done);
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = (window, message);
        done(Verification::NotSetUp);
    }
}

/// Where the browser keeps its profile and log: `%LOCALAPPDATA%\Oxide` on
/// Windows, `~/Library/Application Support/Oxide` on macOS,
/// `$XDG_DATA_HOME/oxide` (or `~/.local/share/oxide`) elsewhere. A folder from before
/// the browser was named Oxide (`Ruster`, `RustBrowser`) is moved over the first
/// time, so bookmarks and sign-ins are kept.
pub fn data_dir() -> Option<std::path::PathBuf> {
    use std::path::PathBuf;
    let env = |name: &str| {
        std::env::var_os(name)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    let dir = if cfg!(windows) {
        env("LOCALAPPDATA")?.join("Oxide")
    } else if cfg!(target_os = "macos") {
        env("HOME")?.join("Library/Application Support/Oxide")
    } else {
        env("XDG_DATA_HOME")
            .or_else(|| env("HOME").map(|home| home.join(".local/share")))?
            .join("oxide")
    };
    if !dir.exists()
        && let Some(parent) = dir.parent()
    {
        let names: &[&str] = if cfg!(any(windows, target_os = "macos")) {
            &["Ruster", "RustBrowser"]
        } else {
            &["ruster", "rust-browser"]
        };
        if let Some(old) = names
            .iter()
            .map(|name| parent.join(name))
            .find(|old| old.is_dir())
            && let Err(error) = std::fs::rename(&old, &dir)
        {
            log::warn!("moving {} to {}: {error}", old.display(), dir.display());
        }
    }
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir)
}

/// The folder for the browser's caches (HTTP cache, ad block lists), created if needed.
/// `%LOCALAPPDATA%\Oxide\Cache` on Windows, `~/Library/Caches/Oxide` on macOS,
/// `$XDG_CACHE_HOME/oxide` (or `~/.cache/oxide`) elsewhere.
pub fn cache_dir() -> Option<std::path::PathBuf> {
    use std::path::PathBuf;
    let env = |name: &str| {
        std::env::var_os(name)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    let dir = if cfg!(windows) {
        env("LOCALAPPDATA")?.join("Oxide").join("Cache")
    } else if cfg!(target_os = "macos") {
        env("HOME")?.join("Library/Caches/Oxide")
    } else {
        env("XDG_CACHE_HOME")
            .or_else(|| env("HOME").map(|home| home.join(".cache")))?
            .join("oxide")
    };
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir)
}

/// Formats bytes as mebibytes with one decimal, for logs.
pub fn mib(bytes: u64) -> String {
    format!("{:.1} MiB", bytes as f64 / (1024.0 * 1024.0))
}

/// Shows `path` selected in its folder (File Explorer, Finder). Returns whether the
/// file manager started.
pub fn reveal_file(path: &std::path::Path) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        std::process::Command::new("explorer.exe")
            .raw_arg(format!("/select,\"{}\"", path.display()))
            .spawn()
            .is_ok()
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg("-R")
            .arg(path)
            .spawn()
            .is_ok()
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        path.parent().is_some_and(|folder| {
            std::process::Command::new("xdg-open")
                .arg(folder)
                .spawn()
                .is_ok()
        })
    }
}

/// Opens `path` with the app the system uses for it, as double-clicking it would.
pub fn open_file(path: &std::path::Path) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        std::process::Command::new("explorer.exe")
            .raw_arg(format!("\"{}\"", path.display()))
            .spawn()
            .is_ok()
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open").arg(path).spawn().is_ok()
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        std::process::Command::new("xdg-open")
            .arg(path)
            .spawn()
            .is_ok()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn mib_formats() {
        assert_eq!(super::mib(3 * 1024 * 1024 / 2), "1.5 MiB");
    }

    #[cfg(windows)]
    #[test]
    fn snapshot_includes_this_process() {
        let snapshot = super::snapshot_process_tree().expect("snapshot");
        assert_eq!(snapshot.processes[0].pid, std::process::id());
        assert!(snapshot.total_private_bytes > 0);
        assert!(snapshot.system_commit_bytes > 0);
    }
}

#[cfg(unix)]
unsafe extern "C" {
    #[link_name = "kill"]
    fn libc_kill(pid: i32, signal: i32) -> i32;
}

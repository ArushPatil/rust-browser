//! OS-specific helpers the shell needs. All Windows API calls in the project live in this
//! crate, so everything else builds on macOS and Linux unchanged.
//!
//! For step 1 this is memory measurement: Private Bytes for our own process and every
//! process it started (WebView2's browser, GPU, network and renderer processes are all
//! descendants of ours), plus the system-wide commit charge.

use serde::Serialize;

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
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        Err("memory measurement is only implemented on Windows and Linux".to_owned())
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
    };
    Ok(MemorySnapshot {
        total_private_bytes: process.private_bytes,
        total_working_set_bytes: process.working_set_bytes,
        processes: vec![process],
        system_commit_bytes: 0,
    })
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
    #[cfg(not(any(windows, target_os = "linux")))]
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
    #[cfg(not(windows))]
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
    #[cfg(not(windows))]
    {
        false
    }
}

/// Where the browser keeps its profile and log: `%LOCALAPPDATA%\RustBrowser` on
/// Windows, `~/Library/Application Support/RustBrowser` on macOS,
/// `$XDG_DATA_HOME/rust-browser` (or `~/.local/share/rust-browser`) elsewhere.
pub fn data_dir() -> Option<std::path::PathBuf> {
    use std::path::PathBuf;
    let env = |name: &str| {
        std::env::var_os(name)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    let dir = if cfg!(windows) {
        env("LOCALAPPDATA")?.join("RustBrowser")
    } else if cfg!(target_os = "macos") {
        env("HOME")?.join("Library/Application Support/RustBrowser")
    } else {
        env("XDG_DATA_HOME")
            .or_else(|| env("HOME").map(|home| home.join(".local/share")))?
            .join("rust-browser")
    };
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir)
}

/// The folder for the browser's caches (HTTP cache, ad block lists), created if needed.
/// `%LOCALAPPDATA%\RustBrowser\Cache` on Windows, `~/Library/Caches/RustBrowser` on macOS,
/// `$XDG_CACHE_HOME/rust-browser` (or `~/.cache/rust-browser`) elsewhere.
pub fn cache_dir() -> Option<std::path::PathBuf> {
    use std::path::PathBuf;
    let env = |name: &str| {
        std::env::var_os(name)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    let dir = if cfg!(windows) {
        env("LOCALAPPDATA")?.join("RustBrowser").join("Cache")
    } else if cfg!(target_os = "macos") {
        env("HOME")?.join("Library/Caches/RustBrowser")
    } else {
        env("XDG_CACHE_HOME")
            .or_else(|| env("HOME").map(|home| home.join(".cache")))?
            .join("rust-browser")
    };
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir)
}

/// Formats bytes as mebibytes with one decimal, for logs.
pub fn mib(bytes: u64) -> String {
    format!("{:.1} MiB", bytes as f64 / (1024.0 * 1024.0))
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

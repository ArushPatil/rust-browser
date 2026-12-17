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
    #[cfg(not(windows))]
    {
        Err("memory measurement is only implemented on Windows".to_owned())
    }
}

/// Gives keyboard focus to a child window (Servo's area) inside our main window.
///
/// Returns false where this isn't implemented; the caller then uses its window toolkit's
/// own focus call, which works for child windows on macOS but not on Windows.
pub fn focus_child_window(window: raw_window_handle::RawWindowHandle) -> bool {
    #[cfg(windows)]
    {
        windows_impl::focus_child_window(window)
    }
    #[cfg(not(windows))]
    {
        let _ = window;
        false
    }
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

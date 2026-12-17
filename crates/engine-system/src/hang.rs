//! Keeps Edge's engine from freezing the browser.
//!
//! Some WebView2 calls wait for Edge's browser process: making a tab's view, closing
//! one, showing or hiding it. If that process stops answering (for instance when
//! memory has run out), the browser's window would freeze with it. Each such call is
//! marked here; a watchdog thread sees a call that has waited `HANG_LIMIT` and ends
//! Edge's processes, so the call returns and the browser starts the engine again with
//! every tab kept, as it does when Edge's engine stops by itself.
//!
//! Making a view waits in a message loop for WebView2's answer, and if Edge's process is
//! gone that answer never comes. So the watchdog also posts a quit message to the waiting
//! thread: that loop ends on it and the call returns an error the browser handles. It is
//! posted only while a marked call waits, so it never reaches the browser's own loop.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

/// How long one call into Edge's engine may wait before the engine is treated as hung.
pub const HANG_LIMIT: Duration = Duration::from_secs(20);

static START: OnceLock<Instant> = OnceLock::new();
static WATCHDOG: OnceLock<()> = OnceLock::new();
/// When the outermost call now waiting began, in ms since `START` (0: none waiting).
static BUSY_SINCE_MS: AtomicU64 = AtomicU64::new(0);
static ENDED: AtomicUsize = AtomicUsize::new(0);
/// The thread making the calls (the browser's window thread).
static CALLER: AtomicU32 = AtomicU32::new(0);
/// The engine call or step most recently entered, for reports of a freeze.
static LAST: std::sync::Mutex<&'static str> = std::sync::Mutex::new("none");

/// Notes what the engine is doing, so a freeze report can say where it stood.
pub(crate) fn note(what: &'static str) {
    if let Ok(mut last) = LAST.try_lock() {
        *last = what;
    }
}

/// The engine call or step most recently entered.
pub fn last_engine_step() -> &'static str {
    LAST.lock().map(|last| *last).unwrap_or("unknown")
}

fn now_ms() -> u64 {
    START.get_or_init(Instant::now).elapsed().as_millis() as u64 + 1
}

/// How many times the watchdog has ended a hung engine since the browser started.
pub fn hangs_ended() -> usize {
    ENDED.load(Ordering::SeqCst)
}

/// Marks a call into the engine for as long as it lives.
pub(crate) struct EngineCall {
    outermost: bool,
}

impl EngineCall {
    pub(crate) fn enter(what: &'static str) -> Self {
        start_watchdog();
        note(what);
        CALLER.store(current_thread(), Ordering::SeqCst);
        let outermost = BUSY_SINCE_MS
            .compare_exchange(0, now_ms(), Ordering::SeqCst, Ordering::SeqCst)
            .is_ok();
        EngineCall { outermost }
    }
}

impl Drop for EngineCall {
    fn drop(&mut self) {
        if self.outermost {
            BUSY_SINCE_MS.store(0, Ordering::SeqCst);
        }
    }
}

fn start_watchdog() {
    WATCHDOG.get_or_init(|| {
        let spawned = std::thread::Builder::new()
            .name("engine watchdog".into())
            .spawn(|| {
                loop {
                    std::thread::sleep(Duration::from_secs(1));
                    let since = BUSY_SINCE_MS.load(Ordering::SeqCst);
                    if since == 0 || now_ms().saturating_sub(since) < HANG_LIMIT.as_millis() as u64
                    {
                        continue;
                    }
                    let ended = end_engine_processes();
                    log::error!(
                        "Edge's engine hasn't answered for {} s (in {}); ended its {ended} processes so the browser can start it again",
                        HANG_LIMIT.as_secs(),
                        last_engine_step()
                    );
                    ENDED.fetch_add(1, Ordering::SeqCst);
                    // Give WebView2 a moment to answer the waiting call now that Edge is
                    // gone; if it still waits, end its wait.
                    std::thread::sleep(Duration::from_secs(2));
                    if BUSY_SINCE_MS.load(Ordering::SeqCst) == since {
                        log::error!("a call into Edge's engine still waits; cancelling it");
                        cancel_wait(CALLER.load(Ordering::SeqCst));
                    }
                    // Give the restart its own full wait before acting again.
                    let _ = BUSY_SINCE_MS.compare_exchange(
                        since,
                        now_ms(),
                        Ordering::SeqCst,
                        Ordering::SeqCst,
                    );
                }
            });
        if let Err(error) = spawned {
            log::warn!("the engine watchdog didn't start: {error}");
        }
    });
}

/// Ends Edge's browser processes that this browser started (their page processes go
/// with them). Returns how many were ended.
fn end_engine_processes() -> usize {
    let me = std::process::id();
    let Ok(snapshot) = platform::snapshot_process_tree() else {
        return 0;
    };
    snapshot
        .processes
        .iter()
        .filter(|p| p.parent_pid == me && p.name.to_lowercase().contains("msedgewebview2"))
        .filter(|p| platform::end_process(p.pid))
        .count()
}

#[cfg(windows)]
fn current_thread() -> u32 {
    // SAFETY: no arguments; always succeeds.
    unsafe { windows::Win32::System::Threading::GetCurrentThreadId() }
}

#[cfg(not(windows))]
fn current_thread() -> u32 {
    0
}

/// Ends the message loop a WebView2 call is waiting in on `thread`.
#[cfg(windows)]
fn cancel_wait(thread: u32) {
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{PostThreadMessageW, WM_QUIT};
    if thread == 0 {
        return;
    }
    // SAFETY: posting a message to a thread id has no memory-safety requirements; it
    // fails harmlessly if the thread has gone.
    if let Err(error) = unsafe { PostThreadMessageW(thread, WM_QUIT, WPARAM(0), LPARAM(0)) } {
        log::warn!("couldn't cancel the waiting call: {error}");
    }
}

#[cfg(not(windows))]
fn cancel_wait(_thread: u32) {}

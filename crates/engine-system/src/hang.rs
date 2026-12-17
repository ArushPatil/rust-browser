//! Keeps Edge's engine from freezing the browser.
//!
//! Some WebView2 calls wait for Edge's browser process: making a tab's view, closing
//! one, showing or hiding it. If that process stops answering (for instance when
//! memory has run out), the browser's window would freeze with it. Each such call is
//! marked here; a watchdog thread sees a call that has waited `HANG_LIMIT` and ends
//! Edge's processes, so the call returns and the browser starts the engine again with
//! every tab kept, as it does when Edge's engine stops by itself.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

/// How long one call into Edge's engine may wait before the engine is treated as hung.
pub const HANG_LIMIT: Duration = Duration::from_secs(20);

static START: OnceLock<Instant> = OnceLock::new();
static WATCHDOG: OnceLock<()> = OnceLock::new();
/// When the outermost call now waiting began, in ms since `START` (0: none waiting).
static BUSY_SINCE_MS: AtomicU64 = AtomicU64::new(0);
static ENDED: AtomicUsize = AtomicUsize::new(0);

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
    pub(crate) fn enter() -> Self {
        start_watchdog();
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
                        "Edge's engine hasn't answered for {} s; ended its {ended} processes so the browser can start it again",
                        HANG_LIMIT.as_secs()
                    );
                    ENDED.fetch_add(1, Ordering::SeqCst);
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

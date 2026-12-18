//! `browser --self-test [report.json]`: drives the real browser through the things that
//! can go wrong and writes what it found to a report (by default `selftest-report.json`
//! in the current folder). The exit code is 0 when every check passes.
//!
//! It runs in a fresh, throwaway data folder (the real profile is never touched), with
//! short timers so tab suspend and tab sleep happen within seconds, and serves its own
//! test pages from a small web server on 127.0.0.1. A few checks need the internet
//! (https upgrades, a bank site in Bank mode); without it they are reported as skipped.
//!
//! `--low-memory` runs a second set instead, under a memory cap like a small laptop's:
//! many heavy tabs, a page that eats all the memory it can, and Edge's engine stopping.

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use engine_api::{Engine, LoadState, Url};
use serde::Serialize;

use super::Running;

#[path = "selftest_more.rs"]
mod more;
use crate::modes::Mode;
use crate::ui;

/// Set when every check passed, for the exit code.
pub static PASSED: AtomicBool = AtomicBool::new(false);

/// For the watchdog: when the test last moved (ms since it began), when it finished
/// (0 until then) and the step it is on.
static BEAT_MS: AtomicU64 = AtomicU64::new(0);
static FINISHED_MS: AtomicU64 = AtomicU64::new(0);
static STEP_NAME: Mutex<&'static str> = Mutex::new("starting");
/// The browser's main loop may stand still this long before the watchdog stops it.
const STUCK_LIMIT: Duration = Duration::from_secs(90);
/// After the report is written, the browser has this long to close.
const CLOSE_LIMIT: Duration = Duration::from_secs(30);

/// Watches the test from its own thread. If the browser's main loop stops moving, or the
/// browser doesn't close after the report, it logs where it stood and ends the process
/// with code 3, so a hang shows as a failure with a reason instead of a silent timeout.
fn start_watchdog(began: Instant) {
    let spawned = std::thread::Builder::new()
        .name("self-test watchdog".into())
        .spawn(move || {
            loop {
                std::thread::sleep(Duration::from_secs(2));
                let now = began.elapsed().as_millis() as u64;
                let finished = FINISHED_MS.load(Ordering::SeqCst);
                let step = STEP_NAME.lock().map(|s| *s).unwrap_or("unknown");
                if finished > 0 {
                    if now.saturating_sub(finished) > CLOSE_LIMIT.as_millis() as u64 {
                        log::error!(
                            "self-test watchdog: the report was written but the browser didn't close in {} s; ending it",
                            CLOSE_LIMIT.as_secs()
                        );
                        log::logger().flush();
                        std::process::exit(3);
                    }
                    continue;
                }
                let beat = BEAT_MS.load(Ordering::SeqCst);
                if now.saturating_sub(beat) > STUCK_LIMIT.as_millis() as u64 {
                    let place = super::PLACE.lock().map(|p| *p).unwrap_or("unknown");
                    #[cfg(any(windows, target_os = "macos"))]
                    let engine = engine_system::last_engine_step();
                    #[cfg(not(any(windows, target_os = "macos")))]
                    let engine = "none";
                    log::error!(
                        "self-test watchdog: the browser's main loop hasn't moved for {} s, during \"{step}\" (last in {place}; engine last in {engine}); ending it",
                        STUCK_LIMIT.as_secs()
                    );
                    log::logger().flush();
                    std::process::exit(3);
                }
            }
        });
    if let Err(error) = spawned {
        log::warn!("self-test watchdog didn't start: {error}");
    }
}

/// How many busy tabs the memory checks open.
const BUSY_TABS: usize = 20;
/// How many heavy tabs (about 48 MB each) the low-memory checks open.
const HEAVY_TABS: usize = 40;
/// How long one check may take before it fails.
const STEP_LIMIT: Duration = Duration::from_secs(150);

/// Sets up the throwaway profile and short timers (the real timers for the low-memory
/// checks). Call before anything reads them.
pub fn prepare(low_memory: bool) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("oxide-selftest-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::create_dir_all(&dir);
    // SAFETY: called first thing in `main`, before any other thread exists.
    unsafe {
        std::env::set_var("LOCALAPPDATA", &dir);
        std::env::set_var("XDG_DATA_HOME", &dir);
        if !low_memory {
            std::env::set_var("RUST_BROWSER_SUSPEND_SECONDS", "3");
            std::env::set_var("RUST_BROWSER_SLEEP_MINUTES", "1");
        }
        std::env::set_var("RUST_BROWSER_BANK_HELLO", "off");
        std::env::set_var("RUST_BROWSER_POLICY", dir.join("no-policy.json"));
    }
    dir
}

#[derive(Debug, Serialize)]
struct Check {
    name: &'static str,
    ok: Option<bool>,
    detail: String,
    seconds: f64,
}

#[derive(Debug, Default, Serialize)]
struct Numbers {
    startup_ms: u128,
    first_page_ms: u128,
    download_ms: u128,
    busy_tabs_load_ms: u128,
    memory_baseline_mib: u64,
    memory_peak_mib: u64,
    memory_after_suspend_mib: u64,
    memory_after_sleep_mib: u64,
    memory_after_close_mib: u64,
    memory_after_churn_mib: u64,
    memory_final_mib: u64,
    cpu_idle_percent_of_one_core: f64,
    processes_peak: usize,
    processes_final: usize,
    engine_restart_ms: u128,
    memory_cap_mib: u64,
    heavy_tabs_opened: usize,
    tabs_slept_for_memory: usize,
    page_crashes: usize,
    engine_restarts: usize,
    peak_pressure_percent: u32,
    sleeping_tabs_woken: usize,
    wake_ms_median: u128,
    wake_ms_max: u128,
    memory_after_wake_mib: u64,
    low_memory_wake_ms_median: u128,
    low_memory_wake_ms_max: u128,
    engine_hangs_ended: usize,
}

#[derive(Debug, Serialize)]
struct Report {
    passed: bool,
    version: &'static str,
    os: &'static str,
    total_seconds: f64,
    numbers: Numbers,
    checks: Vec<Check>,
}

type Step = fn(&mut SelfTest, &mut Running) -> Progress;

enum Progress {
    Wait,
    Pass(String),
    Fail(String),
    Skip(String),
}

pub struct SelfTest {
    report_path: PathBuf,
    data_dir: PathBuf,
    base: String,
    /// How tall the suggestion list opened, in logical pixels.
    list_height: u32,
    /// Per-step scratch text.
    text: String,
    began: Instant,
    step: usize,
    step_began: Instant,
    /// Per-step scratch: a counter and a remembered time or number.
    stage: u32,
    mark: Instant,
    cpu_mark: u64,
    churn_left: u32,
    checks: Vec<Check>,
    numbers: Numbers,
    peak: u64,
    baseline: u64,
    online: bool,
    sealed_folder: Option<PathBuf>,
    reported: bool,
    low_memory: bool,
    /// Per-step scratch: a count, the browser's counters at the start, tab ids.
    count: usize,
    saved: (usize, usize, usize),
    ids: Vec<u64>,
    /// How long each sleeping tab took, from being picked to its page fully loaded.
    times: Vec<u128>,
    /// The Focus plan the person had before the Focus menu step changed it.
    plan: Option<crate::focus::Plan>,
    /// Scratch for the steps that record the screen.
    visual: more::Visual,
}

/// A sleeping tab must be back at its page within these, or the check fails.
const WAKE_MEDIAN_LIMIT_MS: u128 = 1500;
const WAKE_MAX_LIMIT_MS: u128 = 4000;
/// On the 1.5 GB budget each page rebuilds 48 MB while the browser makes room.
const LOW_WAKE_MEDIAN_LIMIT_MS: u128 = 3000;
const LOW_WAKE_MAX_LIMIT_MS: u128 = 10000;
/// How many sleeping tabs the normal run wakes one after another.
const TABS_TO_WAKE: usize = 8;

fn median_max(times: &[u128]) -> (u128, u128) {
    if times.is_empty() {
        return (0, 0);
    }
    let mut sorted = times.to_vec();
    sorted.sort_unstable();
    (sorted[sorted.len() / 2], sorted[sorted.len() - 1])
}

impl SelfTest {
    pub fn new(
        report_path: PathBuf,
        data_dir: PathBuf,
        began: Instant,
        low_memory: bool,
    ) -> std::io::Result<Self> {
        let port = serve()?;
        BEAT_MS.store(began.elapsed().as_millis() as u64, Ordering::SeqCst);
        start_watchdog(began);
        Ok(SelfTest {
            report_path,
            data_dir,
            base: format!("http://127.0.0.1:{port}"),
            list_height: 0,
            text: String::new(),
            plan: None,
            began,
            step: 0,
            step_began: Instant::now(),
            stage: 0,
            mark: Instant::now(),
            cpu_mark: 0,
            churn_left: 30,
            checks: Vec::new(),
            numbers: Numbers::default(),
            peak: 0,
            baseline: 0,
            online: true,
            sealed_folder: None,
            reported: false,
            low_memory,
            count: 0,
            saved: (0, 0, 0),
            ids: Vec::new(),
            times: Vec::new(),
            visual: more::Visual::default(),
        })
    }

    /// Moves the test on. Returns true when it has finished and the browser should quit.
    pub(super) fn drive(&mut self, r: &mut Running) -> bool {
        let low_memory: &[(&'static str, Step)] = &[
            ("browser starts and shows a tab", Self::start),
            ("the browser knows its memory budget", Self::budget),
            ("40 heavy tabs on a 1.5 GB budget", Self::heavy_tabs),
            ("every tab comes back when picked", Self::all_back),
            (
                "a page that eats all the memory it can is stopped",
                Self::hog,
            ),
            (
                "Edge's browser process stopping is recovered",
                Self::engine_restart,
            ),
            ("the browser is still healthy at the end", Self::finish_low),
        ];
        let steps: &[(&'static str, Step)] = &[
            ("browser starts and shows a tab", Self::start),
            ("a page loads", Self::first_page),
            (
                "a bookmark saves and shows on the new tab page",
                Self::bookmarks,
            ),
            ("20 busy tabs open and load", Self::busy_tabs),
            (
                "hidden tabs are suspended and idle CPU is low",
                Self::suspend,
            ),
            ("unused tabs go to sleep and give memory back", Self::sleep),
            ("a sleeping tab wakes at its page", Self::wake),
            ("closing tabs gives memory back", Self::close_all),
            (
                "opening and closing 30 tabs quickly leaks nothing",
                Self::churn,
            ),
            (
                "a page's pop-up opens as a tab and closes itself",
                Self::popup,
            ),
            ("a file downloads to the Downloads folder", Self::download),
            ("a lookalike bank site is stopped", Self::lookalike),
            (
                "a bank site asked for over http loads over https",
                Self::upgrade,
            ),
            (
                "plain http sites are tried over https first",
                Self::https_first,
            ),
            (
                "link trackers are removed and sites are asked not to track",
                Self::privacy,
            ),
            ("the address bar suggests as you type", Self::suggestions),
            (
                "the mode switch's glass slides, then rests",
                Self::mode_glass,
            ),
            ("the Focus timer's menu starts a pomodoro", Self::focus_menu),
            ("YouTube's ads are taken out", Self::youtube),
            (
                "ad requests are stopped before they load",
                Self::ad_requests,
            ),
            ("Focus blocks distracting sites", Self::focus),
            ("Bank opens sealed and refuses other sites", Self::bank),
            ("Bank is hidden from screen capture", Self::capture),
            ("closing Bank deletes its storage", Self::bank_closed),
            ("Private keeps nothing between sessions", Self::private),
            ("switching modes quickly breaks nothing", Self::switch_storm),
            (
                "a new tab opens and closes without a white flash",
                Self::new_tab_flash,
            ),
            (
                "all twelve switches between the four modes are clean",
                Self::mode_switch_pictures,
            ),
            (
                "a storm of opening, closing and picking tabs leaves the right tab up",
                Self::tab_storm,
            ),
            (
                "switching modes mid-switch leaves one mode on screen",
                Self::mode_storm,
            ),
            ("odd addresses load nothing unsafe", Self::odd_addresses),
            ("a pop-up flood doesn't flood the tabs", Self::popup_flood),
            (
                "a page stuck in a loop doesn't stop the browser",
                Self::stuck_page,
            ),
            (
                "resizing mid-change keeps the page under the toolbar",
                Self::resize_storm,
            ),
            (
                "a closed tab comes back with Ctrl+Shift+T",
                Self::reopen_closed,
            ),
            (
                "Everyday's tabs come back after a restart",
                Self::session_restore,
            ),
            (
                "middle-click closes a tab; double-click on the tab row opens one",
                Self::tab_row_clicks,
            ),
            (
                "History, Bookmarks and Settings show, change and keep what's set",
                Self::library,
            ),
            (
                "Focus lockdown holds, shows the way out, and lets go only by it",
                Self::lockdown,
            ),
            (
                "Bank's activity log is signed and in order",
                Self::activity_log,
            ),
            (
                "Edge's browser process stopping is recovered",
                Self::engine_restart,
            ),
            ("the browser is still healthy at the end", Self::finish),
        ];
        let steps = if self.low_memory { low_memory } else { steps };
        BEAT_MS.store(self.began.elapsed().as_millis() as u64, Ordering::SeqCst);
        if let (Some((name, _)), Ok(mut current)) = (steps.get(self.step), STEP_NAME.lock()) {
            *current = name;
        }
        let Some((name, run)) = steps.get(self.step) else {
            // Write the report once: the event loop can ask again before it stops.
            if !self.reported {
                self.reported = true;
                self.write_report();
            }
            return true;
        };
        let progress = run(self, r);
        let progress = match progress {
            Progress::Wait if self.step_began.elapsed() > STEP_LIMIT => {
                Progress::Fail(format!("timed out after {} s", STEP_LIMIT.as_secs()))
            }
            other => other,
        };
        let (ok, detail) = match progress {
            Progress::Wait => return false,
            Progress::Pass(detail) => (Some(true), detail),
            Progress::Fail(detail) => (Some(false), detail),
            Progress::Skip(detail) => (None, detail),
        };
        let verdict = match ok {
            Some(true) => "PASS",
            Some(false) => "FAIL",
            None => "SKIP",
        };
        log::info!("self-test {verdict}: {name}: {detail}");
        self.checks.push(Check {
            name,
            ok,
            detail,
            seconds: self.step_began.elapsed().as_secs_f64(),
        });
        self.step += 1;
        self.step_began = Instant::now();
        self.stage = 0;
        self.count = 0;
        self.ids.clear();
        self.times.clear();
        self.visual = more::Visual::default();
        self.mark = Instant::now();
        false
    }

    fn url(&self, path: &str) -> Url {
        Url::parse(&format!("{}{path}", self.base)).expect("test address")
    }

    fn write_report(&mut self) {
        let passed = self.checks.iter().all(|check| check.ok != Some(false));
        PASSED.store(passed, Ordering::SeqCst);
        #[cfg(any(windows, target_os = "macos"))]
        {
            self.numbers.engine_hangs_ended = engine_system::hangs_ended();
        }
        let report = Report {
            passed,
            version: env!("CARGO_PKG_VERSION"),
            os: std::env::consts::OS,
            total_seconds: self.began.elapsed().as_secs_f64(),
            numbers: std::mem::take(&mut self.numbers),
            checks: std::mem::take(&mut self.checks),
        };
        let text = serde_json::to_string_pretty(&report).unwrap_or_default();
        if let Err(error) = std::fs::write(&self.report_path, &text) {
            log::error!("writing {}: {error}", self.report_path.display());
        }
        let failed = report.checks.iter().filter(|c| c.ok == Some(false)).count();
        log::info!(
            "self-test finished: {} checks, {failed} failed; report in {}",
            report.checks.len(),
            self.report_path.display()
        );
        FINISHED_MS.store(
            self.began.elapsed().as_millis().max(1) as u64,
            Ordering::SeqCst,
        );
    }

    // ---- helpers ----

    fn memory(&mut self) -> (u64, usize, u64) {
        match platform::snapshot_process_tree() {
            Ok(snapshot) => {
                self.peak = self.peak.max(snapshot.total_private_bytes);
                self.numbers.processes_peak =
                    self.numbers.processes_peak.max(snapshot.processes.len());
                (
                    snapshot.total_private_bytes,
                    snapshot.processes.len(),
                    snapshot.total_cpu_ms,
                )
            }
            Err(_) => (0, 0, 0),
        }
    }

    fn tab_titles(r: &Running) -> Vec<(u64, Option<String>, Option<LoadState>, bool)> {
        r.space
            .tabs
            .iter()
            .map(|tab| {
                let info = (!tab.asleep)
                    .then(|| r.space.system.tab_info(tab.engine_tab))
                    .flatten();
                (
                    tab.id,
                    info.as_ref().and_then(|i| i.title.clone()),
                    info.as_ref().and_then(|i| i.load),
                    tab.asleep,
                )
            })
            .collect()
    }

    fn active_info(r: &Running) -> Option<engine_api::TabInfo> {
        let tab = r.space.tabs.active()?;
        r.space.system.tab_info(tab.engine_tab)
    }

    fn active_title(r: &Running) -> String {
        Self::active_info(r)
            .and_then(|info| info.title)
            .unwrap_or_default()
    }

    fn active_url(r: &Running) -> String {
        Self::active_info(r)
            .and_then(|info| info.url)
            .unwrap_or_default()
    }

    fn navigate(r: &mut Running, url: &str) {
        r.notice = None;
        r.navigate(url);
    }

    /// Closes every tab of the mode showing but `keep`.
    fn close_others(r: &mut Running, keep: Option<u64>) {
        let ids: Vec<u64> = r
            .space
            .tabs
            .iter()
            .map(|tab| tab.id)
            .filter(|id| Some(*id) != keep)
            .collect();
        for id in ids {
            r.close_tab(id);
        }
    }

    /// Asks for a picture of the screen, named `name`. The Windows build job watches for
    /// these files and takes the pictures, so the interface can be looked at.
    fn screenshot(&self, name: &str) {
        if let Some(dir) = self.report_path.parent() {
            let _ = std::fs::write(dir.join(format!("shot-request-{name}")), b"");
        }
    }

    fn mib(bytes: u64) -> u64 {
        bytes / (1024 * 1024)
    }

    fn after(&self, secs: u64) -> bool {
        self.mark.elapsed() >= Duration::from_secs(secs)
    }

    // ---- steps ----

    fn start(&mut self, r: &mut Running) -> Progress {
        let loaded = Self::active_info(r).is_some_and(|i| i.load == Some(LoadState::Complete));
        if !loaded || r.space.tabs.iter().count() != 1 {
            return Progress::Wait;
        }
        if self.stage == 0 {
            self.numbers.startup_ms = self.began.elapsed().as_millis();
            self.stage = 1;
            self.mark = Instant::now();
        }
        // Let the browser settle before the baseline.
        if !self.after(3) {
            return Progress::Wait;
        }
        let (memory, processes, _) = self.memory();
        self.baseline = memory;
        self.peak = memory;
        self.numbers.memory_baseline_mib = Self::mib(memory);
        Progress::Pass(format!(
            "ready in {} ms; {} MiB across {processes} processes",
            self.numbers.startup_ms,
            Self::mib(memory)
        ))
    }

    fn first_page(&mut self, r: &mut Running) -> Progress {
        if self.stage == 0 {
            let url = self.url("/page?n=0");
            Self::navigate(r, url.as_str());
            self.stage = 1;
            self.mark = Instant::now();
            return Progress::Wait;
        }
        let info = Self::active_info(r).unwrap_or_default();
        if info.title.as_deref() == Some("page 0") && info.load == Some(LoadState::Complete) {
            self.numbers.first_page_ms = self.mark.elapsed().as_millis();
            return Progress::Pass(format!("loaded in {} ms", self.numbers.first_page_ms));
        }
        Progress::Wait
    }

    fn busy_tabs(&mut self, r: &mut Running) -> Progress {
        if self.stage == 0 {
            for n in 1..=BUSY_TABS {
                let url = self.url(&format!("/busy?n={n}"));
                r.open_new_tab(Some(url));
            }
            self.stage = 1;
            self.mark = Instant::now();
            return Progress::Wait;
        }
        self.memory();
        let tabs = Self::tab_titles(r);
        let busy_loaded = tabs
            .iter()
            .filter(|(_, title, load, _)| {
                title.as_deref().is_some_and(|t| t.starts_with("busy "))
                    && *load == Some(LoadState::Complete)
            })
            .count();
        if self.stage == 1 {
            if busy_loaded < BUSY_TABS {
                return Progress::Wait;
            }
            self.numbers.busy_tabs_load_ms = self.mark.elapsed().as_millis();
            self.stage = 2;
            self.mark = Instant::now();
        }
        // Give the pages time to fill their memory.
        if !self.after(4) {
            return Progress::Wait;
        }
        let (memory, processes, _) = self.memory();
        self.numbers.memory_peak_mib = Self::mib(self.peak);
        if tabs.len() != BUSY_TABS + 1 {
            return Progress::Fail(format!("{} tabs instead of {}", tabs.len(), BUSY_TABS + 1));
        }
        Progress::Pass(format!(
            "all loaded in {} ms; {} MiB across {processes} processes",
            self.numbers.busy_tabs_load_ms,
            Self::mib(memory)
        ))
    }

    fn suspend(&mut self, r: &mut Running) -> Progress {
        if self.stage == 0 {
            // Show the quiet page so every busy tab is hidden.
            let first = r.space.tabs.iter().next().map(|tab| tab.id);
            if let Some(first) = first {
                r.activate(first);
            }
            self.stage = 1;
            self.mark = Instant::now();
            return Progress::Wait;
        }
        if self.stage == 1 {
            r.space.system.tidy();
            let suspended = r.space.system.suspended_count();
            if cfg!(windows) && suspended < BUSY_TABS {
                return Progress::Wait;
            }
            let (_, _, cpu) = self.memory();
            self.cpu_mark = cpu;
            self.stage = 2;
            self.mark = Instant::now();
            return Progress::Wait;
        }
        if !self.after(10) {
            return Progress::Wait;
        }
        let (memory, _, cpu) = self.memory();
        let seconds = self.mark.elapsed().as_secs_f64();
        let percent = cpu.saturating_sub(self.cpu_mark) as f64 / (seconds * 10.0);
        self.numbers.cpu_idle_percent_of_one_core = (percent * 10.0).round() / 10.0;
        self.numbers.memory_after_suspend_mib = Self::mib(memory);
        let detail = format!(
            "{} tabs suspended; idle CPU {:.1}% of one core with {BUSY_TABS} busy pages hidden; {} MiB",
            r.space.system.suspended_count(),
            percent,
            Self::mib(memory)
        );
        if !cfg!(windows) {
            return Progress::Skip(format!("tab suspend is Windows only; {detail}"));
        }
        if percent > 25.0 {
            return Progress::Fail(detail);
        }
        Progress::Pass(detail)
    }

    fn sleep(&mut self, r: &mut Running) -> Progress {
        if self.stage == 0 {
            if !self.after(1) {
                return Progress::Wait;
            }
            self.mark = Instant::now();
            r.space.tidy();
            let asleep = r.space.asleep.len();
            if asleep < BUSY_TABS {
                return Progress::Wait;
            }
            self.stage = 1;
            self.mark = Instant::now();
            return Progress::Wait;
        }
        // Give WebView2 time to end the closed pages' processes.
        if !self.after(8) {
            return Progress::Wait;
        }
        let (memory, processes, _) = self.memory();
        self.numbers.memory_after_sleep_mib = Self::mib(memory);
        let grown = self.peak.saturating_sub(self.baseline);
        let kept = memory.saturating_sub(self.baseline);
        let detail = format!(
            "{} tabs asleep; {} MiB ({processes} processes), peak was {} MiB",
            r.space.asleep.len(),
            Self::mib(memory),
            Self::mib(self.peak)
        );
        if kept * 100 > grown * 40 && kept > 150 * 1024 * 1024 {
            return Progress::Fail(format!("too little memory came back: {detail}"));
        }
        Progress::Pass(detail)
    }

    /// Wakes sleeping tabs one after another and times each, from the pick to its page
    /// fully loaded. Slow waking fails the check.
    fn wake(&mut self, r: &mut Running) -> Progress {
        if self.stage == 0 {
            self.ids = r
                .space
                .tabs
                .iter()
                .filter(|tab| tab.asleep)
                .map(|tab| tab.id)
                .take(TABS_TO_WAKE)
                .collect();
            let Some(&first) = self.ids.first() else {
                return Progress::Fail("no sleeping tab to wake".into());
            };
            self.count = 0;
            self.mark = Instant::now();
            r.activate(first);
            self.stage = 1;
            return Progress::Wait;
        }
        let Some(&id) = self.ids.get(self.count) else {
            let (median, max) = median_max(&self.times);
            let (memory, _, _) = self.memory();
            self.numbers.sleeping_tabs_woken = self.times.len();
            self.numbers.wake_ms_median = median;
            self.numbers.wake_ms_max = max;
            self.numbers.memory_after_wake_mib = Self::mib(memory);
            let list = self
                .times
                .iter()
                .map(|t| t.to_string())
                .collect::<Vec<_>>()
                .join(", ");
            let detail = format!(
                "{} sleeping tabs woke at their pages: median {median} ms, slowest {max} ms ({list} ms); memory after {} MiB",
                self.times.len(),
                Self::mib(memory)
            );
            if median > WAKE_MEDIAN_LIMIT_MS || max > WAKE_MAX_LIMIT_MS {
                return Progress::Fail(format!(
                    "waking is too slow (limits: median {WAKE_MEDIAN_LIMIT_MS} ms, slowest {WAKE_MAX_LIMIT_MS} ms). {detail}"
                ));
            }
            return Progress::Pass(detail);
        };
        let info = Self::active_info(r).unwrap_or_default();
        let woke = r
            .space
            .tabs
            .active()
            .is_some_and(|tab| tab.id == id && !tab.asleep);
        if woke
            && info.load == Some(LoadState::Complete)
            && info
                .title
                .as_deref()
                .is_some_and(|t| t.starts_with("busy "))
        {
            self.times.push(self.mark.elapsed().as_millis());
            self.count += 1;
            if let Some(&next) = self.ids.get(self.count) {
                self.mark = Instant::now();
                r.activate(next);
            }
            return Progress::Wait;
        }
        if self.after(10) {
            return Progress::Fail(format!(
                "sleeping tab {} of {} didn't wake in 10 s (it shows \"{}\")",
                self.count + 1,
                self.ids.len(),
                info.title.unwrap_or_default()
            ));
        }
        Progress::Wait
    }

    fn close_all(&mut self, r: &mut Running) -> Progress {
        if self.stage == 0 {
            let first = r.space.tabs.iter().next().map(|tab| tab.id);
            Self::close_others(r, first);
            self.stage = 1;
            self.mark = Instant::now();
            return Progress::Wait;
        }
        if !self.after(8) {
            return Progress::Wait;
        }
        let (memory, processes, _) = self.memory();
        self.numbers.memory_after_close_mib = Self::mib(memory);
        let tabs = r.space.tabs.iter().count();
        let engine_tabs = r.space.system.tabs().len();
        let kept = memory.saturating_sub(self.baseline);
        let detail = format!(
            "{tabs} tab left ({engine_tabs} in the engine); {} MiB across {processes} processes, started at {} MiB",
            Self::mib(memory),
            Self::mib(self.baseline)
        );
        if tabs != 1 || engine_tabs != 1 || !r.space.asleep.is_empty() {
            return Progress::Fail(format!("tabs left behind: {detail}"));
        }
        // One tab left: the interface is back to Safari's single bar.
        r.sync_interface();
        let top = r.page_bounds().y;
        let one_bar = (crate::ui::COMPACT_HEIGHT * r.main.scale_factor()).round() as i32;
        if !r.compact || top != one_bar {
            return Progress::Fail(format!(
                "with one tab the interface should be one bar ({one_bar} px), but the page starts at {top} px"
            ));
        }
        let detail = format!(
            "{detail}; one bar again ({top} px); measured {} s after closing",
            self.mark.elapsed().as_secs()
        );
        if kept > 200 * 1024 * 1024 {
            // A busy machine ends the closed tabs' page processes later; give it 30 s.
            if !self.after(30) {
                return Progress::Wait;
            }
            return Progress::Fail(format!("memory didn't come back: {detail}"));
        }
        Progress::Pass(detail)
    }

    fn bookmarks(&mut self, r: &mut Running) -> Progress {
        let page = self.url("/page?n=0").to_string();
        match self.stage {
            0 => {
                self.screenshot("1-page");
                self.stage = 1;
                self.mark = Instant::now();
                Progress::Wait
            }
            1 if self.after(3) => {
                r.run(ui::Command::ToggleBookmark);
                if !r.bookmarks.contains(&page) {
                    return Progress::Fail(format!("{page} wasn't bookmarked"));
                }
                r.sync_interface();
                if r.shown.as_ref().and_then(|state| state.bookmarked) != Some(true) {
                    return Progress::Fail("the star doesn't show the bookmark".into());
                }
                self.screenshot("2-starred");
                self.stage = 2;
                self.mark = Instant::now();
                Progress::Wait
            }
            2 if self.after(3) => {
                r.open_new_tab(None);
                self.stage = 3;
                self.mark = Instant::now();
                Progress::Wait
            }
            3 if self.after(3) => {
                let top = r.page_bounds().y;
                let two_rows = (ui::HEIGHT * r.main.scale_factor()).round() as i32;
                if r.compact || top != two_rows {
                    return Progress::Fail(format!(
                        "with two tabs the tab row should show ({two_rows} px), but the page starts at {top} px"
                    ));
                }
                self.screenshot("3-new-tab");
                self.stage = 4;
                self.mark = Instant::now();
                Progress::Wait
            }
            4 if self.after(3) => {
                let url = Self::active_url(r);
                let page_with_tiles = ui::new_tab_url_with(Mode::Everyday, r.bookmarks.items());
                // WebView2 may not report a data: address at all; an empty one is the new tab.
                let on_new_tab = url.is_empty() || ui::is_new_tab(&url);
                let shows = on_new_tab && page_with_tiles.as_str().contains("127.0.0.1");
                if !shows {
                    log::warn!(
                        "bookmark check: the active tab shows {} ({} characters)",
                        url.chars().take(120).collect::<String>(),
                        url.len()
                    );
                }
                let saved = platform::data_dir()
                    .map(|dir| dir.join("bookmarks.json"))
                    .and_then(|path| std::fs::read_to_string(path).ok())
                    .is_some_and(|text| text.contains("127.0.0.1"));
                let new_tab = r.space.tabs.active().map(|tab| tab.id);
                if let Some(id) = new_tab {
                    r.close_tab(id);
                }
                r.run(ui::Command::ToggleBookmark);
                let removed = !r.bookmarks.contains(&page);
                match (shows, saved, removed) {
                    (true, true, true) => {
                        Progress::Pass("saved to disk, shown as a tile, removed again".into())
                    }
                    _ => Progress::Fail(format!(
                        "tile on new tab page: {shows}; saved to disk: {saved}; removed: {removed}"
                    )),
                }
            }
            _ => Progress::Wait,
        }
    }

    fn churn(&mut self, r: &mut Running) -> Progress {
        if self.churn_left > 0 {
            let url = self.url(&format!("/page?n=c{}", self.churn_left));
            r.open_new_tab(Some(url));
            if let Some(id) = r.space.tabs.active().map(|tab| tab.id)
                && !self.churn_left.is_multiple_of(3)
            {
                // Close most at once, some after they've had a moment to load.
                r.close_tab(id);
            }
            self.churn_left -= 1;
            self.mark = Instant::now();
            return Progress::Wait;
        }
        if self.stage == 0 {
            let first = r.space.tabs.iter().next().map(|tab| tab.id);
            Self::close_others(r, first);
            self.stage = 1;
            self.mark = Instant::now();
            return Progress::Wait;
        }
        if !self.after(6) {
            return Progress::Wait;
        }
        let (memory, processes, _) = self.memory();
        self.numbers.memory_after_churn_mib = Self::mib(memory);
        let tabs = r.space.tabs.iter().count();
        let engine_tabs = r.space.system.tabs().len();
        let detail = format!(
            "{tabs} tab left ({engine_tabs} in the engine); {} MiB across {processes} processes, \
             measured {} s after the last close",
            Self::mib(memory),
            self.mark.elapsed().as_secs()
        );
        if tabs != 1 || engine_tabs != 1 {
            return Progress::Fail(format!("tabs left behind: {detail}"));
        }
        if memory.saturating_sub(self.baseline) > 250 * 1024 * 1024 {
            if !self.after(30) {
                return Progress::Wait;
            }
            return Progress::Fail(format!("memory grew: {detail}"));
        }
        Progress::Pass(detail)
    }

    fn popup(&mut self, r: &mut Running) -> Progress {
        let tabs = r.space.tabs.iter().count();
        match self.stage {
            0 => {
                let url = self.url("/popup");
                Self::navigate(r, url.as_str());
                self.stage = 1;
                Progress::Wait
            }
            1 if tabs == 2 => {
                self.stage = 2;
                Progress::Wait
            }
            2 if tabs == 1 && r.space.system.tabs().len() == 1 => {
                Progress::Pass("the pop-up opened as a tab, then closed itself".into())
            }
            _ => Progress::Wait,
        }
    }

    fn download(&mut self, r: &mut Running) -> Progress {
        let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"));
        let Some(home) = home else {
            return Progress::Skip("no home folder to look in".into());
        };
        let file = PathBuf::from(home)
            .join("Downloads")
            .join(format!("oxide-selftest-{}.txt", std::process::id()));
        match self.stage {
            0 => {
                let _ = std::fs::remove_file(&file);
                let url = self.url(&format!("/download?n={}", std::process::id()));
                Self::navigate(r, url.as_str());
                self.stage = 1;
                self.mark = Instant::now();
                Progress::Wait
            }
            1 if file.exists() => {
                self.screenshot("6-download");
                self.numbers.download_ms = self.mark.elapsed().as_millis();
                self.stage = 2;
                self.mark = Instant::now();
                Progress::Wait
            }
            1 if self.after(30) => Progress::Fail(format!("{} never appeared", file.display())),
            2 if self.after(2) => {
                let text = std::fs::read_to_string(&file).unwrap_or_default();
                let _ = std::fs::remove_file(&file);
                let page = Self::active_url(r);
                if !text.contains("self-test") {
                    return Progress::Fail(format!("the file holds {text:?}"));
                }
                Progress::Pass(format!(
                    "saved in {} ms; the tab stayed on {page}",
                    self.numbers.download_ms
                ))
            }
            _ => Progress::Wait,
        }
    }

    fn lookalike(&mut self, r: &mut Running) -> Progress {
        if self.stage == 0 {
            Self::navigate(r, "http://hdfcbnak.com/");
            self.stage = 1;
            self.mark = Instant::now();
            return Progress::Wait;
        }
        let stopped = r
            .notice
            .as_ref()
            .is_some_and(|n| n.action == Some(ui::NoticeAction::OpenAnyway));
        if stopped && self.stage == 1 {
            self.screenshot("4-lookalike-warning");
            self.stage = 2;
            self.mark = Instant::now();
            return Progress::Wait;
        }
        if stopped && self.after(2) {
            let url = Self::active_url(r);
            if url.contains("hdfcbnak") {
                return Progress::Fail(format!("the page loaded anyway: {url}"));
            }
            let text = r
                .notice
                .as_ref()
                .map(|n| n.text.clone())
                .unwrap_or_default();
            return Progress::Pass(format!("stopped: {text}"));
        }
        if self.after(10) {
            return Progress::Fail(format!(
                "not stopped; the tab shows {}",
                Self::active_url(r)
            ));
        }
        Progress::Wait
    }

    fn upgrade(&mut self, r: &mut Running) -> Progress {
        if self.stage == 0 {
            Self::navigate(r, "http://www.kotak.com/");
            self.stage = 1;
            self.mark = Instant::now();
            return Progress::Wait;
        }
        let url = Self::active_url(r);
        if url.starts_with("https://") && url.contains("kotak") {
            return Progress::Pass(format!("loaded {url}"));
        }
        if url.starts_with("http://") && url.contains("kotak") {
            return Progress::Fail(format!("loaded over plain http: {url}"));
        }
        if self.after(30) {
            self.online = false;
            return Progress::Skip(format!(
                "no answer from kotak.com (offline?); the tab shows {url}"
            ));
        }
        Progress::Wait
    }

    fn focus(&mut self, r: &mut Running) -> Progress {
        match self.stage {
            0 => {
                r.switch_mode(Mode::Focus);
                self.stage = 1;
                Progress::Wait
            }
            1 => {
                if r.space.mode != Mode::Focus {
                    return Progress::Fail("Focus didn't open".into());
                }
                Self::navigate(r, "https://www.youtube.com/");
                self.stage = 2;
                self.mark = Instant::now();
                Progress::Wait
            }
            _ => {
                let stopped = r
                    .notice
                    .as_ref()
                    .is_some_and(|n| n.action == Some(ui::NoticeAction::OpenInEveryday));
                if stopped && self.stage == 2 {
                    self.stage = 3;
                    self.mark = Instant::now();
                    return Progress::Wait;
                }
                // Give the page saying why a moment to show before the picture.
                if stopped && self.stage == 3 && self.after(1) {
                    self.screenshot("5-focus-blocked");
                    self.stage = 4;
                    self.mark = Instant::now();
                    return Progress::Wait;
                }
                if stopped && self.stage == 4 && self.after(2) {
                    r.rules.end_focus();
                    let text = r
                        .notice
                        .as_ref()
                        .map(|n| n.text.clone())
                        .unwrap_or_default();
                    return Progress::Pass(format!("stopped: {text}"));
                }
                if self.stage >= 3 {
                    return Progress::Wait;
                }
                if Self::active_url(r).contains("youtube") {
                    return Progress::Fail("youtube.com loaded during a Focus session".into());
                }
                if self.after(10) {
                    return Progress::Fail("youtube.com wasn't stopped".into());
                }
                Progress::Wait
            }
        }
    }

    fn bank(&mut self, r: &mut Running) -> Progress {
        match self.stage {
            0 => {
                r.switch_mode(Mode::Bank);
                self.stage = 1;
                Progress::Wait
            }
            1 => {
                if r.space.mode != Mode::Bank {
                    return Progress::Fail("Bank didn't open".into());
                }
                let Some(folder) = r.space.wipe.as_ref().map(|wipe| wipe.path().to_path_buf())
                else {
                    return Progress::Fail("Bank has no sealed folder".into());
                };
                // On a Mac, Bank's storage lives only in memory, so there's no folder.
                if !cfg!(target_os = "macos") && !folder.exists() {
                    return Progress::Fail(format!("no sealed folder at {}", folder.display()));
                }
                self.sealed_folder = Some(folder);
                let url = self.url("/page?n=bank");
                Self::navigate(r, url.as_str());
                self.stage = 2;
                self.mark = Instant::now();
                Progress::Wait
            }
            2 => {
                let stopped = r.notice.is_some();
                if Self::active_title(r) == "page bank" {
                    return Progress::Fail("Bank opened a site not on its list".into());
                }
                if !stopped {
                    return if self.after(10) {
                        Progress::Fail("a site not on Bank's list wasn't stopped".into())
                    } else {
                        Progress::Wait
                    };
                }
                if !self.online {
                    return Progress::Pass("sealed, and stopped a site not on its list".into());
                }
                Self::navigate(r, "https://www.hdfcbank.com/");
                self.stage = 3;
                self.mark = Instant::now();
                Progress::Wait
            }
            _ => {
                let url = Self::active_url(r);
                if url.contains("hdfcbank") {
                    return Progress::Pass(format!(
                        "sealed, stopped a site not on its list, and opened {url}"
                    ));
                }
                if self.after(30) {
                    return Progress::Skip(format!(
                        "sealed and stopped a site not on its list, but the bank site didn't answer; the tab shows {url}"
                    ));
                }
                Progress::Wait
            }
        }
    }

    fn capture(&mut self, r: &mut Running) -> Progress {
        let hwnd = super::native_handle(&r.main);
        match platform::capture_hidden(hwnd) {
            Some(true) => Progress::Pass("the window is kept out of screenshots".into()),
            Some(false) => Progress::Fail("the window can be captured while Bank shows".into()),
            None => Progress::Skip("only Windows can hide a window from capture".into()),
        }
    }

    fn bank_closed(&mut self, r: &mut Running) -> Progress {
        if self.stage == 0 {
            if r.space.mode != Mode::Bank {
                return Progress::Fail("Bank isn't showing".into());
            }
            Self::close_others(r, None);
            self.stage = 1;
            self.mark = Instant::now();
            return Progress::Wait;
        }
        if r.space.mode != Mode::Everyday {
            return Progress::Fail("closing Bank's last tab didn't go back to Everyday".into());
        }
        let hwnd = super::native_handle(&r.main);
        if platform::capture_hidden(hwnd) == Some(true) {
            return Progress::Fail("Everyday is still hidden from capture".into());
        }
        let gone = self.sealed_folder.as_ref().is_none_or(|f| !f.exists());
        if gone {
            return Progress::Pass(format!(
                "back in Everyday; storage deleted in {:.1} s",
                self.mark.elapsed().as_secs_f64()
            ));
        }
        if self.after(40) {
            return Progress::Fail("Bank's folder was still there after 40 s".into());
        }
        Progress::Wait
    }

    fn private(&mut self, r: &mut Running) -> Progress {
        match self.stage {
            0 => {
                r.switch_mode(Mode::Private);
                if r.space.mode != Mode::Private {
                    return Progress::Fail("Private didn't open".into());
                }
                let url = self.url("/remember");
                Self::navigate(r, url.as_str());
                self.stage = 1;
                Progress::Wait
            }
            1 => {
                if Self::active_title(r) != "remembered" {
                    return Progress::Wait;
                }
                Self::close_others(r, None);
                self.stage = 2;
                Progress::Wait
            }
            2 => {
                if r.space.mode != Mode::Everyday {
                    return Progress::Wait;
                }
                r.switch_mode(Mode::Private);
                let url = self.url("/recall");
                Self::navigate(r, url.as_str());
                self.stage = 3;
                Progress::Wait
            }
            _ => {
                let title = Self::active_title(r);
                if !title.starts_with("recall") {
                    return Progress::Wait;
                }
                Self::close_others(r, None);
                if title == "recall cookie= storage=none" {
                    Progress::Pass("a new Private session had no cookies or storage".into())
                } else {
                    Progress::Fail(format!("the new session still had: {title}"))
                }
            }
        }
    }

    fn switch_storm(&mut self, r: &mut Running) -> Progress {
        if self.stage < 20 {
            let mode = [Mode::Focus, Mode::Everyday, Mode::Private, Mode::Everyday]
                [self.stage as usize % 4];
            r.switch_mode(mode);
            self.stage += 1;
            return Progress::Wait;
        }
        if self.stage == 20 {
            // Close Private and Focus, which the storm left open.
            for mode in [Mode::Private, Mode::Focus] {
                r.switch_mode(mode);
                if r.space.mode == mode {
                    Self::close_others(r, None);
                }
            }
            self.stage = 21;
            self.mark = Instant::now();
            return Progress::Wait;
        }
        if !self.after(3) {
            return Progress::Wait;
        }
        let open: Vec<&str> = std::iter::once(r.space.mode)
            .chain(r.parked.iter().map(|space| space.mode))
            .map(|mode| mode.label())
            .collect();
        if r.space.mode != Mode::Everyday || !r.parked.is_empty() {
            return Progress::Fail(format!("modes left open: {}", open.join(", ")));
        }
        Progress::Pass("20 switches; back to Everyday alone".into())
    }

    fn activity_log(&mut self, _r: &mut Running) -> Progress {
        let (log, key) = crate::activity::default_paths();
        match crate::activity::verify(&log, &key) {
            Ok(lines) if lines >= 5 => {
                Progress::Pass(format!("{lines} signed lines, chain intact"))
            }
            Ok(lines) => Progress::Fail(format!("only {lines} lines")),
            Err(error) => Progress::Fail(format!("{error:#}")),
        }
    }

    fn https_first(&mut self, r: &mut Running) -> Progress {
        if !self.online {
            return Progress::Skip("offline".into());
        }
        if self.stage == 0 {
            Self::navigate(r, "http://example.com/");
            self.stage = 1;
            self.mark = Instant::now();
            return Progress::Wait;
        }
        let url = Self::active_url(r);
        let loaded = Self::active_info(r).is_some_and(|i| i.load == Some(LoadState::Complete));
        if url.starts_with("https://example.com") && loaded {
            return Progress::Pass(format!("loaded {url}"));
        }
        if url.starts_with("http://example.com") && loaded {
            return Progress::Fail(format!("loaded over plain http: {url}"));
        }
        if self.after(30) {
            return Progress::Skip(format!("no answer from example.com; the tab shows {url}"));
        }
        Progress::Wait
    }

    fn privacy(&mut self, r: &mut Running) -> Progress {
        if self.stage == 0 {
            let url = self.url("/privacy?keep=1&utm_source=test&fbclid=abc123&gclid=x");
            Self::navigate(r, url.as_str());
            self.stage = 1;
            return Progress::Wait;
        }
        let title = Self::active_title(r);
        if !title.starts_with("privacy header=") {
            return Progress::Wait;
        }
        let url = Self::active_url(r).replace(&self.base, "");
        let stripped = url.contains("keep=1")
            && !url.contains("utm_")
            && !url.contains("fbclid")
            && !url.contains("gclid");
        // WebKit lets the browser add no header to a page's requests, so on a Mac only
        // the script signal can be checked.
        let signal = if cfg!(target_os = "macos") {
            title.ends_with("script=true")
        } else {
            title == "privacy header=1 script=true"
        };
        if stripped && signal {
            let got = if cfg!(target_os = "macos") {
                "script signal (WebKit can't add the header)"
            } else {
                "header and script signal"
            };
            Progress::Pass(format!(
                "loaded {url}; the site got Global Privacy Control's {got}"
            ))
        } else {
            Progress::Fail(format!("loaded {url}; the page saw \"{title}\""))
        }
    }

    /// Checks visited pages are kept for suggestions, then types in the address bar and
    /// waits for the list to open under it, and to close again.
    fn suggestions(&mut self, r: &mut Running) -> Progress {
        const TYPE: &str = "(() => { const a = document.getElementById('address'); a.focus(); a.value = 'wea'; a.dispatchEvent(new InputEvent('input', { inputType: 'insertText', data: 'a' })); })();";
        match self.stage {
            0 => {
                let host = crate::history::bare(&self.base).to_owned();
                let typed = &host[..4];
                let expected = &host[4..];
                let filled = r.history.completion(typed);
                if filled.as_deref() != Some(expected) {
                    return Progress::Fail(format!(
                        "typing {typed} fills in {filled:?}, not {expected} (pages visited aren't kept?)"
                    ));
                }
                r.focus_address(false);
                r.chrome.run_script(TYPE);
                self.stage = 1;
                self.mark = Instant::now();
                Progress::Wait
            }
            1 => {
                if r.suggest_height > 0 && (r.remote_answers > 0 || self.after(6)) {
                    self.screenshot("7-suggestions");
                    self.stage = 2;
                    self.mark = Instant::now();
                } else if self.after(15) {
                    return Progress::Fail("typing in the address bar opened no list".into());
                }
                Progress::Wait
            }
            2 if self.after(2) => {
                let kinds = &r.suggest_kinds;
                if kinds.last() != Some(&"typed") {
                    return Progress::Fail(format!(
                        "the search for what was typed isn't the last row (rows: {kinds:?})"
                    ));
                }
                if r.remote_answers > 0 && kinds.first() != Some(&"search") {
                    return Progress::Fail(format!(
                        "the engine's likeliest answer isn't the first row (rows: {kinds:?})"
                    ));
                }
                self.stage = 3;
                self.mark = Instant::now();
                self.list_height = r.suggest_height;
                self.text = match r.chrome_shape {
                    Some(shape) => format!(
                        "as a {}x{} px card over the page",
                        shape.card.width, shape.card.height
                    ),
                    None => "as a full-width panel (no card outline)".to_owned(),
                };
                r.chrome
                    .run_script("document.getElementById('address').blur();");
                r.focus_page();
                Progress::Wait
            }
            3 => {
                if r.suggest_height == 0 {
                    let google = if r.remote_answers > 0 {
                        "with the search engine's suggestions"
                    } else {
                        "without the search engine's suggestions (no answer)"
                    };
                    return Progress::Pass(format!(
                        "visited pages fill in; the list opened {} px tall {}, {google}, and closed",
                        self.list_height, self.text
                    ));
                }
                if self.after(5) {
                    return Progress::Fail("the list didn't close".into());
                }
                Progress::Wait
            }
            _ => Progress::Wait,
        }
    }

    /// Picks Focus on the mode switch the way a keyboard does, then reads back from the
    /// interface how its glass moved: frames drawn, the longest gap between them, how far
    /// it stretched, and that its animation loop stopped once it settled.
    fn mode_glass(&mut self, r: &mut Running) -> Progress {
        const PICK: &str = "window.ui.forceMotion(); document.querySelector('#modes button[data-mode=\"MODE\"]').dispatchEvent(new MouseEvent('click', { detail: 0, bubbles: true }));";
        const PROBE: &str = "window.ipc.postMessage(JSON.stringify({ cmd: 'probe', text: JSON.stringify(window.ui.probe()) }));";
        match self.stage {
            0 => {
                r.probe = None;
                r.chrome.run_script(&PICK.replace("MODE", "focus"));
                self.stage = 1;
                self.mark = Instant::now();
                Progress::Wait
            }
            1 if r.space.mode == Mode::Focus && self.after(2) => {
                r.chrome.run_script(PROBE);
                self.stage = 2;
                self.mark = Instant::now();
                Progress::Wait
            }
            1 if self.after(10) => {
                Progress::Fail("picking Focus on the mode switch didn't switch to Focus".into())
            }
            2 => {
                let Some(text) = r.probe.take() else {
                    return if self.after(5) {
                        Progress::Fail("the interface didn't answer the measurement".into())
                    } else {
                        Progress::Wait
                    };
                };
                self.screenshot("8-focus-mode");
                let v: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
                let num = |k: &str| v[k].as_f64().unwrap_or(-1.0);
                let (frames, worst, mean, stretch) =
                    (num("frames"), num("worst"), num("mean"), num("stretch"));
                let rests = v["running"] == false && (num("x") - num("target")).abs() < 0.5;
                let reduced = if v["reduced"] == true {
                    " (reduced motion is on here, so the test turned motion on)"
                } else {
                    ""
                };
                let summary = format!(
                    "{frames} frames, {mean:.1} ms apart on average, longest gap {worst:.0} ms; stretched {:.0}% at speed; loop stopped once still: {rests}{reduced}",
                    stretch * 100.0
                );
                self.text = summary;
                self.stage = 3;
                self.mark = Instant::now();
                r.chrome.run_script(&PICK.replace("MODE", "everyday"));
                if v["mode"] != "focus" || !rests || frames < 5.0 || stretch < 0.01 {
                    self.stage = 4;
                }
                Progress::Wait
            }
            3 | 4 if r.space.mode == Mode::Everyday => {
                let summary = std::mem::take(&mut self.text);
                if self.stage == 4 {
                    Progress::Fail(summary)
                } else {
                    Progress::Pass(summary)
                }
            }
            3 | 4 if self.after(10) => Progress::Fail("couldn't get back to Everyday".into()),
            _ => Progress::Wait,
        }
    }

    /// Opens the Focus timer's menu from the toolbar, picks pomodoro, and checks the menu
    /// showed as a card over the page and the session runs its first 25 minute round.
    fn focus_menu(&mut self, r: &mut Running) -> Progress {
        const OPEN: &str = "document.getElementById('focus-text').click();";
        const POMODORO: &str = "document.querySelector('#menu-card .item.tall').click();";
        match self.stage {
            0 => {
                self.plan = Some(r.rules.focus.plan());
                r.switch_mode(Mode::Focus);
                self.stage = 1;
                self.mark = Instant::now();
                Progress::Wait
            }
            1 if r.space.mode == Mode::Focus && self.after(2) => {
                r.chrome.run_script(OPEN);
                self.stage = 2;
                self.mark = Instant::now();
                Progress::Wait
            }
            1 if self.after(10) => Progress::Fail("Focus didn't open".into()),
            2 if r.chrome_shape.is_some() && self.after(1) => {
                self.screenshot("9-focus-menu");
                let card = r.chrome_shape.map(|shape| shape.card).unwrap_or_default();
                self.text = format!("menu card {}x{} px", card.width, card.height);
                r.chrome.run_script(POMODORO);
                self.stage = 3;
                self.mark = Instant::now();
                Progress::Wait
            }
            2 if self.after(6) => Progress::Fail("the Focus menu didn't open over the page".into()),
            3 if self.after(2) => {
                let round = r.rules.focus.round();
                let left = r.rules.focus_minutes_left();
                let blocking = r.rules.focus.blocking();
                let closed = r.chrome_shape.is_none();
                // Put back the plan the person had and leave Focus as it was found.
                if let Some(plan) = self.plan.take() {
                    r.rules.focus.start_with(plan);
                }
                r.rules.end_focus();
                r.switch_mode(Mode::Everyday);
                let detail = format!(
                    "{}; pomodoro round {round:?}, {left:?} minutes left, blocking: {blocking}, menu closed: {closed}",
                    std::mem::take(&mut self.text)
                );
                if round == Some(1)
                    && left == Some(crate::focus::POMODORO_WORK)
                    && blocking
                    && closed
                {
                    Progress::Pass(detail)
                } else {
                    Progress::Fail(detail)
                }
            }
            _ => Progress::Wait,
        }
    }

    /// Opens YouTube and checks the ad remover runs there: the player's ad data is taken out
    /// of what the page reads, and the ad boxes are hidden.
    fn youtube(&mut self, r: &mut Running) -> Progress {
        const PROBE: &str = r#"document.title = 'oxide-yt parse=' + (JSON.parse('{"adPlacements":[1],"playerAds":[1],"keep":1}').adPlacements === undefined) + ' style=' + !!document.getElementById('oxide-yt-style') + ' player=' + !(window.ytInitialPlayerResponse && window.ytInitialPlayerResponse.adPlacements);"#;
        match self.stage {
            0 => {
                Self::navigate(r, "https://www.youtube.com/watch?v=jNQXAC9IVRw");
                self.stage = 1;
                self.mark = Instant::now();
                Progress::Wait
            }
            1 => {
                let url = Self::active_url(r);
                let loaded =
                    Self::active_info(r).is_some_and(|i| i.load == Some(LoadState::Complete));
                if url.contains("youtube.com") && loaded {
                    if let Some(tab) = r.space.tabs.active() {
                        let tab = tab.engine_tab;
                        if let Err(error) =
                            r.space.system.evaluate_script(tab, PROBE, Box::new(|_| {}))
                        {
                            return Progress::Fail(format!("couldn't check the page: {error}"));
                        }
                    }
                    self.stage = 2;
                    return Progress::Wait;
                }
                if self.after(30) {
                    return Progress::Skip(format!("no answer from YouTube; the tab shows {url}"));
                }
                Progress::Wait
            }
            _ => {
                let title = Self::active_title(r);
                if !title.starts_with("oxide-yt ") {
                    if self.after(45) {
                        return Progress::Fail(format!(
                            "the check didn't run; the page title is \"{title}\""
                        ));
                    }
                    return Progress::Wait;
                }
                if title == "oxide-yt parse=true style=true player=true" {
                    Progress::Pass(format!(
                        "on {}: ad data is taken out and ad boxes are hidden",
                        Self::active_url(r)
                    ))
                } else {
                    Progress::Fail(format!("the page saw \"{title}\""))
                }
            }
        }
    }

    /// Waits for the ad lists (and, on a Mac, WebKit's compiled copy), then has a page load
    /// an ad script and an ordinary picture: the ad must be stopped, the picture not.
    fn ad_requests(&mut self, r: &mut Running) -> Progress {
        const PROBE: &str = r#"(() => {
  const load = (tag, src) => new Promise(done => {
    const el = document.createElement(tag);
    el.onload = () => done('loaded');
    el.onerror = () => done('stopped');
    setTimeout(() => done('slow'), 15000);
    el.src = src;
    document.head.appendChild(el);
  });
  Promise.all([
    load('script', 'https://pagead2.googlesyndication.com/pagead/js/adsbygoogle.js'),
    load('img', 'https://www.google.com/favicon.ico'),
  ]).then(([ad, other]) => { document.title = 'oxide-ads ad=' + ad + ' other=' + other; });
})();"#;
        match self.stage {
            0 => {
                self.mark = Instant::now();
                self.stage = 1;
                Progress::Wait
            }
            1 => {
                if r.filter.borrow().is_ready() && r.space.system.network_blocking_ready() {
                    self.saved.0 = self.mark.elapsed().as_millis() as usize;
                    Self::navigate(r, self.url("/privacy").as_str());
                    self.stage = 2;
                    self.mark = Instant::now();
                    return Progress::Wait;
                }
                if self.after(120) {
                    return Progress::Fail(format!(
                        "after 2 minutes: lists ready {}, network blocking ready {}",
                        r.filter.borrow().is_ready(),
                        r.space.system.network_blocking_ready()
                    ));
                }
                Progress::Wait
            }
            2 => {
                if !Self::active_title(r).starts_with("privacy header=") {
                    if self.after(20) {
                        return Progress::Fail("the test page didn't load".into());
                    }
                    return Progress::Wait;
                }
                if let Some(tab) = r.space.tabs.active() {
                    let tab = tab.engine_tab;
                    if let Err(error) = r.space.system.evaluate_script(tab, PROBE, Box::new(|_| {}))
                    {
                        return Progress::Fail(format!("couldn't check the page: {error}"));
                    }
                }
                self.stage = 3;
                self.mark = Instant::now();
                Progress::Wait
            }
            _ => {
                let title = Self::active_title(r);
                if !title.starts_with("oxide-ads ") {
                    if self.after(25) {
                        return Progress::Fail(format!(
                            "the check didn't finish; the page title is \"{title}\""
                        ));
                    }
                    return Progress::Wait;
                }
                if title == "oxide-ads ad=stopped other=loaded" {
                    Progress::Pass(format!(
                        "an ad script was stopped and a picture loaded; blocking was ready {} ms \
                         into this check",
                        self.saved.0
                    ))
                } else {
                    Progress::Fail(format!("the page saw \"{title}\""))
                }
            }
        }
    }

    /// Ends every Edge browser process the browser started, as a crash would.
    fn engine_restart(&mut self, r: &mut Running) -> Progress {
        if !cfg!(windows) {
            return Progress::Skip("needs Windows".into());
        }
        match self.stage {
            0 => {
                let Ok(snapshot) = platform::snapshot_process_tree() else {
                    return Progress::Fail("couldn't list the browser's processes".into());
                };
                let me = std::process::id();
                let browsers: Vec<u32> = snapshot
                    .processes
                    .iter()
                    .filter(|p| p.parent_pid == me && p.name.to_lowercase().contains("webview"))
                    .map(|p| p.pid)
                    .collect();
                if browsers.is_empty() {
                    return Progress::Fail("found no Edge browser process to stop".into());
                }
                self.saved = (
                    r.engine_restarts,
                    r.interface_loads,
                    r.space.tabs.iter().count(),
                );
                for pid in &browsers {
                    platform::end_process(*pid);
                }
                log::info!("self-test: stopped Edge's browser processes {browsers:?}");
                self.count = browsers.len();
                self.stage = 1;
                self.mark = Instant::now();
                Progress::Wait
            }
            _ => {
                let (restarts, loads, tabs) = self.saved;
                let loaded = Self::active_info(r)
                    .is_some_and(|i| i.load == Some(LoadState::Complete) && i.crashed.is_none());
                if r.engine_restarts > restarts
                    && r.interface_loads > loads
                    && loaded
                    && r.space.tabs.iter().count() >= tabs
                {
                    self.numbers.engine_restart_ms = self.mark.elapsed().as_millis();
                    self.numbers.engine_restarts = r.engine_restarts;
                    return Progress::Pass(format!(
                        "stopped {} Edge processes; the interface and the page were back in \
                         {} ms with all {} tabs",
                        self.count,
                        self.numbers.engine_restart_ms,
                        r.space.tabs.iter().count()
                    ));
                }
                if self.after(45) {
                    return Progress::Fail(format!(
                        "after 45 s: {} restarts, interface loaded {} times (was {loads}), \
                         page loaded: {loaded}, {} tabs (was {tabs})",
                        r.engine_restarts,
                        r.interface_loads,
                        r.space.tabs.iter().count()
                    ));
                }
                Progress::Wait
            }
        }
    }

    // ---- low-memory steps ----

    fn budget(&mut self, r: &mut Running) -> Progress {
        let _ = r;
        let Some(status) = platform::memory_status() else {
            return Progress::Fail("can't read memory".into());
        };
        let Some(cap) = status.cap_bytes else {
            return Progress::Fail("the memory cap isn't in place".into());
        };
        self.numbers.memory_cap_mib = Self::mib(cap);
        if !super::LOW_MEMORY.load(Ordering::Relaxed) {
            return Progress::Fail("the browser didn't switch to its low-memory settings".into());
        }
        let snapshot = platform::snapshot_process_tree().ok();
        let tree = snapshot.as_ref().map_or(0, |s| s.processes.len());
        let capped = status.capped_processes.unwrap_or(0) as usize;
        // A process starting or ending can be counted by one reading and not the other,
        // so give the two counts up to 10 s to agree before calling it a fail.
        if capped < tree && !self.after(10) {
            return Progress::Wait;
        }
        let used = status
            .capped_used_bytes
            .map_or("unknown".to_owned(), |b| format!("{} MiB", Self::mib(b)));
        let detail = format!(
            "cap {} MiB, {used} used; {capped} of the browser's {tree} processes are under it",
            Self::mib(cap)
        );
        if capped < tree {
            let names: Vec<String> = snapshot
                .map(|s| s.processes.into_iter().map(|p| p.name).collect())
                .unwrap_or_default();
            return Progress::Fail(format!(
                "{detail}; the browser's processes: {}",
                names.join(", ")
            ));
        }
        Progress::Pass(detail)
    }

    fn heavy_tabs(&mut self, r: &mut Running) -> Progress {
        self.memory();
        if self.count < HEAVY_TABS {
            // One every half second, as someone opening links quickly would.
            if self.mark.elapsed() >= Duration::from_millis(500) {
                self.count += 1;
                let url = self.url(&format!("/heavy?n={}", self.count));
                r.open_new_tab(Some(url));
                self.mark = Instant::now();
            }
            return Progress::Wait;
        }
        let last = format!("heavy {HEAVY_TABS} ready");
        if Self::active_title(r) != last || !self.after(6) {
            return Progress::Wait;
        }
        let tabs = r.space.tabs.iter().count();
        let asleep = r.space.tabs.iter().filter(|t| t.asleep).count();
        let crashed = r
            .space
            .tabs
            .iter()
            .filter(|t| !t.asleep)
            .filter(|t| {
                r.space
                    .system
                    .tab_info(t.engine_tab)
                    .is_some_and(|i| i.crashed.is_some())
            })
            .count();
        let (memory, processes, _) = self.memory();
        self.numbers.heavy_tabs_opened = HEAVY_TABS;
        self.numbers.memory_peak_mib = Self::mib(self.peak);
        self.numbers.tabs_slept_for_memory = r.tabs_slept_for_memory;
        self.numbers.page_crashes = r.page_crashes;
        self.numbers.engine_restarts = r.engine_restarts;
        self.numbers.peak_pressure_percent = r.peak_pressure;
        let detail = format!(
            "{tabs} tabs, {asleep} asleep ({} put to sleep for memory); peak {} MiB, {}% of \
             the budget at worst; now {} MiB across {processes} processes; {} page crashes, \
             {} engine restarts",
            r.tabs_slept_for_memory,
            Self::mib(self.peak),
            r.peak_pressure,
            Self::mib(memory),
            r.page_crashes,
            r.engine_restarts
        );
        if tabs != HEAVY_TABS + 1 || crashed > 0 {
            return Progress::Fail(format!("{detail}; {crashed} tabs show a crash"));
        }
        Progress::Pass(detail)
    }

    fn all_back(&mut self, r: &mut Running) -> Progress {
        if self.stage == 0 {
            self.ids = r.space.tabs.iter().map(|t| t.id).collect();
            self.stage = 1;
            self.count = 0;
            self.mark = Instant::now();
            self.saved = (0, 0, 0);
            if let Some(&first) = self.ids.first() {
                self.saved.2 = usize::from(r.space.tabs.get(first).is_some_and(|t| t.asleep));
                r.activate(first);
            }
            return Progress::Wait;
        }
        let Some(&id) = self.ids.get(self.count) else {
            let crashes = r.page_crashes;
            let (median, max) = median_max(&self.times);
            self.numbers.low_memory_wake_ms_median = median;
            self.numbers.low_memory_wake_ms_max = max;
            let detail = format!(
                "all {} tabs reopened at their pages; {} of them were asleep and woke in median {median} ms, slowest {max} ms; {crashes} page crashes in all",
                self.ids.len(),
                self.times.len()
            );
            if median > LOW_WAKE_MEDIAN_LIMIT_MS || max > LOW_WAKE_MAX_LIMIT_MS {
                return Progress::Fail(format!(
                    "waking is too slow on 1.5 GB (limits: median {LOW_WAKE_MEDIAN_LIMIT_MS} ms, slowest {LOW_WAKE_MAX_LIMIT_MS} ms). {detail}"
                ));
            }
            return Progress::Pass(detail);
        };
        let info = Self::active_info(r).unwrap_or_default();
        let showing = r
            .space
            .tabs
            .active()
            .is_some_and(|t| t.id == id && !t.asleep);
        let title = info.title.unwrap_or_default();
        let ready = title.ends_with(" ready") || self.count == 0;
        if showing && info.load == Some(LoadState::Complete) && ready {
            if self.saved.2 == 1 {
                self.times.push(self.mark.elapsed().as_millis());
            }
            self.count += 1;
            self.mark = Instant::now();
            if let Some(&next) = self.ids.get(self.count) {
                self.saved.2 = usize::from(r.space.tabs.get(next).is_some_and(|t| t.asleep));
                r.activate(next);
            }
            return Progress::Wait;
        }
        if self.after(20) {
            return Progress::Fail(format!(
                "tab {} of {} didn't come back in 20 s (it shows \"{title}\")",
                self.count + 1,
                self.ids.len()
            ));
        }
        Progress::Wait
    }

    fn hog(&mut self, r: &mut Running) -> Progress {
        match self.stage {
            0 => {
                self.saved = (r.page_crashes, r.engine_restarts, 0);
                let url = self.url("/hog");
                r.open_new_tab(Some(url));
                self.ids = r.space.tabs.active().map(|t| t.id).into_iter().collect();
                self.stage = 1;
                self.mark = Instant::now();
                Progress::Wait
            }
            1 => {
                self.memory();
                let (crashes, restarts, _) = self.saved;
                // The page counts as stopped once its process gave out, whether the
                // browser counted it as a crash, marked the tab crashed or put it to sleep.
                let hog = self
                    .ids
                    .first()
                    .and_then(|&id| r.space.tabs.get(id).copied());
                let hog_stopped = hog.is_none_or(|tab| {
                    tab.asleep
                        || r.space
                            .system
                            .tab_info(tab.engine_tab)
                            .is_none_or(|info| info.crashed.is_some())
                });
                if r.page_crashes > crashes || r.engine_restarts > restarts || hog_stopped {
                    self.text = if r.page_crashes > crashes || r.engine_restarts > restarts {
                        format!(
                            "{} page crashes, {} engine restarts",
                            r.page_crashes - crashes,
                            r.engine_restarts - restarts
                        )
                    } else {
                        "its tab shows the page crashed".to_owned()
                    };
                    // Close the page that eats memory, as the user would.
                    if let Some(&id) = self.ids.first()
                        && r.space.tabs.get(id).is_some()
                    {
                        r.close_tab(id);
                    }
                    self.stage = 2;
                    self.mark = Instant::now();
                    return Progress::Wait;
                }
                if self.after(60) {
                    let title = Self::active_title(r);
                    if let Some(&id) = self.ids.first() {
                        r.close_tab(id);
                    }
                    let pressure = super::memory_pressure().unwrap_or(0);
                    return Progress::Fail(format!(
                        "the page wasn't stopped in 60 s; it shows \"{title}\" with memory \
                         at {pressure}% of the budget"
                    ));
                }
                Progress::Wait
            }
            _ => {
                if !self.after(5) {
                    return Progress::Wait;
                }
                let info = Self::active_info(r).unwrap_or_default();
                let healthy = info.load == Some(LoadState::Complete) && info.crashed.is_none();
                let pressure = super::memory_pressure().unwrap_or(0);
                let detail = format!(
                    "its process gave out ({}); 5 s after closing it memory was {pressure}% of \
                     the budget",
                    self.text
                );
                if healthy {
                    Progress::Pass(detail)
                } else {
                    Progress::Fail(format!("{detail}, and the tab showing isn't loaded"))
                }
            }
        }
    }

    fn finish_low(&mut self, r: &mut Running) -> Progress {
        let (memory, processes, _) = self.memory();
        self.numbers.memory_final_mib = Self::mib(memory);
        self.numbers.processes_final = processes;
        self.numbers.tabs_slept_for_memory = r.tabs_slept_for_memory;
        self.numbers.page_crashes = r.page_crashes;
        self.numbers.engine_restarts = r.engine_restarts;
        self.numbers.peak_pressure_percent = r.peak_pressure;
        let info = Self::active_info(r).unwrap_or_default();
        if info.load != Some(LoadState::Complete) || info.crashed.is_some() {
            return Progress::Wait;
        }
        Progress::Pass(format!(
            "{} tabs open; {} MiB across {processes} processes",
            r.space.tabs.iter().count(),
            Self::mib(memory)
        ))
    }

    fn finish(&mut self, r: &mut Running) -> Progress {
        let (memory, processes, _) = self.memory();
        self.numbers.memory_final_mib = Self::mib(memory);
        self.numbers.processes_final = processes;
        let tabs = r.space.tabs.iter().count();
        if tabs != 1 || r.space.system.tabs().len() != 1 {
            return Progress::Fail(format!("{tabs} tabs at the end"));
        }
        Progress::Pass(format!(
            "{} MiB across {processes} processes; throwaway data in {}",
            Self::mib(memory),
            self.data_dir.display()
        ))
    }
}

/// Starts the test pages' web server on a free port.
fn serve() -> std::io::Result<u16> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    std::thread::Builder::new()
        .name("self-test pages".into())
        .spawn(move || {
            for stream in listener.incoming().flatten() {
                let _ = std::thread::Builder::new().spawn(move || answer(stream));
            }
        })?;
    Ok(port)
}

fn answer(mut stream: TcpStream) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut reader = BufReader::new(match stream.try_clone() {
        Ok(stream) => stream,
        Err(_) => return,
    });
    let mut request = String::new();
    if reader.read_line(&mut request).is_err() {
        return;
    }
    // Read the headers, noting Global Privacy Control's.
    let mut line = String::new();
    let mut gpc = false;
    while reader.read_line(&mut line).is_ok_and(|n| n > 2) {
        let lower = line.to_ascii_lowercase();
        if let Some(value) = lower.strip_prefix("sec-gpc:") {
            gpc = value.trim() == "1";
        }
        line.clear();
    }
    let target = request.split_whitespace().nth(1).unwrap_or("/");
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let n = query.strip_prefix("n=").unwrap_or("");
    let (kind, extra, body) = if path == "/download" {
        // A file the browser should save, not show.
        let name: String = n.chars().filter(char::is_ascii_digit).collect();
        (
            "text/plain",
            format!("Content-Disposition: attachment; filename=\"oxide-selftest-{name}.txt\"\r\n"),
            "downloaded by the Oxide self-test\n".to_owned(),
        )
    } else {
        let n = if path == "/privacy" {
            if gpc { "1" } else { "0" }
        } else {
            n
        };
        ("text/html; charset=utf-8", String::new(), page(path, n))
    };
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\n{extra}Cache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes());
}

fn page(path: &str, n: &str) -> String {
    let n = html_escape(n);
    match path {
        "/page" => format!("<!doctype html><title>page {n}</title><h1>Test page {n}</h1>"),
        // About 30 MB of filled memory and a timer doing a little work ten times a second.
        "/busy" => format!(
            "<!doctype html><title>busy {n}</title><h1>Busy page {n}</h1><script>
window.junk = new Float64Array(4000000);
for (let i = 0; i < junk.length; i += 512) junk[i] = i;
let spin = 0;
setInterval(() => {{ let s = 0; for (let i = 0; i < 200000; i++) s += i % 7; spin = s; }}, 100);
</script>"
        ),
        "/popup" => "<!doctype html><title>popup opener</title><script>
setTimeout(() => window.open('/child', '_blank'), 300);
</script>"
            .to_owned(),
        "/flood" => "<!doctype html><title>flood</title><script>
for (let i = 0; i < 30; i++) window.open('/page?n=flood' + i, '_blank');
</script>"
            .to_owned(),
        "/spin" => "<!doctype html><title>spin</title><script>
setTimeout(() => { for (;;) {} }, 200);
</script>"
            .to_owned(),
        "/child" => "<!doctype html><title>child</title><script>
setTimeout(() => window.close(), 1500);
</script>"
            .to_owned(),
        "/remember" => "<!doctype html><title>remembering</title><script>
document.cookie = 'probe=1; max-age=86400; path=/';
localStorage.setItem('probe', '1');
document.title = 'remembered';
</script>"
            .to_owned(),
        "/recall" => "<!doctype html><title>loading</title><script>
document.title = 'recall cookie=' + document.cookie + ' storage=' + (localStorage.getItem('probe') || 'none');
</script>"
            .to_owned(),
        // `n` is 1 when the request carried Global Privacy Control's header.
        "/privacy" => format!(
            "<!doctype html><title>privacy</title><script>
document.title = 'privacy header={n} script=' + (navigator.globalPrivacyControl === true);
</script>"
        ),
        // About 48 MB of filled memory, like a heavy web app.
        "/heavy" => format!(
            "<!doctype html><title>heavy {n}</title><h1>Heavy page {n}</h1><script>
window.junk = [];
for (let k = 0; k < 6; k++) {{
  const a = new Float64Array(1000000);
  for (let i = 0; i < a.length; i += 512) a[i] = i;
  junk.push(a);
}}
document.title = 'heavy {n} ready';
</script>"
        ),
        // Takes all the memory it can, 8 MB at a time, until its process gives out.
        "/hog" => "<!doctype html><title>hog</title><script>
window.keep = [];
function more() {
  for (let i = 0; i < 8; i++) keep.push(new Array(1000000).fill(0.5));
  document.title = 'hog ' + keep.length * 8 + ' MB';
  setTimeout(more, 0);
}
more();
</script>"
            .to_owned(),
        _ => "<!doctype html><title>not found</title>".to_owned(),
    }
}

fn html_escape(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .collect()
}

/// The report's default place.
pub fn default_report() -> PathBuf {
    Path::new("selftest-report.json").to_path_buf()
}

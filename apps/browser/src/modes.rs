//! The four browsing modes and the rules each runs with.
//!
//! - **Everyday**: the normal browser. Ad and tracker blocking, tab sleep, extensions,
//!   SmartScreen. Shares the interface's WebView2 browser and storage.
//! - **Focus**: Everyday's storage (so sign-ins carry over) with its own tabs, faster tab
//!   sleep, same-site tabs marked together, and distracting sites blocked for a set time.
//! - **Bank**: a sealed WebView2 browser with its own folder, nothing kept on disk, no
//!   extensions, no autofill, only banks and payment sites, the clipboard cleared after a
//!   copy, and the folder deleted when Bank mode closes.
//! - **Private**: a fresh sealed browser each time, nothing kept on disk, deleted on close.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Mutex;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use engine_system::{Profile, Tracking, default_suspend_after};

use crate::activity::{self, ActivityLog};
use crate::policy;
use serde::{Deserialize, Serialize};
use site_guard::{
    BANK_SITES, DISTRACTING_SITES, SiteList, find_lookalike, host_of, is_blank, is_local,
    is_protected, strip_trackers, upgrade_to_https,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Everyday,
    Focus,
    Bank,
    Private,
}

impl Mode {
    pub const ALL: [Mode; 4] = [Mode::Everyday, Mode::Focus, Mode::Bank, Mode::Private];

    pub fn label(self) -> &'static str {
        match self {
            Mode::Everyday => "Everyday",
            Mode::Focus => "Focus",
            Mode::Bank => "Bank",
            Mode::Private => "Private",
        }
    }

    /// Modes with a WebView2 browser and folder of their own, deleted when the mode
    /// closes.
    pub fn sealed(self) -> bool {
        matches!(self, Mode::Bank | Mode::Private)
    }
}

/// A number of minutes: the policy's, else the setting's, else `default`.
fn minutes_setting(policy: Option<f64>, var: &str, default: f64) -> f64 {
    policy
        .or_else(|| {
            std::env::var(var)
                .ok()
                .and_then(|text| text.trim().parse::<f64>().ok())
        })
        .filter(|minutes| minutes.is_finite() && *minutes >= 0.0)
        .unwrap_or(default)
}

/// How long a Focus session blocks distracting sites: `RUST_BROWSER_FOCUS_MINUTES`,
/// 50 by default.
fn focus_length(policy: Option<f64>) -> Duration {
    let minutes = minutes_setting(policy, "RUST_BROWSER_FOCUS_MINUTES", 50.0);
    Duration::from_secs_f64(if minutes > 0.0 { minutes } else { 50.0 } * 60.0)
}

/// How long a background tab stays open unused before its page is closed:
/// `RUST_BROWSER_SLEEP_MINUTES`, 20 by default, 0 for never.
fn sleep_after(policy: Option<f64>) -> Option<Duration> {
    let minutes = minutes_setting(policy, "RUST_BROWSER_SLEEP_MINUTES", 20.0);
    (minutes > 0.0).then(|| Duration::from_secs_f64(minutes * 60.0))
}

/// Why a page was stopped, which decides what the notice offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Block {
    /// Not on Bank mode's list, or blocked during Focus: offer Everyday.
    NotHere,
    /// Looks like a trusted site, or dropped from https to http: offer to open it anyway
    /// (outside Bank mode).
    Risky,
    /// A site asked for over plain http: the browser loads the https address.
    Upgrade,
    /// The address carries click trackers: the browser loads it without them.
    Strip,
}

/// The site lists and the Focus timer, shared by every mode's address check.
pub struct Rules {
    /// Sites Bank mode opens: [`BANK_SITES`] plus `RUST_BROWSER_BANK_SITES`.
    pub bank_sites: SiteList,
    /// Sites a Focus session blocks: [`DISTRACTING_SITES`] plus `RUST_BROWSER_FOCUS_BLOCK`.
    pub distracting: SiteList,
    /// Focus mode's timer: a plain session or pomodoro rounds.
    pub focus: crate::focus::Timer,
    /// Hosts seen over https this run; plain http to them later is a downgrade.
    secure_hosts: RefCell<HashSet<String>>,
    /// Hosts the user chose to open despite a warning.
    allowed: RefCell<HashSet<String>>,
    /// Hosts asked for over http that the browser tried over https instead.
    upgraded: RefCell<HashSet<String>>,
    /// Try plain http addresses over https first.
    pub https_first: bool,
    /// The policy picked the search engine, so Settings can't change it.
    pub search_engine_locked: bool,
    /// Take click trackers out of addresses.
    pub strip_trackers: bool,
    /// Edge's tracker blocking outside Bank mode, and in Bank mode if the policy sets it.
    pub tracking: Tracking,
    tracking_set: bool,
    /// What each stopped address was stopped for, until the browser reads it.
    blocks: RefCell<HashMap<String, Block>>,
    /// Windows Hello before Bank mode.
    pub bank_lock: BankLock,
    /// How long Bank mode stays unlocked while another mode shows.
    pub unlock_away: Duration,
    pub clipboard_lifetime: Duration,
    pub hide_from_capture: Cell<bool>,
    /// Warnings outside Bank mode offer "Open anyway".
    pub open_anyway: bool,
    /// How long an unused background tab keeps its page in Everyday and Private.
    pub sleep_after: Option<Duration>,
    disabled: Vec<Mode>,
    /// Bank mode's signed log, opened when Bank mode first opens.
    activity: RefCell<Option<ActivityLog>>,
    /// Keep the log (and whether opening it has failed).
    activity_on: Cell<bool>,
    /// What the log's first line of each run says about the policy.
    policy_note: Vec<(&'static str, String)>,
    /// The policy file couldn't be read: tell the user.
    pub policy_error: Option<String>,
}

impl Rules {
    pub fn load() -> Rc<Self> {
        Rc::new(Self::from_policy(policy::load()))
    }

    pub fn from_policy(loaded: policy::Loaded) -> Self {
        let policy = &loaded.policy;
        crate::address::set_search_engine(policy.search_engine.unwrap_or_default());
        let bank_sites = if policy.bank.only_these_sites {
            SiteList::new(&policy.bank.sites)
        } else {
            let mut sites = SiteList::with_env(BANK_SITES, "RUST_BROWSER_BANK_SITES");
            sites.extend(&policy.bank.sites);
            sites
        };
        if bank_sites.is_empty() {
            log::warn!("the policy leaves Bank mode no sites; it opens nothing");
        }
        let mut distracting = SiteList::with_env(DISTRACTING_SITES, "RUST_BROWSER_FOCUS_BLOCK");
        distracting.extend(&policy.focus.block_sites);
        let disabled = [
            (Mode::Focus, policy.focus.enabled),
            (Mode::Bank, policy.bank.enabled),
            (Mode::Private, policy.private.enabled),
        ]
        .into_iter()
        .filter(|(_, enabled)| *enabled == Some(false))
        .map(|(mode, _)| mode)
        .collect();
        let mut policy_note = vec![(
            "policy",
            loaded
                .path
                .as_ref()
                .map_or("none".to_owned(), |path| path.display().to_string()),
        )];
        if let Some(digest) = &loaded.digest {
            policy_note.push(("policy_sha256", digest.clone()));
        }
        if loaded.error.is_some() {
            policy_note.push(("policy_ignored", "the file couldn't be read".to_owned()));
        }
        Self {
            bank_sites,
            distracting,
            focus: crate::focus::Timer::load(focus_length(policy.focus.minutes)),
            secure_hosts: RefCell::default(),
            allowed: RefCell::default(),
            upgraded: RefCell::default(),
            https_first: policy.privacy.https_first.unwrap_or(true),
            search_engine_locked: policy.search_engine.is_some(),
            strip_trackers: policy.privacy.strip_link_trackers.unwrap_or(true),
            tracking: policy.privacy.tracking_prevention.unwrap_or_default(),
            tracking_set: policy.privacy.tracking_prevention.is_some(),
            blocks: RefCell::default(),
            bank_lock: policy.bank.windows_hello.unwrap_or_else(BankLock::from_env),
            unlock_away: Duration::from_secs_f64(
                minutes_setting(
                    policy.bank.unlock_minutes,
                    "RUST_BROWSER_BANK_UNLOCK_MINUTES",
                    5.0,
                ) * 60.0,
            ),
            clipboard_lifetime: Duration::from_secs_f64(
                policy
                    .bank
                    .clipboard_seconds
                    .filter(|seconds| seconds.is_finite() && *seconds >= 0.0)
                    .unwrap_or(30.0),
            ),
            hide_from_capture: Cell::new(policy.bank.hide_from_screen_capture.unwrap_or(true)),
            open_anyway: policy.warnings.allow_open_anyway.unwrap_or(true),
            sleep_after: sleep_after(policy.everyday.sleep_minutes),
            disabled,
            activity: RefCell::new(None),
            activity_on: Cell::new(policy.bank.activity_log.unwrap_or(true)),
            policy_note,
            policy_error: loaded.error,
        }
    }

    /// Whether the policy lets this mode open.
    pub fn enabled(&self, mode: Mode) -> bool {
        !self.disabled.contains(&mode)
    }

    /// Records a Bank mode event in the signed activity log.
    pub fn bank_event(&self, event: &str, details: &[(&str, &str)]) {
        if !self.activity_on.get() {
            return;
        }
        let mut activity = self.activity.borrow_mut();
        if activity.is_none() {
            let note: Vec<(&str, &str)> = self
                .policy_note
                .iter()
                .map(|(name, value)| (*name, value.as_str()))
                .collect();
            match ActivityLog::open(&activity::log_dir(), &note) {
                Ok(log) => *activity = Some(log),
                Err(error) => {
                    log::error!("Bank activity log: {error:#}");
                    self.activity_on.set(false);
                    return;
                }
            }
        }
        if let Some(log) = activity.as_mut()
            && let Err(error) = log.record(event, details)
        {
            log::error!("Bank activity log: {error:#}");
        }
    }

    /// What a stopped address was stopped for (once; the record is removed).
    pub fn take_block(&self, url: &str) -> Option<Block> {
        self.blocks.borrow_mut().remove(url)
    }

    /// Lets the user open a site a warning stopped, for the rest of this run.
    pub fn allow(&self, url: &str) {
        if let Some(host) = host_of(url) {
            log::info!("opening {host} despite the warning, as asked");
            self.allowed.borrow_mut().insert(host);
        }
    }

    /// The traffic check every mode runs before a page loads: lookalike sites, https
    /// downgrades, then the mode's own list. Returns why the page is stopped, or `None`.
    pub fn check(&self, mode: Mode, url: &str) -> Option<String> {
        let verdict = self.verdict(mode, url);
        if mode == Mode::Bank
            && let Some(host) = host_of(url)
        {
            match &verdict {
                None => self.bank_event("page_opened", &[("host", &host)]),
                Some((_, reason)) => {
                    self.bank_event("page_stopped", &[("host", &host), ("reason", reason)])
                }
            }
        }
        match &verdict {
            Some((block, reason)) => {
                log::info!("{} mode stopped {url}: {reason}", mode.label());
                self.blocks.borrow_mut().insert(url.to_owned(), *block);
            }
            None => {
                if url.starts_with("https://")
                    && let Some(host) = host_of(url)
                {
                    self.secure_hosts.borrow_mut().insert(host);
                }
            }
        }
        verdict.map(|(_, reason)| reason)
    }

    fn verdict(&self, mode: Mode, url: &str) -> Option<(Block, String)> {
        if is_blank(url) || crate::ui::is_new_tab(url) {
            return None;
        }
        if self.strip_trackers && strip_trackers(url).is_some() {
            return Some((
                Block::Strip,
                "removing link trackers from the address".to_owned(),
            ));
        }
        let Some(host) = host_of(url) else {
            return (mode == Mode::Bank).then(|| {
                (
                    Block::NotHere,
                    "Bank mode only opens bank and payment sites".to_owned(),
                )
            });
        };
        let allowed = mode != Mode::Bank && self.allowed.borrow().contains(&host);
        if url.starts_with("http://") {
            if is_protected(&host) || (mode == Mode::Bank && self.bank_sites.contains(&host)) {
                return Some((
                    Block::Upgrade,
                    format!("{host} asked for without https; loading the secure address"),
                ));
            }
            if mode == Mode::Bank {
                return Some((
                    Block::NotHere,
                    "Bank mode only opens secure (https) pages".to_owned(),
                ));
            }
            if !allowed && !is_local(&host) && self.secure_hosts.borrow().contains(&host) {
                let reason = if self.upgraded.borrow().contains(&host) {
                    format!("{host} doesn't open securely, so what you send it isn't encrypted")
                } else {
                    format!(
                        "{host} switched from a secure connection to an insecure one, which can mean someone is listening in"
                    )
                };
                return Some((Block::Risky, reason));
            }
            if self.https_first && !allowed && !is_local(&host) {
                self.upgraded.borrow_mut().insert(host.clone());
                return Some((
                    Block::Upgrade,
                    format!("{host} asked for without https; trying the secure address first"),
                ));
            }
        }
        if !allowed && let Some(lookalike) = find_lookalike(&host) {
            return Some((Block::Risky, lookalike.describe(&host)));
        }
        match mode {
            Mode::Bank => self.bank_check(url).map(|reason| (Block::NotHere, reason)),
            Mode::Focus => self.focus_check(url).map(|reason| (Block::NotHere, reason)),
            Mode::Everyday | Mode::Private => None,
        }
    }

    /// The address to load in place of one stopped for `block`: the https address, or
    /// the address without its click trackers.
    pub fn instead(block: Block, url: &str) -> Option<String> {
        match block {
            Block::Upgrade => upgrade_to_https(url),
            Block::Strip => strip_trackers(url),
            Block::NotHere | Block::Risky => None,
        }
    }

    /// When an https address the browser tried in place of a plain http one didn't load,
    /// the http address to offer instead (never for banks and the sites the browser
    /// protects, which must be secure).
    pub fn https_fallback(&self, url: &str) -> Option<String> {
        let host = host_of(url)?;
        if !url.starts_with("https://") || is_protected(&host) || self.bank_sites.contains(&host) {
            return None;
        }
        if !self.upgraded.borrow().contains(&host) {
            return None;
        }
        let mut http = url::Url::parse(url).ok()?;
        http.set_scheme("http").ok()?;
        Some(http.to_string())
    }

    /// Edge's tracker blocking for a mode: Bank keeps to balanced unless the policy says
    /// otherwise, so bank and payment pages aren't broken by it.
    pub fn tracking_for(&self, mode: Mode) -> Tracking {
        if mode == Mode::Bank && !self.tracking_set {
            Tracking::Balanced
        } else {
            self.tracking
        }
    }

    /// Starts a Focus session with the saved plan unless one is running.
    pub fn start_focus(&self) {
        self.focus.start();
    }

    pub fn end_focus(&self) {
        self.focus.end();
    }

    /// Time left in the Focus session's current phase, if one is running.
    pub fn focus_left(&self) -> Option<Duration> {
        self.focus.left()
    }

    /// Whole minutes left in the Focus session's current phase, for the toolbar.
    pub fn focus_minutes_left(&self) -> Option<u32> {
        self.focus.minutes_left()
    }

    /// Why Bank mode won't open `url`, or `None` if it may.
    pub fn bank_check(&self, url: &str) -> Option<String> {
        if is_blank(url) || crate::ui::is_new_tab(url) {
            return None;
        }
        match host_of(url) {
            Some(host) if self.bank_sites.contains(&host) => None,
            Some(host) => Some(format!(
                "{host} isn't on Bank mode's list of banks and payment sites"
            )),
            None => Some("Bank mode only opens bank and payment sites".to_owned()),
        }
    }

    /// Why Focus mode won't open `url` right now, or `None` if it may.
    pub fn focus_check(&self, url: &str) -> Option<String> {
        if !self.focus.blocking() {
            return None;
        }
        let minutes = self.focus_minutes_left()?;
        let host = host_of(url)?;
        self.distracting.contains(&host).then(|| {
            let unit = if minutes == 1 { "minute" } else { "minutes" };
            format!("{host} is blocked in Focus for {minutes} more {unit}")
        })
    }
}

/// What a mode's engine and tabs run with.
pub struct Setup {
    pub profile: Profile,
    /// How long an unused background tab keeps its page; `None` never closes it.
    pub sleep_after: Option<Duration>,
    /// The folder to delete when the mode closes.
    pub wipe: Option<Wipe>,
}

/// Where sealed modes keep their WebView2 folders while they're open.
pub fn sealed_root() -> PathBuf {
    platform::data_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("Sealed")
}

thread_local! {
    /// Sealed folders whose browser was started ahead (`warm`), for the mode's next setup.
    static RESERVED: std::cell::RefCell<Vec<(Mode, PathBuf)>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// A new folder each time: the last session's folder may still be being deleted.
fn fresh_sealed_dir(mode: Mode) -> PathBuf {
    static OPENED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = OPENED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    sealed_root().join(format!("{}-{}-{n}", mode.label(), std::process::id()))
}

/// Starts a sealed mode's browser ahead of time, in the folder its next setup will use,
/// so opening the mode doesn't hold the window still. Does nothing for the others, or
/// when that mode already has a browser waiting.
pub fn warm(mode: Mode, rules: &Rc<Rules>, parent: isize) {
    if !mode.sealed()
        || RESERVED.with_borrow(|reserved| reserved.iter().any(|(held, _)| *held == mode))
    {
        return;
    }
    let profile = setup(mode, rules).profile;
    let Some(dir) = profile.data_dir else {
        return;
    };
    log::info!("{} mode's browser starting ahead", mode.label());
    engine_system::prewarm(
        &dir,
        profile.smartscreen,
        profile.quiet_network,
        profile.in_private,
        parent,
    );
    RESERVED.with_borrow_mut(|reserved| reserved.push((mode, dir)));
}

pub fn setup(mode: Mode, rules: &Rc<Rules>) -> Setup {
    let check: engine_api::NavigationCheck = {
        let rules = rules.clone();
        Rc::new(move |url: &str| rules.check(mode, url))
    };
    let sealed_dir = mode.sealed().then(|| {
        RESERVED
            .with_borrow_mut(|reserved| {
                let index = reserved.iter().position(|(held, _)| *held == mode)?;
                Some(reserved.remove(index).1)
            })
            .unwrap_or_else(|| fresh_sealed_dir(mode))
    });
    match mode {
        Mode::Everyday => Setup {
            profile: Profile {
                autofill: true,
                smartscreen: true,
                suspend_after: default_suspend_after(),
                navigation_check: Some(check),
                tracking: Some(rules.tracking_for(mode)),
                ..Profile::default()
            },
            sleep_after: rules.sleep_after,
            wipe: None,
        },
        Mode::Focus => Setup {
            profile: Profile {
                autofill: true,
                smartscreen: true,
                suspend_after: Some(Duration::from_secs(30)),
                navigation_check: Some(check),
                tracking: Some(rules.tracking_for(mode)),
                ..Profile::default()
            },
            sleep_after: Some(Duration::from_secs(10 * 60)),
            wipe: None,
        },
        Mode::Bank => {
            Setup {
                profile: Profile {
                    data_dir: sealed_dir.clone(),
                    in_private: true,
                    autofill: false,
                    // The allowed list already keeps Bank mode on known sites, and this
                    // keeps bank addresses from going to Microsoft for checking.
                    smartscreen: false,
                    quiet_network: true,
                    suspend_after: None,
                    navigation_check: Some(check),
                    tracking: Some(rules.tracking_for(mode)),
                },
                sleep_after: None,
                wipe: sealed_dir.map(Wipe),
            }
        }
        Mode::Private => Setup {
            profile: Profile {
                data_dir: sealed_dir.clone(),
                in_private: true,
                autofill: false,
                smartscreen: true,
                quiet_network: true,
                suspend_after: default_suspend_after(),
                navigation_check: Some(check),
                tracking: Some(rules.tracking_for(mode)),
            },
            sleep_after: rules.sleep_after,
            wipe: sealed_dir.map(Wipe),
        },
    }
}

/// Deletes a sealed mode's folder when dropped. Drop it after the engine: WebView2's
/// processes take a moment to exit and let go of their files, so the delete retries in
/// the background, and [`finish_wipes`] waits for it before the browser quits.
pub struct Wipe(PathBuf);

impl Wipe {
    /// The folder this deletes.
    pub fn path(&self) -> &Path {
        &self.0
    }
}

static WIPES: Mutex<Vec<JoinHandle<()>>> = Mutex::new(Vec::new());

impl Drop for Wipe {
    fn drop(&mut self) {
        let dir = self.0.clone();
        let handle = std::thread::spawn(move || wipe_dir(&dir));
        if let Ok(mut wipes) = WIPES.lock() {
            wipes.retain(|handle| !handle.is_finished());
            wipes.push(handle);
        }
    }
}

fn wipe_dir(dir: &Path) {
    for _ in 0..60 {
        match std::fs::remove_dir_all(dir) {
            Ok(()) => {
                log::info!("deleted {}", dir.display());
                return;
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
            Err(_) => std::thread::sleep(Duration::from_millis(500)),
        }
    }
    log::warn!(
        "couldn't delete {} yet; it goes the next time the browser starts",
        dir.display()
    );
}

/// Waits up to `limit` for sealed folders still being deleted.
pub fn finish_wipes(limit: Duration) {
    let deadline = Instant::now() + limit;
    let handles = WIPES
        .lock()
        .map(|mut wipes| std::mem::take(&mut *wipes))
        .unwrap_or_default();
    for handle in handles {
        while !handle.is_finished() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(100));
        }
        if handle.is_finished() {
            let _ = handle.join();
        }
    }
}

/// Deletes sealed folders a previous run couldn't (a crash, or files still locked when it
/// quit). Folders another running copy of the browser holds stay: Windows won't delete
/// files in use, and the browser tries again next time.
pub fn wipe_leftovers() {
    let Ok(entries) = std::fs::read_dir(sealed_root()) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        // Folders are named <mode>-<pid>-<n>; leave those of a browser still running.
        let owner = name
            .split('-')
            .nth(1)
            .and_then(|pid| pid.parse::<u32>().ok());
        let running = owner.is_some_and(|pid| {
            pid == std::process::id() || platform::process_alive(pid).unwrap_or(false)
        });
        if path.is_dir() && !running {
            let _ = std::fs::remove_dir_all(&path);
        }
    }
}

/// Whether Bank mode asks for Windows Hello before it opens. Set with
/// `RUST_BROWSER_BANK_HELLO`: `ask` (the default on Windows) asks, and opens Bank mode
/// anyway when Windows Hello isn't set up on the PC; `require` keeps Bank mode shut until
/// Windows Hello is set up; `off` never asks. On a Mac the same goes for Touch ID (or the
/// login password); elsewhere the default is `off`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BankLock {
    Ask,
    Require,
    Off,
}

impl BankLock {
    pub fn parse(text: &str) -> Option<BankLock> {
        match text.trim().to_ascii_lowercase().as_str() {
            "ask" | "on" | "yes" => Some(BankLock::Ask),
            "require" | "required" | "always" => Some(BankLock::Require),
            "off" | "no" | "never" => Some(BankLock::Off),
            _ => None,
        }
    }

    pub fn from_env() -> BankLock {
        let default = if cfg!(any(windows, target_os = "macos")) {
            BankLock::Ask
        } else {
            BankLock::Off
        };
        std::env::var("RUST_BROWSER_BANK_HELLO")
            .ok()
            .and_then(|text| BankLock::parse(&text))
            .unwrap_or(default)
    }
}

/// Watches the clipboard while Bank mode is in use and empties it 30 seconds after a
/// copy, when Bank mode closes or is left, and when the browser quits. Only on Windows
/// for now; elsewhere the clipboard can't be watched and this does nothing.
#[derive(Debug, Default)]
pub struct ClipboardGuard {
    /// The clipboard's sequence number when last looked at.
    seen: Option<u32>,
    /// Something was copied while Bank mode was showing; clear it at this time unless
    /// something newer replaces it.
    clear_at: Option<(Instant, u32)>,
    /// How long a copy made in Bank mode stays on the clipboard.
    lifetime: Duration,
    /// How many times it has cleared the clipboard, for the activity log.
    pub cleared: u32,
}

impl ClipboardGuard {
    pub fn new(lifetime: Duration) -> Self {
        Self {
            seen: None,
            clear_at: None,
            lifetime,
            cleared: 0,
        }
    }

    /// Starts watching (on entering Bank mode).
    pub fn watch(&mut self) {
        self.seen = platform::clipboard_sequence();
    }

    /// Looks for a new copy while Bank mode is showing, and clears an old one when due.
    /// Returns when it next needs a look.
    pub fn check(&mut self, bank_showing: bool) -> Option<Instant> {
        let now = Instant::now();
        let sequence = platform::clipboard_sequence();
        if bank_showing && sequence.is_some() && sequence != self.seen {
            self.seen = sequence;
            if let Some(sequence) = sequence {
                self.clear_at = Some((now + self.lifetime, sequence));
            }
        }
        if let Some((at, copied)) = self.clear_at
            && now >= at
        {
            self.clear_at = None;
            // Leave it if something else has been copied since.
            if sequence == Some(copied) && platform::clear_clipboard() {
                log::info!("cleared what was copied in Bank mode");
                self.cleared += 1;
            }
        }
        if bank_showing && sequence.is_some() {
            Some(now + Duration::from_secs(1))
        } else {
            self.clear_at.map(|(at, _)| at)
        }
    }

    /// Clears a copy made in Bank mode right away (leaving or closing Bank, quitting).
    pub fn clear_now(&mut self) {
        let sequence = platform::clipboard_sequence();
        if let Some((_, copied)) = self.clear_at.take()
            && sequence == Some(copied)
            && platform::clear_clipboard()
        {
            log::info!("cleared what was copied in Bank mode");
            self.cleared += 1;
        }
        self.seen = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bank_lock_settings_read() {
        assert_eq!(BankLock::parse("Require"), Some(BankLock::Require));
        assert_eq!(BankLock::parse(" off "), Some(BankLock::Off));
        assert_eq!(BankLock::parse("ask"), Some(BankLock::Ask));
        assert_eq!(BankLock::parse("maybe"), None);
    }

    fn rules_with(change: impl FnOnce(&mut policy::Policy)) -> Rules {
        let mut loaded = policy::Loaded::default();
        loaded.policy.bank.activity_log = Some(false);
        change(&mut loaded.policy);
        Rules::from_policy(loaded)
    }

    #[test]
    fn tracking_prevention_is_strict_but_balanced_in_bank() {
        let rules = rules();
        assert_eq!(rules.tracking_for(Mode::Everyday), Tracking::Strict);
        assert_eq!(rules.tracking_for(Mode::Bank), Tracking::Balanced);
        let set = rules_with(|p| p.privacy.tracking_prevention = Some(Tracking::Basic));
        assert_eq!(set.tracking_for(Mode::Bank), Tracking::Basic);
    }

    fn rules() -> Rules {
        let mut loaded = policy::Loaded::default();
        loaded.policy.bank.activity_log = Some(false);
        let mut rules = Rules::from_policy(loaded);
        rules.bank_sites = SiteList::new(BANK_SITES);
        rules.distracting = SiteList::new(DISTRACTING_SITES);
        rules.focus = crate::focus::Timer::new(Duration::from_secs(60));
        rules
    }

    #[test]
    fn the_policy_sets_bank_and_turns_modes_off() {
        let mut loaded = policy::Loaded {
            policy: policy::parse(include_str!("../../../policy.example.json")).unwrap(),
            ..Default::default()
        };
        loaded.policy.bank.activity_log = Some(false);
        let rules = Rules::from_policy(loaded);
        assert_eq!(rules.bank_lock, BankLock::Require);
        assert!(!rules.enabled(Mode::Private));
        assert!(rules.enabled(Mode::Bank));
        assert!(!rules.open_anyway);
        assert!(rules.bank_check("https://netbanking.kotak.com/").is_none());
        assert!(rules.bank_check("https://www.hdfcbank.com/").is_some());
        assert!(rules.distracting.contains("www.netflix.com"));
    }

    #[test]
    fn the_traffic_check_stops_lookalikes_and_downgrades() {
        let rules = rules();
        let fake = "https://hdfcbnak.com/login";
        assert!(rules.check(Mode::Everyday, fake).is_some());
        assert_eq!(rules.take_block(fake), Some(Block::Risky));
        rules.allow(fake);
        assert_eq!(rules.check(Mode::Everyday, fake), None);
        // Bank mode ignores "open anyway": the list still applies.
        assert!(rules.check(Mode::Bank, fake).is_some());

        assert_eq!(rules.check(Mode::Everyday, "https://example.org/"), None);
        assert!(rules.check(Mode::Everyday, "http://example.org/").is_some());
        assert_eq!(rules.take_block("http://example.org/"), Some(Block::Risky));
        // HTTPS first: plain http is tried over https, local addresses aren't.
        assert!(rules.check(Mode::Everyday, "http://example.net/").is_some());
        assert_eq!(
            rules.take_block("http://example.net/"),
            Some(Block::Upgrade)
        );
        assert_eq!(
            Rules::instead(Block::Upgrade, "http://example.net/a").as_deref(),
            Some("https://example.net/a")
        );
        assert_eq!(
            rules.https_fallback("https://example.net/a").as_deref(),
            Some("http://example.net/a")
        );
        assert_eq!(rules.https_fallback("https://www.kotak.com/"), None);
        assert_eq!(rules.https_fallback("https://example.com/"), None);
        // A site that sends the secure address back to http isn't looped.
        assert_eq!(rules.check(Mode::Everyday, "https://example.net/"), None);
        let reason = rules.check(Mode::Everyday, "http://example.net/").unwrap();
        assert!(reason.contains("doesn't open securely"), "{reason}");
        assert_eq!(rules.check(Mode::Everyday, "http://192.168.1.1/"), None);
        let mut plain = rules_with(|p| p.privacy.https_first = Some(false));
        plain.bank_sites = SiteList::new(BANK_SITES);
        assert_eq!(plain.check(Mode::Everyday, "http://example.net/"), None);

        // Click trackers come out before anything else is checked.
        let tracked = "https://example.com/item?id=3&utm_source=news&fbclid=x";
        assert!(rules.check(Mode::Everyday, tracked).is_some());
        assert_eq!(rules.take_block(tracked), Some(Block::Strip));
        assert_eq!(
            Rules::instead(Block::Strip, tracked).as_deref(),
            Some("https://example.com/item?id=3")
        );
        assert_eq!(
            rules.check(Mode::Everyday, "https://example.com/item?id=3"),
            None
        );

        assert!(
            rules
                .check(Mode::Everyday, "http://www.kotak.com/")
                .is_some()
        );
        assert_eq!(
            rules.take_block("http://www.kotak.com/"),
            Some(Block::Upgrade)
        );
        assert!(rules.check(Mode::Bank, "http://example.net/").is_some());
        assert_eq!(
            rules.take_block("http://example.net/"),
            Some(Block::NotHere)
        );
        assert_eq!(rules.check(Mode::Bank, "https://www.kotak.com/"), None);
    }

    #[test]
    fn bank_mode_opens_banks_and_its_own_pages_only() {
        let rules = rules();
        assert_eq!(rules.bank_check("https://netbanking.kotak.com/"), None);
        assert_eq!(rules.bank_check("about:blank"), None);
        assert_eq!(
            rules.bank_check(crate::ui::new_tab_url_for(Mode::Bank).as_str()),
            None
        );
        let reason = rules.bank_check("https://www.youtube.com/").unwrap();
        assert!(reason.contains("www.youtube.com"));
        assert!(rules.bank_check("data:text/html,hi").is_some());
    }

    #[test]
    fn focus_blocks_distracting_sites_only_during_a_session() {
        let rules = rules();
        assert_eq!(rules.focus_check("https://www.youtube.com/"), None);
        rules.start_focus();
        assert!(rules.focus_minutes_left().is_some());
        let reason = rules.focus_check("https://m.youtube.com/watch").unwrap();
        assert!(reason.contains("1 more minute"));
        assert_eq!(rules.focus_check("https://docs.rs/"), None);
        rules.end_focus();
        assert_eq!(rules.focus_check("https://www.youtube.com/"), None);
    }

    #[test]
    fn only_sealed_modes_get_their_own_folder() {
        let rules = Rc::new(rules());
        for mode in Mode::ALL {
            let setup = setup(mode, &rules);
            assert_eq!(setup.profile.data_dir.is_some(), mode.sealed());
            assert_eq!(setup.profile.in_private, mode.sealed());
            if let Some(wipe) = &setup.wipe {
                // Don't let the test's drop delete anything real.
                let name = wipe
                    .path()
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned();
                assert!(name.starts_with(&format!("{}-{}-", mode.label(), std::process::id())));
            }
            std::mem::forget(setup.wipe);
        }
    }
}

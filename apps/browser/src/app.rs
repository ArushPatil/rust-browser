//! The window, the interface, the engines and the event loop.
//!
//! Layout: the interface webview (tab strip and toolbar) across the top; below it, the page
//! area, where each tab is a system webview child view. Only the active tab's view is
//! visible. A page in full screen gets the whole window and the interface hides.
//!
//! Each open mode (Everyday, Focus, Bank, Private) is a [`Space`]: an engine and its own
//! tabs. One space shows at a time; the others are parked, hidden, until picked again.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow};
use engine_api::{Bounds, Engine, EngineEvent, LoadState, Shortcut, Url};
use engine_system::{ChromeView, SystemEngine, Waker};
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{ElementState, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoopProxy};
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::raw_window_handle::HasWindowHandle;
use winit::window::{Fullscreen, ResizeDirection, Window, WindowId, WindowLevel};

use crate::modes::{self, BankLock, Block, ClipboardGuard, Mode, Rules};
use crate::tabs::{Tabs, zoom_step};
use crate::{address, ui};

#[path = "selftest.rs"]
pub mod selftest;

const APP_NAME: &str = "Oxide";

#[derive(Debug, Clone, Copy)]
pub enum UserEvent {
    /// The engine or the interface has work for the UI thread.
    Wake,
}

/// Where keyboard focus should go after a command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Focus {
    Page,
    /// The address bar, emptied first (a new tab).
    EmptyAddress,
}

/// What the browser keeps of a tab it closed to save memory.
#[derive(Debug, Clone)]
struct Asleep {
    url: Url,
    title: String,
    favicon: Option<String>,
}

/// How often the browser looks after background tabs.
const TIDY_EVERY: Duration = Duration::from_secs(30);
/// The longest the old mode stays up waiting for the new mode's page to draw.
const HANDOFF_WAIT: Duration = Duration::from_millis(800);
/// The longest the page waits for the interface to redraw in one row before moving up.
const COMPACT_WAIT: Duration = Duration::from_millis(150);
/// How often the log gets a line with the browser's total memory.
const MEMORY_LOG_EVERY: Duration = Duration::from_secs(300);
/// When memory is this full (percent), idle tabs sleep after `PRESSURE_IDLE` instead.
const PRESSURE_LOAD: u32 = 85;
const PRESSURE_IDLE: Duration = Duration::from_secs(120);
/// When memory is this full (percent), background tabs sleep at once, least recently
/// used first, a third at a time.
const CRITICAL_LOAD: u32 = 90;
/// When memory is this full (percent), every background tab that can sleep sleeps.
const EMERGENCY_LOAD: u32 = 96;
/// How long to wait after putting tabs to sleep for memory before doing it again, so
/// the memory they held has time to be given back.
const RELIEF_GAP: Duration = Duration::from_secs(3);
/// The longest a picked tab waits for memory being freed before it wakes anyway.
const ROOM_WAIT: Duration = Duration::from_millis(1500);
/// A page whose process stopped reloads by itself once in this long; after that it waits
/// for the user, so a page that keeps crashing doesn't loop.
const AUTO_RELOAD_GAP: Duration = Duration::from_secs(60);
/// The shared engine may be restarted this many times in `RESTART_WINDOW` before the
/// browser gives up and closes with an error.
const RESTARTS_ALLOWED: usize = 3;
const RESTART_WINDOW: Duration = Duration::from_secs(60);

/// A PC with less memory than this (after any cap) counts as low on memory: tabs suspend
/// and sleep sooner, and memory is watched every second.
pub const LOW_MEMORY_BYTES: u64 = 6656 * 1024 * 1024;
/// Set at startup on a PC low on memory.
pub static LOW_MEMORY: AtomicBool = AtomicBool::new(false);

/// How often the browser checks whether memory is nearly full.
fn pressure_every() -> Duration {
    if LOW_MEMORY.load(Ordering::Relaxed) {
        Duration::from_secs(1)
    } else {
        Duration::from_secs(5)
    }
}

/// How close the browser is to running out of memory, in percent: the PC's memory load,
/// or how much of the browser's cap it uses, whichever is higher.
fn memory_pressure() -> Option<u32> {
    let status = platform::memory_status()?;
    let mut pressure = status.pressure_percent();
    // A cap Windows doesn't report usage for: measure the browser's processes instead.
    if let (Some(cap), None) = (status.cap_bytes, status.capped_used_bytes)
        && cap > 0
        && let Ok(snapshot) = platform::snapshot_process_tree()
    {
        let used = (snapshot.total_private_bytes.saturating_mul(100) / cap).min(100) as u32;
        pressure = pressure.max(used);
    }
    Some(pressure)
}

/// What one open page holds on average, in percent of the memory the browser may use
/// (its cap, or the PC's memory): the browser's memory over the pages in it. At least 1.
fn page_cost_percent(open_pages: u64) -> Option<u32> {
    let status = platform::memory_status()?;
    let limit = status
        .cap_bytes
        .filter(|&cap| cap > 0)
        .unwrap_or(status.total_bytes);
    if limit == 0 {
        return None;
    }
    let used = platform::snapshot_process_tree().ok()?.total_private_bytes;
    let per_page = used / open_pages.max(1);
    Some(((per_page.saturating_mul(100)).div_ceil(limit)).clamp(1, 25) as u32)
}

/// What the browser's window thread did last, for reports of a freeze.
pub(crate) static PLACE: std::sync::Mutex<&'static str> = std::sync::Mutex::new("starting");

/// Notes what the window thread is doing now.
fn here(place: &'static str) {
    if let Ok(mut current) = PLACE.try_lock() {
        *current = place;
    }
}

/// One open mode: its engine and its tabs.
struct Space {
    mode: Mode,
    // Field order matters: the engine (and its WebView2 processes) goes before its folder
    // is deleted.
    system: SystemEngine,
    /// Held only to be dropped: deletes the mode's folder after the engine has gone.
    wipe: Option<modes::Wipe>,
    tabs: Tabs,
    /// Tabs closed to save memory, by browser tab id.
    asleep: HashMap<u64, Asleep>,
    sleep_after: Option<Duration>,
    /// When each tab was last reloaded by itself after its page's process stopped.
    reloaded: HashMap<u64, Instant>,
    /// Downloads finished in this mode's engine, for the browser to take.
    finished: Vec<(String, Option<std::path::PathBuf>, bool)>,
    /// Tabs closed in this mode, newest last, to reopen with Ctrl+Shift+T. Gone when
    /// the mode closes.
    closed: Vec<Asleep>,
}

/// The most closed tabs a mode remembers.
const CLOSED_KEPT: usize = 25;
/// How often Everyday's open tabs are written down, if they changed.
const SESSION_EVERY: Duration = Duration::from_secs(15);

/// Starts a mode's engine.
fn new_space(
    mode: Mode,
    rules: &Rc<Rules>,
    main: &Window,
    page: Bounds,
    waker: Waker,
    chrome: &ChromeView,
    filter: &Rc<RefCell<content_filter::Filter>>,
) -> Result<Space> {
    let setup = modes::setup(mode, rules);
    let parent = main.window_handle()?.as_raw();
    // SAFETY: the main window outlives every space: `Running` drops its spaces first.
    let mut system = unsafe { SystemEngine::new(parent, page, waker, chrome, setup.profile) }
        .map_err(|e| anyhow!("starting {} mode: {e}", mode.label()))?;
    system.set_filter_hooks(filter_hooks(filter));
    log::info!("{} mode opened", mode.label());
    Ok(Space {
        mode,
        system,
        wipe: setup.wipe,
        tabs: Tabs::default(),
        asleep: HashMap::new(),
        sleep_after: setup.sleep_after,
        reloaded: HashMap::new(),
        finished: Vec::new(),
        closed: Vec::new(),
    })
}

/// Starts a space's engine again after it stopped, keeping its tabs: each comes back
/// asleep at the address it had, and reopens when picked.
fn revive(
    space: &mut Space,
    rules: &Rc<Rules>,
    main: &Window,
    page: Bounds,
    waker: Waker,
    chrome: &ChromeView,
    filter: &Rc<RefCell<content_filter::Filter>>,
) -> Result<()> {
    let fresh = new_space(space.mode, rules, main, page, waker, chrome, filter)?;
    let mut dead = std::mem::replace(space, fresh);
    for tab in dead.tabs.iter().copied().collect::<Vec<_>>() {
        if tab.asleep {
            continue;
        }
        let info = dead.system.tab_info(tab.engine_tab).unwrap_or_default();
        match info.url.as_deref().and_then(|url| Url::parse(url).ok()) {
            Some(url) => {
                dead.asleep.insert(
                    tab.id,
                    Asleep {
                        url,
                        title: info.title.unwrap_or_default(),
                        favicon: info.favicon,
                    },
                );
                if let Some(tab) = dead.tabs.get_mut(tab.id) {
                    tab.asleep = true;
                }
            }
            None => {
                // Keep the tab rather than lose it: it reopens as a new tab page.
                log::warn!(
                    "tab {} had no address when its engine stopped ({:?}); it reopens as a new tab",
                    tab.id,
                    info.load
                );
                dead.asleep.insert(
                    tab.id,
                    Asleep {
                        url: ui::new_tab_url_with(space.mode, &[]),
                        title: "New tab".to_owned(),
                        favicon: None,
                    },
                );
                if let Some(tab) = dead.tabs.get_mut(tab.id) {
                    tab.asleep = true;
                }
            }
        }
    }
    space.tabs = std::mem::take(&mut dead.tabs);
    space.asleep = std::mem::take(&mut dead.asleep);
    log::info!(
        "{} mode's engine started again with {} tabs",
        space.mode.label(),
        space.tabs.iter().count()
    );
    // The dead engine's views close, then its folder (if sealed) is deleted.
    drop(dead);
    Ok(())
}

/// Makes the interface view: the tab strip and toolbar. Its messages become commands.
fn make_chrome(
    main: &Window,
    bounds: Bounds,
    queue: Rc<RefCell<VecDeque<ui::Command>>>,
    wake: Waker,
) -> Result<ChromeView> {
    let parent = main.window_handle()?.as_raw();
    // SAFETY: `parent` is the main window, which `Running` drops after the view.
    unsafe {
        ChromeView::new(
            parent,
            bounds,
            ui::HTML,
            Box::new(move |message| {
                if let Some(command) = ui::Command::parse(&message) {
                    queue.borrow_mut().push_back(command);
                    wake();
                }
            }),
        )
    }
    .map_err(|e| anyhow!("starting the interface: {e}"))
}

impl Space {
    /// Sends a tab's zoom to the engine, if it isn't 100%.
    fn apply_zoom(&mut self, id: u64) {
        let Some(tab) = self.tabs.get(id).copied() else {
            return;
        };
        if tab.asleep || tab.zoom == 100 {
            return;
        }
        if let Err(error) = self
            .system
            .set_zoom(tab.engine_tab, f64::from(tab.zoom) / 100.0)
        {
            log::warn!("zooming tab {id}: {error}");
        }
    }

    /// Closes a background tab's page to free its memory, keeping what's needed to reopen
    /// it. Returns false if the tab can't sleep now. The active tab sleeps only when
    /// `hidden` says the whole mode is hidden.
    fn put_to_sleep(&mut self, id: u64, hidden: bool) -> bool {
        let Some(tab) = self.tabs.get(id).copied() else {
            return false;
        };
        let active = self.tabs.active().map(|t| t.id) == Some(id);
        if (active && !hidden) || tab.asleep || !self.system.can_sleep(tab.engine_tab) {
            return false;
        }
        let Some(info) = self.system.tab_info(tab.engine_tab) else {
            return false;
        };
        // Pages still loading, or with no address yet, stay open.
        if is_loading(info.load) {
            return false;
        }
        self.retire(id, info)
    }

    /// Closes a hidden tab whose page's process stopped, so it opens afresh when picked.
    fn sleep_crashed(&mut self, id: u64) -> bool {
        let Some(tab) = self.tabs.get(id).copied() else {
            return false;
        };
        match self.system.tab_info(tab.engine_tab) {
            Some(info) if !tab.asleep => self.retire(id, info),
            _ => false,
        }
    }

    /// The address, title and icon of a tab, awake or asleep.
    fn page_of(&self, id: u64) -> Option<Asleep> {
        let tab = self.tabs.get(id)?;
        if tab.asleep {
            return self.asleep.get(&id).cloned();
        }
        let info = self.system.tab_info(tab.engine_tab)?;
        let url = Url::parse(info.url.as_deref()?).ok()?;
        Some(Asleep {
            url,
            title: info.title.unwrap_or_default(),
            favicon: info.favicon,
        })
    }

    /// Everyday's tabs as they would come back after a restart.
    fn session(&self) -> crate::session::Session {
        let active = self.tabs.active().map(|tab| tab.id);
        let mut session = crate::session::Session::default();
        for tab in self.tabs.iter() {
            let Some(page) = self.page_of(tab.id) else {
                continue;
            };
            if Some(tab.id) == active {
                session.active = session.tabs.len();
            }
            session.tabs.push(crate::session::SavedTab {
                url: page.url.to_string(),
                title: page.title,
            });
        }
        session.tidied()
    }

    /// Closes a tab's page, keeping its address, title and icon to reopen it.
    fn retire(&mut self, id: u64, info: engine_api::TabInfo) -> bool {
        let Some(tab) = self.tabs.get(id).copied() else {
            return false;
        };
        let Some(url) = info.url.as_deref().and_then(|url| Url::parse(url).ok()) else {
            return false;
        };
        if let Err(error) = self.system.close_tab(tab.engine_tab) {
            log::warn!("putting tab {id} to sleep: {error}");
            return false;
        }
        log::info!(
            "tab {id} ({}) closed to save memory",
            url.host_str().unwrap_or("")
        );
        self.asleep.insert(
            id,
            Asleep {
                url,
                title: info.title.unwrap_or_default(),
                favicon: info.favicon,
            },
        );
        if let Some(tab) = self.tabs.get_mut(id) {
            tab.asleep = true;
        }
        true
    }

    /// Reopens a sleeping tab at the address it had.
    fn wake(&mut self, id: u64) {
        let Some(asleep) = self.asleep.remove(&id) else {
            return;
        };
        match self.system.open_tab(&asleep.url) {
            Ok(engine_tab) => {
                if let Some(tab) = self.tabs.get_mut(id) {
                    tab.engine_tab = engine_tab;
                    tab.asleep = false;
                }
                self.apply_zoom(id);
            }
            Err(error) => {
                log::error!("waking tab {id} at {}: {error}", asleep.url);
                self.asleep.insert(id, asleep);
            }
        }
    }

    /// Looks after background tabs: suspends the ones hidden a while, and closes the ones
    /// unused for long (sooner, least recently used first, when memory is short).
    fn tidy(&mut self) {
        self.system.tidy();
        let Some(after) = self.sleep_after else {
            return;
        };
        let pressure = memory_pressure().is_some_and(|load| load >= PRESSURE_LOAD);
        let idle_for = if pressure {
            after.min(PRESSURE_IDLE)
        } else {
            after
        };
        let now = Instant::now();
        let active = self.tabs.active().map(|tab| tab.id);
        let mut idle: Vec<(Instant, u64)> = self
            .tabs
            .iter()
            .filter(|tab| Some(tab.id) != active && !tab.asleep)
            .filter(|tab| now.duration_since(tab.last_active) >= idle_for)
            .map(|tab| (tab.last_active, tab.id))
            .collect();
        idle.sort();
        let mut slept = false;
        for (_, id) in idle {
            slept |= self.put_to_sleep(id, false);
        }
        if slept {
            self.keep_active_shown();
        }
    }

    /// Keeps the engine showing the tab the browser shows, after other tabs closed.
    fn keep_active_shown(&mut self) {
        if let Some(tab) = self.tabs.active().copied()
            && !tab.asleep
        {
            let _ = self.system.activate(tab.engine_tab);
        }
    }

    /// Loads a safer or cleaner address in place of one the traffic check stopped: the
    /// https address for plain http, or the address without its click trackers.
    fn load_instead(&mut self, tab: engine_api::TabId, url: &str, block: Block) {
        let Some(better) = Rules::instead(block, url).and_then(|url| Url::parse(&url).ok()) else {
            return;
        };
        let what = match block {
            Block::Strip => "without its trackers",
            _ => "over https",
        };
        log::info!("loading {} {what}", better.host_str().unwrap_or_default());
        if let Err(error) = self.system.navigate(tab, &better) {
            log::warn!("loading {better}: {error}");
        }
    }

    /// Whether this mode's engine stopped (its browser process ended).
    fn engine_lost(&self) -> bool {
        self.tabs.iter().any(|tab| {
            !tab.asleep
                && self
                    .system
                    .tab_info(tab.engine_tab)
                    .and_then(|info| info.crashed)
                    .is_some_and(|why| why == engine_api::BROWSER_PROCESS_STOPPED)
        })
    }

    /// Tabs whose page's process stopped.
    fn crashed_pages(&self) -> Vec<u64> {
        self.tabs
            .iter()
            .filter(|tab| !tab.asleep)
            .filter(|tab| {
                self.system
                    .tab_info(tab.engine_tab)
                    .and_then(|info| info.crashed)
                    .is_some_and(|why| why == engine_api::PAGE_PROCESS_STOPPED)
            })
            .map(|tab| tab.id)
            .collect()
    }

    /// Lets a hidden space's engine work, and keeps its tab list in step with tabs its
    /// pages opened or closed meanwhile.
    fn pump_parked(&mut self, rules: &Rules) {
        self.system.pump();
        for event in self.system.take_events() {
            match event {
                EngineEvent::TabOpenedByPage(engine_tab) => {
                    self.tabs.add(engine_tab, true);
                }
                EngineEvent::TabClosedByPage(engine_tab) => {
                    if let Some(id) = self.tabs.find(engine_tab) {
                        self.tabs.remove(id);
                    }
                }
                EngineEvent::NavigationBlocked { tab, url, .. } => {
                    if let Some(block @ (Block::Upgrade | Block::Strip)) = rules.take_block(&url) {
                        self.load_instead(tab, &url, block);
                    }
                }
                EngineEvent::DownloadFinished { url, path, ok } => {
                    self.finished.push((url, path, ok));
                }
                _ => {}
            }
        }
    }
}

/// What confirms it's the user before Bank mode opens, by name.
#[cfg(target_os = "macos")]
macro_rules! unlock {
    () => {
        "Touch ID"
    };
}
#[cfg(not(target_os = "macos"))]
macro_rules! unlock {
    () => {
        "Windows Hello"
    };
}

/// Windows Hello (Touch ID on a Mac) in front of Bank mode.
struct BankGate {
    lock: BankLock,
    /// An answer from Windows Hello, put here by its callback on another thread.
    answer: Arc<Mutex<Option<platform::Verification>>>,
    /// Windows Hello is asking now.
    asking: bool,
    /// When Bank mode was last left for another mode, while it stays open.
    left_at: Option<Instant>,
}

impl BankGate {
    fn new(lock: BankLock) -> BankGate {
        BankGate {
            lock,
            answer: Arc::default(),
            asking: false,
            left_at: None,
        }
    }
}

/// The window's native handle (an `HWND` on Windows, the window's `NSView` on macOS), or 0.
fn native_handle(window: &Window) -> isize {
    match window.window_handle().map(|handle| handle.as_raw()) {
        #[cfg(windows)]
        Ok(winit::raw_window_handle::RawWindowHandle::Win32(handle)) => handle.hwnd.get(),
        #[cfg(target_os = "macos")]
        Ok(winit::raw_window_handle::RawWindowHandle::AppKit(handle)) => {
            handle.ns_view.as_ptr() as isize
        }
        _ => 0,
    }
}

struct Running {
    /// The ad blocker.
    filter: Rc<RefCell<content_filter::Filter>>,
    rules: Rc<Rules>,
    clipboard: ClipboardGuard,
    bank_gate: BankGate,
    bookmarks: crate::bookmarks::Bookmarks,
    history: crate::history::History,
    /// The search engine's suggestions, started the first time someone types.
    remote: Option<crate::suggest::Remote>,
    /// What the address bar held when suggestions were last asked for.
    suggest_query: String,
    /// Height of the suggestion list in logical pixels, 0 when closed.
    suggest_height: u32,
    /// The suggestion list's card in the interface, `[x, y, width, height]` logical.
    suggest_card: Option<[u32; 4]>,
    /// The outline last given to the interface view (`None`: its whole rectangle).
    chrome_shape: Option<engine_system::Shape>,
    /// How many times the search engine sent suggestions (for the self-test).
    remote_answers: usize,
    /// The kinds of the rows last sent to the interface, in order (for the self-test).
    pub(crate) suggest_kinds: Vec<&'static str>,
    /// Focus lockdown, while it runs.
    pub(crate) lockdown: Option<crate::lockdown::Lockdown>,
    /// The password prompt's answer for leaving lockdown, put here from another thread.
    lock_answer: Arc<Mutex<Option<platform::Verification>>>,
    /// Where the system has no password prompt: when lockdown lets go anyway.
    pub(crate) lock_release: Option<Instant>,
    /// How long that wait is (shorter in the self-test).
    pub(crate) lock_wait: Duration,
    /// Key presses the self-test makes up, read as if the system saw them.
    pub(crate) lock_test_keys: Vec<crate::lockdown::Press>,
    /// The self-test's stand-in for the password prompt, which would wait for a person.
    pub(crate) lock_fake_answer: Option<platform::Verification>,
    /// A sheet covers the whole window, so the interface view does too.
    pub(crate) overlay: bool,
    /// Where Everyday's open tabs are written down; `None` keeps nothing (self-tests).
    pub(crate) session_path: Option<std::path::PathBuf>,
    pub(crate) settings: crate::settings::Settings,
    pub(crate) downloads: crate::downloads::Downloads,
    /// The page over the browser showing (History, Settings...), and its search.
    pub(crate) panel: Option<(ui::Panel, String)>,
    /// Rows last sent to that page, for the self-test.
    pub(crate) panel_rows: usize,
    /// What was last written there, and when it was last looked at.
    session_written: String,
    session_saved: Option<Instant>,
    /// The interface's last answer to a self-test measurement.
    probe: Option<String>,
    /// Windows' title bar is gone and the tab strip draws the window buttons.
    frameless: bool,
    /// The window has keyboard focus.
    window_active: bool,
    // Field order matters: tabs share the interface's browser process, and both drop
    // before the window they draw into.
    /// The mode showing.
    space: Space,
    /// Other open modes, hidden.
    parked: Vec<Space>,
    chrome: ChromeView,
    main: Rc<Window>,
    waker: Waker,
    commands: Rc<RefCell<VecDeque<ui::Command>>>,
    /// The last state sent to the interface, to send only changes.
    shown: Option<ui::State>,
    shown_title: String,
    modifiers: ModifiersState,
    notice: Option<ui::Notice>,
    next_tidy: Instant,
    next_memory_log: Instant,
    /// The window is minimized or fully covered, so nothing needs drawing.
    occluded: bool,
    /// A page is full screen: it fills the window and the interface is hidden.
    fullscreen: bool,
    /// One tab open, so the interface is the one-bar [`ui::COMPACT_HEIGHT`].
    compact: bool,
    /// The bar is going down to one row and waits for the interface to redraw first,
    /// so the page never moves up under a toolbar still drawn two rows tall: since when.
    compacting: Option<Instant>,
    /// A mode just left that stays on screen until the new mode's page has drawn, so
    /// the switch never shows an empty window: which mode, and since when.
    handoff: Option<(Mode, Instant)>,
    next_pressure: Instant,
    /// A tab picked while asleep that waits for memory the browser just freed to be
    /// handed back: (tab id, the memory level to wait for, when to wake it anyway,
    /// where focus goes). A new tab asked for then waits the same way, asleep.
    pending_wake: Option<(u64, u32, Instant, Focus)>,
    /// When background tabs were last put to sleep because memory was nearly full.
    last_relief: Option<Instant>,
    /// Memory is nearly full now (so it's logged once each time).
    under_pressure: bool,
    /// When the shared engine was restarted in the last minute.
    restarts: Vec<Instant>,
    /// Something the browser can't recover from; the browser closes with it.
    fatal: Option<anyhow::Error>,
    /// Counts, for the log and the self-test.
    engine_restarts: usize,
    interface_loads: usize,
    page_crashes: usize,
    tabs_slept_for_memory: usize,
    peak_pressure: u32,
}

impl Running {
    fn chrome_height(&self) -> u32 {
        if self.fullscreen {
            return 0;
        }
        let height = if self.compact {
            ui::COMPACT_HEIGHT
        } else {
            ui::HEIGHT
        };
        (height * self.main.scale_factor()).round() as u32
    }

    fn page_bounds(&self) -> Bounds {
        self.page_bounds_for(self.compact)
    }

    /// Where the page goes with the one-row bar (`compact`) or the two-row one.
    fn page_bounds_for(&self, compact: bool) -> Bounds {
        let size = self.main.inner_size();
        let top = if self.fullscreen {
            0
        } else {
            let height = if compact {
                ui::COMPACT_HEIGHT
            } else {
                ui::HEIGHT
            };
            (height * self.main.scale_factor()).round() as u32
        }
        .min(size.height);
        Bounds {
            x: 0,
            y: top as i32,
            width: size.width,
            height: size.height - top,
        }
    }

    fn relayout(&mut self) {
        let size = self.main.inner_size();
        let list = if self.fullscreen {
            0
        } else if self.overlay {
            size.height
        } else {
            (f64::from(self.suggest_height) * self.main.scale_factor()).round() as u32
        };
        self.chrome.set_bounds(Bounds {
            x: 0,
            y: 0,
            width: size.width,
            height: (self.chrome_height() + list).min(size.height),
        });
        // While the list shows, only the toolbar and the list's card cover the page.
        let scale = self.main.scale_factor();
        let px = |v: u32| (f64::from(v) * scale).round() as u32;
        let shape = self
            .suggest_card
            .filter(|_| list > 0 && !self.overlay)
            .map(|[x, y, w, h]| engine_system::Shape {
                width: size.width,
                bar: self.chrome_height(),
                card: Bounds {
                    x: px(x) as i32,
                    y: px(y) as i32,
                    width: px(w),
                    height: px(h),
                },
                radius: px(14),
            });
        if shape != self.chrome_shape {
            self.chrome_shape = shape;
            self.chrome.set_shape(shape);
        }
        if list > 0 {
            self.chrome.raise();
        }
        let page = self.page_bounds();
        self.space.system.set_bounds(page);
        for space in &mut self.parked {
            space.system.set_bounds(page);
        }
    }

    /// Gives the whole window to the page (a video in full screen), or puts the interface
    /// back.
    fn set_fullscreen(&mut self, on: bool) {
        if on == self.fullscreen {
            return;
        }
        self.fullscreen = on;
        // Lockdown already fills the screen, and must stay that way.
        if self.lockdown.is_none() {
            self.main
                .set_fullscreen(on.then_some(Fullscreen::Borderless(None)));
        }
        self.chrome.set_visible(!on);
        self.relayout();
        if !on {
            // The interface was hidden; it may have missed changes.
            self.shown = None;
        }
    }

    /// Shows a download in its folder (`reveal`) or opens it, if the file is still there.
    fn open_download(&mut self, index: usize, reveal: bool) {
        let Some(path) = self
            .downloads
            .items()
            .get(index)
            .filter(|item| item.exists())
            .and_then(|item| item.path.clone())
        else {
            self.send_panel();
            return;
        };
        let started = if reveal {
            platform::reveal_file(&path)
        } else {
            platform::open_file(&path)
        };
        if !started {
            log::warn!("couldn't hand a download to the system");
        }
    }

    /// Puts the settings to work: the search engine (unless the policy picked one) and ad
    /// blocking.
    pub(crate) fn apply_settings(&self) {
        if !self.rules.search_engine_locked {
            crate::address::set_search_engine(self.settings.search_engine.unwrap_or_default());
        }
        content_filter::set_paused(!self.settings.block_ads);
        engine_system::set_ads_blocked(self.settings.block_ads);
    }

    /// Sends the page over the browser (History, Settings...) what it shows.
    pub(crate) fn send_panel(&mut self) {
        let Some((panel, query)) = self.panel.clone() else {
            return;
        };
        let site = |url: &str| {
            crate::history::bare(url)
                .split(['/', '?', '#'])
                .next()
                .unwrap_or_default()
                .to_owned()
        };
        let keeps = keeps_bookmarks(self.space.mode);
        let history = if keeps && panel == ui::Panel::History {
            self.history
                .recent(&query, 300)
                .into_iter()
                .map(|entry| ui::PanelRow {
                    url: entry.url.clone(),
                    title: entry.title.clone(),
                    site: site(&entry.url),
                    when: entry.last,
                })
                .collect()
        } else {
            Vec::new()
        };
        let bookmarks = if keeps && panel == ui::Panel::Bookmarks {
            self.bookmarks
                .items()
                .iter()
                .map(|item| ui::PanelRow {
                    url: item.url.clone(),
                    title: item.title.clone(),
                    site: site(&item.url),
                    when: 0,
                })
                .collect()
        } else {
            Vec::new()
        };
        let downloads = if keeps && panel == ui::Panel::Downloads {
            self.downloads
                .items()
                .iter()
                .map(|item| ui::DownloadRow {
                    name: item.name(),
                    site: site(&item.url),
                    when: item.when,
                    ok: item.ok,
                    exists: item.exists(),
                })
                .collect()
        } else {
            Vec::new()
        };
        let view = ui::PanelView {
            panel,
            query,
            keeps_nothing: !keeps,
            history,
            bookmarks,
            downloads,
            settings: ui::SettingsView {
                search_engine: crate::address::search_engine(),
                search_engine_locked: self.rules.search_engine_locked,
                suggestions: self.settings.suggestions,
                restore_tabs: self.settings.restore_tabs,
                block_ads: self.settings.block_ads,
                focus_lockdown: self.settings.focus_lockdown,
                version: env!("CARGO_PKG_VERSION"),
                data_folder: platform::data_dir()
                    .map(|dir| dir.display().to_string())
                    .unwrap_or_default(),
            },
        };
        self.panel_rows = view.history.len() + view.bookmarks.len() + view.downloads.len();
        match serde_json::to_string(&view) {
            Ok(json) => self.chrome.run_script(&format!(
                "window.ui && window.ui.panel && window.ui.panel({json});"
            )),
            Err(error) => log::warn!("the page's data: {error}"),
        }
    }

    /// Puts downloads that finished in Everyday or Focus on the Downloads page; Bank and
    /// Private keep no list.
    fn record_downloads(&mut self) {
        let mut changed = false;
        for space in std::iter::once(&mut self.space).chain(self.parked.iter_mut()) {
            for (url, path, ok) in space.finished.drain(..) {
                log::info!("download finished (saved: {ok})");
                if keeps_bookmarks(space.mode) {
                    self.downloads.record(url, path, ok);
                    changed = true;
                }
            }
        }
        if changed && self.panel.is_some() {
            self.send_panel();
        }
    }

    fn pump(&mut self) {
        here("Running::pump");
        self.record_downloads();
        for space in &mut self.parked {
            space.pump_parked(&self.rules);
        }
        self.space.system.pump();
        self.finish_handoff(false);
        for event in self.space.system.take_events() {
            match event {
                EngineEvent::TabOpenedByPage(engine_tab) => {
                    self.set_fullscreen(false);
                    self.space.tabs.add(engine_tab, true);
                    self.show_active(Focus::Page);
                }
                EngineEvent::TabClosedByPage(engine_tab) => {
                    if let Some(id) = self.space.tabs.find(engine_tab) {
                        self.space.tabs.remove(id);
                        if self.space.tabs.is_empty() {
                            if !self.close_space() {
                                self.open_new_tab(None);
                            }
                        } else {
                            self.show_active(Focus::Page);
                        }
                    }
                }
                EngineEvent::Shortcut(shortcut) => self
                    .commands
                    .borrow_mut()
                    .push_back(ui::Command::for_shortcut(shortcut)),
                EngineEvent::Fullscreen(on) => self.set_fullscreen(on),
                EngineEvent::LoadFailed { tab, url } => self.secure_version_failed(tab, &url),
                EngineEvent::DownloadFinished { url, path, ok } => {
                    self.space.finished.push((url, path, ok));
                }
                EngineEvent::NavigationBlocked { tab, url, reason } => {
                    let action = match self.rules.take_block(&url) {
                        Some(block @ (Block::Upgrade | Block::Strip)) => {
                            self.space.load_instead(tab, &url, block);
                            continue;
                        }
                        Some(Block::Risky)
                            if self.space.mode != Mode::Bank && self.rules.open_anyway =>
                        {
                            Some(ui::NoticeAction::OpenAnyway)
                        }
                        Some(Block::NotHere) if self.space.mode != Mode::Everyday => {
                            Some(ui::NoticeAction::OpenInEveryday)
                        }
                        _ => None,
                    };
                    let web = url.starts_with("https://") || url.starts_with("http://");
                    // A tab with nothing on it yet would sit blank: show why instead.
                    let current = self
                        .space
                        .system
                        .tab_info(tab)
                        .and_then(|info| info.url)
                        .unwrap_or_default();
                    if current.is_empty() || current == "about:blank" || ui::is_new_tab(&current) {
                        let page = ui::stopped_page_url(&reason, action.is_some() && web);
                        if let Err(error) = self.space.system.navigate(tab, &page) {
                            log::warn!("showing why a page was stopped: {error}");
                        }
                    }
                    self.notice = Some(ui::Notice {
                        text: reason,
                        url: web.then_some(url),
                        action: action.filter(|_| web),
                    });
                }
            }
        }
        self.recover();
    }

    /// A site the browser tried over https first (it was asked for over plain http)
    /// didn't load that way: say so, and offer the plain http address.
    fn secure_version_failed(&mut self, tab: engine_api::TabId, url: &str) {
        if self.space.mode == Mode::Bank {
            return;
        }
        let Some(http) = self.rules.https_fallback(url) else {
            return;
        };
        let host = Url::parse(url)
            .ok()
            .and_then(|url| url.host_str().map(str::to_owned))
            .unwrap_or_default();
        let reason = format!(
            "{host} has no working secure (https) version. Its plain http version can be \
             read or changed by others on the network."
        );
        let action = self
            .rules
            .open_anyway
            .then_some(ui::NoticeAction::OpenAnyway);
        let page = ui::stopped_page_url(&reason, action.is_some());
        if let Err(error) = self.space.system.navigate(tab, &page) {
            log::warn!("showing why a page didn't load: {error}");
        }
        self.notice = Some(ui::Notice {
            text: reason,
            url: Some(http),
            action,
        });
    }

    /// Deals with pages whose process stopped, and with engines that stopped.
    fn recover(&mut self) {
        here("recover");
        let shared_lost = (!self.space.mode.sealed() && self.space.engine_lost())
            || self
                .parked
                .iter()
                .any(|space| !space.mode.sealed() && space.engine_lost());
        if shared_lost {
            self.restart_shared();
            return;
        }
        if self.space.mode.sealed() && self.space.engine_lost() {
            self.restart_sealed(None);
        }
        let lost: Vec<usize> = (0..self.parked.len())
            .filter(|&i| self.parked[i].mode.sealed() && self.parked[i].engine_lost())
            .collect();
        for index in lost.into_iter().rev() {
            self.restart_sealed(Some(index));
        }

        // Pages whose own process stopped: the tab showing reloads (once a minute at
        // most); hidden tabs close, and open afresh when picked.
        let active = self.space.tabs.active().map(|tab| tab.id);
        for id in self.space.crashed_pages() {
            if Some(id) == active && !self.occluded {
                let now = Instant::now();
                let recent = self
                    .space
                    .reloaded
                    .get(&id)
                    .is_some_and(|at| now.duration_since(*at) < AUTO_RELOAD_GAP);
                if recent {
                    continue;
                }
                self.space.reloaded.insert(id, now);
                self.page_crashes += 1;
                // A page that ran out of memory would only run out again.
                if memory_pressure().is_some_and(|load| load >= PRESSURE_LOAD) {
                    log::warn!("tab {id}'s page process stopped with memory nearly full");
                    self.relieve_memory();
                    continue;
                }
                log::warn!("tab {id}'s page process stopped; reloading it");
                if let Some(tab) = self.space.tabs.get(id).copied() {
                    let _ = self.space.system.reload(tab.engine_tab);
                }
            } else if self.space.sleep_crashed(id) {
                self.page_crashes += 1;
                self.space.keep_active_shown();
            }
        }
        for space in &mut self.parked {
            for id in space.crashed_pages() {
                if space.sleep_crashed(id) {
                    self.page_crashes += 1;
                }
            }
        }
    }

    /// Starts Edge's shared browser process (the interface, Everyday and Focus) again
    /// after it stopped, keeping every tab.
    fn restart_shared(&mut self) {
        let now = Instant::now();
        self.restarts
            .retain(|at| now.duration_since(*at) < RESTART_WINDOW);
        if self.restarts.len() >= RESTARTS_ALLOWED {
            self.fatal = Some(anyhow!(
                "Edge's browser process (WebView2) stopped {} times in a minute",
                self.restarts.len() + 1
            ));
            return;
        }
        self.restarts.push(now);
        log::error!("Edge's browser process stopped; starting it again");
        self.set_fullscreen(false);
        let size = self.main.inner_size();
        let bounds = Bounds {
            x: 0,
            y: 0,
            width: size.width,
            height: self.chrome_height().min(size.height),
        };
        let chrome = match make_chrome(
            &self.main,
            bounds,
            self.commands.clone(),
            self.waker.clone(),
        ) {
            Ok(chrome) => chrome,
            Err(error) => {
                self.fatal = Some(error.context("restarting Edge's browser process"));
                return;
            }
        };
        let page = self.page_bounds();
        // The mode showing first (index 0), then the parked ones.
        for index in 0..=self.parked.len() {
            let space = match index {
                0 => &mut self.space,
                i => &mut self.parked[i - 1],
            };
            if space.mode.sealed() {
                continue;
            }
            if let Err(error) = revive(
                space,
                &self.rules,
                &self.main,
                page,
                self.waker.clone(),
                &chrome,
                &self.filter,
            ) {
                self.fatal = Some(error.context("restarting Edge's browser process"));
                return;
            }
            if index > 0 {
                space.system.set_visible(false);
            }
        }
        // The old interface goes after the tabs that shared its browser process.
        self.chrome = chrome;
        self.chrome_shape = None;
        self.suggest_height = 0;
        self.suggest_card = None;
        self.engine_restarts += 1;
        self.after_restart("Edge's engine stopped, so the browser started it again.");
    }

    /// Starts a sealed mode's engine (Bank or Private) again after it stopped: the
    /// showing one (`None`) or a parked one. Its tabs come back; its sign-ins don't.
    fn restart_sealed(&mut self, parked: Option<usize>) {
        let page = self.page_bounds();
        let space = match parked {
            Some(index) => &mut self.parked[index],
            None => &mut self.space,
        };
        let mode = space.mode;
        log::error!("{} mode's engine stopped; starting it again", mode.label());
        let result = revive(
            space,
            &self.rules,
            &self.main,
            page,
            self.waker.clone(),
            &self.chrome,
            &self.filter,
        );
        if mode == Mode::Bank {
            self.rules.bank_event("engine_restarted", &[]);
        }
        match (result, parked) {
            (Ok(()), Some(index)) => self.parked[index].system.set_visible(false),
            (Ok(()), None) => {
                self.engine_restarts += 1;
                self.after_restart(&format!(
                    "{} mode's engine stopped, so the browser started it again. You'll \
                     need to sign in again there.",
                    mode.label()
                ));
            }
            (Err(error), Some(index)) => {
                log::error!("{error:#}");
                drop(self.parked.remove(index));
            }
            (Err(error), None) => {
                log::error!("{error:#}");
                if !self.close_space() {
                    self.fatal = Some(error);
                }
            }
        }
    }

    /// Shows the mode showing again after its engine restarted. After a second restart in
    /// a minute, the page that was showing stays closed (it may be what keeps stopping
    /// the engine) and a new tab shows instead.
    fn after_restart(&mut self, text: &str) {
        self.relayout();
        let page = self.page_bounds();
        self.space.system.set_bounds(page);
        self.space.system.set_visible(!self.occluded);
        self.shown = None;
        let again = self.restarts.len() >= 2;
        if self.space.tabs.is_empty() || again {
            self.open_new_tab(None);
        } else {
            self.show_active(Focus::Page);
        }
        let more = if again {
            " The page you were on stays closed until you pick its tab."
        } else {
            " Your tabs are back; anything you were typing may need typing again."
        };
        self.notice = Some(ui::Notice {
            text: format!("{text}{more}"),
            url: None,
            action: None,
        });
    }

    /// When memory is nearly full, puts background tabs to sleep in every open mode,
    /// least recently used first, before Windows or the browser's cap runs out.
    fn relieve_memory(&mut self) {
        self.relieve(CRITICAL_LOAD);
    }

    /// Before a tab opens or wakes: makes room first, so the page has memory to load into.
    ///
    /// Memory figures lag behind what pages do, so this doesn't wait to see memory fill:
    /// it reckons what one more page costs (what an open page holds on average) and, if
    /// that would take memory past `PRESSURE_LOAD`, puts enough of the least used
    /// background tabs to sleep first. The user picked the tab, so no gap applies.
    ///
    /// Returns the memory level to wait for when tabs were put to sleep: their memory is
    /// handed back a moment later, and a page that loads before then may not get it.
    fn make_room(&mut self) -> Option<u32> {
        here("make_room");
        let pressure = memory_pressure()?;
        self.peak_pressure = self.peak_pressure.max(pressure);
        let candidates = self.sleep_candidates();
        // Pages in memory now: the background ones that could sleep, plus the one showing.
        let open = candidates.len() as u64 + 1;
        let cost = page_cost_percent(open).unwrap_or(5);
        let target = PRESSURE_LOAD.saturating_sub(cost);
        if pressure <= target {
            return None;
        }
        let need = pressure - target;
        let take = need.div_ceil(cost.max(1)) as usize;
        let slept = self.sleep_these(candidates.into_iter().take(take));
        if slept > 0 {
            self.last_relief = Some(Instant::now());
            log::info!(
                "{slept} tabs put to sleep at {pressure}% memory to make room for a page (about {cost}% each)"
            );
            // Wait until about half of what those tabs held is back: enough to show
            // Windows has started handing it over, without waiting on every last page.
            let freed = (slept as u32).saturating_mul(cost) / 2;
            return Some(pressure.saturating_sub(freed.max(1)).max(target));
        }
        None
    }

    /// Wakes the tab that waits for memory once that memory is back, or after
    /// `ROOM_WAIT` at the most. Forgets it if another tab was picked meanwhile.
    fn finish_pending_wake(&mut self) {
        here("finish_pending_wake");
        let Some((id, target, deadline, focus)) = self.pending_wake else {
            return;
        };
        let still_wanted = self
            .space
            .tabs
            .active()
            .is_some_and(|tab| tab.id == id && tab.asleep);
        if !still_wanted {
            self.pending_wake = None;
            return;
        }
        let ready = memory_pressure().is_none_or(|pressure| pressure <= target);
        if ready || Instant::now() >= deadline {
            self.pending_wake = None;
            self.wake_active(focus);
            self.sync_interface();
        }
    }

    /// Wakes the active tab and shows it.
    fn wake_active(&mut self, focus: Focus) {
        let Some(tab) = self.space.tabs.active().copied() else {
            return;
        };
        if tab.asleep {
            self.space.wake(tab.id);
        }
        let Some(tab) = self.space.tabs.get(tab.id).copied().filter(|t| !t.asleep) else {
            return;
        };
        if let Err(error) = self.space.system.activate(tab.engine_tab) {
            log::warn!("activating tab {}: {error}", tab.id);
        }
        match focus {
            Focus::EmptyAddress => self.focus_address(true),
            Focus::Page => self.focus_page(),
        }
    }

    /// Background tabs that may be put to sleep for memory, least recently used first:
    /// (last used, which space: 0 the one showing, then parked ones, tab id). Bank's tabs
    /// never sleep, and neither does the tab showing.
    fn sleep_candidates(&self) -> Vec<(Instant, usize, u64)> {
        let active = self.space.tabs.active().map(|tab| tab.id);
        let mut candidates: Vec<(Instant, usize, u64)> = Vec::new();
        let spaces = std::iter::once(&self.space).chain(self.parked.iter());
        for (index, space) in spaces.enumerate() {
            if space.sleep_after.is_none() {
                continue;
            }
            for tab in space.tabs.iter() {
                if tab.asleep || (index == 0 && Some(tab.id) == active) {
                    continue;
                }
                candidates.push((tab.last_active, index, tab.id));
            }
        }
        candidates.sort();
        candidates
    }

    /// Puts these tabs to sleep and hands their memory back. Returns how many slept.
    fn sleep_these(&mut self, tabs: impl Iterator<Item = (Instant, usize, u64)>) -> usize {
        let mut slept = 0;
        for (_, index, id) in tabs {
            let done = match index {
                0 => self.space.put_to_sleep(id, false),
                i => self.parked[i - 1].put_to_sleep(id, true),
            };
            if done {
                slept += 1;
            }
        }
        if slept > 0 {
            self.tabs_slept_for_memory += slept;
            self.space.keep_active_shown();
            platform::release_free_memory();
        }
        slept
    }

    fn relieve(&mut self, threshold: u32) {
        here("relieve");
        let Some(pressure) = memory_pressure() else {
            return;
        };
        self.peak_pressure = self.peak_pressure.max(pressure);
        if pressure < threshold {
            if pressure < CRITICAL_LOAD && std::mem::take(&mut self.under_pressure) {
                log::info!("memory is {pressure}% full again");
            }
            return;
        }
        let emergency = pressure >= EMERGENCY_LOAD;
        if !emergency && self.last_relief.is_some_and(|at| at.elapsed() < RELIEF_GAP) {
            return;
        }
        if !self.under_pressure {
            self.under_pressure = true;
            log::warn!("memory is {pressure}% full; putting background tabs to sleep");
        }
        let candidates = self.sleep_candidates();
        let take = if emergency {
            candidates.len()
        } else {
            candidates.len().div_ceil(3)
        };
        let slept = self.sleep_these(candidates.into_iter().take(take));
        self.last_relief = Some(Instant::now());
        if slept > 0 {
            log::info!("{slept} tabs put to sleep at {pressure}% memory");
        }
    }

    /// Shows the active tab, waking it first if it was asleep, then puts keyboard focus
    /// where `focus` says.
    fn show_active(&mut self, focus: Focus) {
        here("show_active");
        let Some(mut tab) = self.space.tabs.active().copied() else {
            return;
        };
        if tab.asleep {
            if let Some(target) = self.make_room() {
                // Wake it once the memory just freed is handed back (well under a
                // second), so its page has room to load into.
                self.pending_wake = Some((tab.id, target, Instant::now() + ROOM_WAIT, focus));
                return;
            }
            self.pending_wake = None;
            self.space.wake(tab.id);
            match self.space.tabs.get(tab.id).copied() {
                Some(woken) if !woken.asleep => tab = woken,
                _ => return,
            }
        }
        if let Err(error) = self.space.system.activate(tab.engine_tab) {
            log::warn!("activating tab {}: {error}", tab.id);
        }
        match focus {
            Focus::EmptyAddress => self.focus_address(true),
            Focus::Page => self.focus_page(),
        }
    }

    fn focus_address(&mut self, empty: bool) {
        self.chrome.focus();
        self.chrome
            .run_script(&format!("window.ui && window.ui.focusAddress({empty});"));
    }

    fn focus_page(&mut self) {
        self.space.system.focus();
    }

    /// Zooms the active tab in, out (`Some(true)`, `Some(false)`) or back to 100% (`None`).
    fn zoom(&mut self, direction: Option<bool>) {
        let Some(tab) = self.space.tabs.active().copied() else {
            return;
        };
        let zoom = direction.map_or(100, |zoom_in| zoom_step(tab.zoom, zoom_in));
        match self
            .space
            .system
            .set_zoom(tab.engine_tab, f64::from(zoom) / 100.0)
        {
            Ok(()) => {
                if let Some(tab) = self.space.tabs.get_mut(tab.id) {
                    tab.zoom = zoom;
                }
            }
            Err(error) => log::warn!("zooming tab {}: {error}", tab.id),
        }
    }

    /// Writes the browser's total memory (this process and its WebView2 processes) to
    /// the log, so a long session can be checked afterwards.
    fn log_memory(&self) {
        match platform::snapshot_process_tree() {
            Ok(snapshot) => log::info!(
                "Memory: {} private, {} working set, {} processes, {} tabs ({} asleep); \
                 {} slept for memory, {} page crashes, {} engine restarts",
                platform::mib(snapshot.total_private_bytes),
                platform::mib(snapshot.total_working_set_bytes),
                snapshot.processes.len(),
                self.space.tabs.iter().count(),
                self.space.asleep.len(),
                self.tabs_slept_for_memory,
                self.page_crashes,
                self.engine_restarts,
            ),
            Err(error) => log::debug!("measuring memory: {error}"),
        }
    }

    fn open_new_tab(&mut self, url: Option<Url>) {
        let (url, focus) = match url {
            Some(url) => (url, Focus::Page),
            None => {
                let marks = if keeps_bookmarks(self.space.mode) {
                    self.bookmarks.items()
                } else {
                    &[]
                };
                (
                    ui::new_tab_url_with(self.space.mode, marks),
                    Focus::EmptyAddress,
                )
            }
        };
        self.set_fullscreen(false);
        // When memory is short, the tab is added at once but asleep, and its page loads
        // once the memory just freed for it is back.
        if let Some(target) = self.make_room() {
            let title = if focus == Focus::EmptyAddress {
                "New tab".to_owned()
            } else {
                url.host_str().unwrap_or("").to_owned()
            };
            let id = self.space.tabs.add(engine_api::TabId(0), false);
            if let Some(tab) = self.space.tabs.get_mut(id) {
                tab.asleep = true;
            }
            self.space.asleep.insert(
                id,
                Asleep {
                    url,
                    title,
                    favicon: None,
                },
            );
            self.pending_wake = Some((id, target, Instant::now() + ROOM_WAIT, focus));
            return;
        }
        self.open_now(&url, focus);
    }

    fn open_now(&mut self, url: &Url, focus: Focus) {
        here("open_now");
        match self.space.system.open_tab(url) {
            Ok(engine_tab) => {
                self.space.tabs.add(engine_tab, false);
                self.show_active(focus);
            }
            Err(error) => log::error!("opening {url}: {error}"),
        }
    }

    /// Closes a tab. Returns false when it was the last one, so the window should close.
    fn close_tab(&mut self, id: u64) -> bool {
        here("close_tab");
        if let Some(page) = self.space.page_of(id)
            && !ui::is_new_tab(page.url.as_str())
            && page.url.scheme() != "data"
        {
            let closed = &mut self.space.closed;
            closed.retain(|old| old.url != page.url);
            closed.push(page);
            if closed.len() > CLOSED_KEPT {
                closed.remove(0);
            }
        }
        let Some(tab) = self.space.tabs.remove(id) else {
            return true;
        };
        if tab.asleep {
            self.space.asleep.remove(&id);
        } else if let Err(error) = self.space.system.close_tab(tab.engine_tab) {
            log::warn!("closing tab {id}: {error}");
        }
        if self.space.tabs.is_empty() {
            // The last tab of a mode other than Everyday closes the mode; the last
            // Everyday tab closes the window.
            return self.close_space();
        }
        self.set_fullscreen(false);
        self.show_active(Focus::Page);
        true
    }

    /// Gets the space showing ready to give way to another. It stays on screen until
    /// the next one's page has drawn (see [`Self::finish_handoff`]).
    fn leave_space(&mut self) {
        self.set_fullscreen(false);
        if self.space.mode == Mode::Bank {
            let cleared = self.clipboard.cleared;
            self.clipboard.clear_now();
            if self.clipboard.cleared != cleared {
                self.rules
                    .bank_event("clipboard_cleared", &[("when", "Bank mode left")]);
            }
            self.rules.bank_event("bank_left", &[]);
            self.bank_gate.left_at = Some(Instant::now());
            // The window stays out of screenshots until Bank's page is off screen
            // (`bank_off_screen`).
        }
        self.notice = None;
    }

    /// Lets screenshots see the window again once Bank mode's page is gone from it.
    fn bank_off_screen(&self) {
        if self.space.mode != Mode::Bank && self.rules.hide_from_capture.get() {
            platform::hide_from_capture(native_handle(&self.main), false);
        }
    }

    /// Shows the space that just took the window.
    fn enter_space(&mut self) {
        let page = self.page_bounds();
        self.space.system.set_bounds(page);
        self.space.system.set_visible(!self.occluded);
        match self.space.mode {
            Mode::Bank => {
                self.clipboard.watch();
                self.bank_gate.left_at = None;
                let hidden = self.rules.hide_from_capture.get()
                    && platform::hide_from_capture(native_handle(&self.main), true);
                if self.rules.hide_from_capture.get()
                    && !hidden
                    && cfg!(any(windows, target_os = "macos"))
                {
                    log::warn!("couldn't hide Bank mode from screen capture");
                }
                let capture = if hidden { "blocked" } else { "allowed" };
                self.rules
                    .bank_event("bank_shown", &[("screen_capture", capture)]);
            }
            Mode::Focus => self.rules.start_focus(),
            _ => {}
        }
        if self.space.tabs.is_empty() {
            self.open_new_tab(None);
        } else {
            self.show_active(Focus::Page);
        }
        // Where the page will sit once the bar matches this mode's tab count, so it
        // doesn't move again when the bar changes.
        let compact = self.space.tabs.iter().count() < 2;
        let page = self.page_bounds_for(compact);
        self.space.system.set_bounds(page);
        self.shown = None;
    }

    /// Hides the mode just left once the new mode's page has drawn, or after a moment
    /// anyway. Until then the interface keeps showing the old mode, so the bar, its
    /// colour and the page all change together.
    fn finish_handoff(&mut self, now: bool) {
        let Some((mode, since)) = self.handoff else {
            return;
        };
        if !now && !self.space.system.revealed() && since.elapsed() < HANDOFF_WAIT {
            return;
        }
        self.handoff = None;
        if let Some(old) = self.parked.iter_mut().find(|space| space.mode == mode) {
            old.system.set_visible(false);
        }
        if mode == Mode::Bank {
            self.bank_off_screen();
        }
        log::debug!(
            "{} mode showed after {} ms",
            self.space.mode.label(),
            since.elapsed().as_millis()
        );
        self.shown = None;
    }

    /// Shows another mode, opening it if it isn't open. Bank mode asks for Windows Hello
    /// first, unless it is open and was left less than five minutes ago.
    fn switch_mode(&mut self, mode: Mode) {
        if mode == self.space.mode {
            return;
        }
        if !self.rules.enabled(mode) {
            self.notice = Some(ui::Notice {
                text: format!("{} mode is turned off by this PC's policy.", mode.label()),
                url: None,
                action: None,
            });
            return;
        }
        if mode == Mode::Bank {
            if self.bank_needs_unlock() {
                self.ask_windows_hello();
                return;
            }
            let by = if self.bank_gate.lock == BankLock::Off {
                concat!("nothing: ", unlock!(), " is off")
            } else {
                "still unlocked"
            };
            self.rules.bank_event("unlocked", &[("by", by)]);
        }
        self.open_mode(mode);
    }

    fn bank_needs_unlock(&self) -> bool {
        if self.bank_gate.lock == BankLock::Off {
            return false;
        }
        let open = self.parked.iter().any(|space| space.mode == Mode::Bank);
        let recent = self
            .bank_gate
            .left_at
            .is_some_and(|left| left.elapsed() < self.rules.unlock_away);
        !(open && recent)
    }

    fn ask_windows_hello(&mut self) {
        if self.bank_gate.asking {
            return;
        }
        self.bank_gate.asking = true;
        self.notice = Some(ui::Notice {
            text: concat!("Confirm it's you with ", unlock!(), " to open Bank mode.").into(),
            url: None,
            action: None,
        });
        let answer = self.bank_gate.answer.clone();
        let waker = self.waker.clone();
        platform::verify_user(
            native_handle(&self.main),
            "Open Bank mode in Oxide",
            Box::new(move |verification| {
                if let Ok(mut slot) = answer.lock() {
                    *slot = Some(verification);
                }
                waker();
            }),
        );
    }

    /// Acts on Windows Hello's answer, once it comes.
    fn check_windows_hello(&mut self) {
        let answer = self
            .bank_gate
            .answer
            .lock()
            .ok()
            .and_then(|mut slot| slot.take());
        let Some(answer) = answer else { return };
        self.bank_gate.asking = false;
        self.notice = None;
        use platform::Verification as V;
        let (event, by) = match (answer, self.bank_gate.lock) {
            (V::Verified, _) => ("unlocked", unlock!()),
            (V::NotSetUp, BankLock::Require) => {
                ("unlock_refused", concat!(unlock!(), " isn't set up"))
            }
            (V::NotSetUp, _) => ("unlocked", concat!("nothing: ", unlock!(), " isn't set up")),
            (V::NotConfirmed, _) => ("unlock_refused", concat!(unlock!(), " didn't confirm")),
        };
        self.rules.bank_event(event, &[("by", by)]);
        match (answer, self.bank_gate.lock) {
            (V::Verified, _) => self.open_mode(Mode::Bank),
            (V::NotSetUp, BankLock::Require) => {
                self.notice = Some(ui::Notice {
                    text: if cfg!(target_os = "macos") {
                        "Bank mode needs Touch ID or a login password, and this Mac has \
                         neither. Set one up in System Settings, Touch ID & Password."
                    } else {
                        "Bank mode needs Windows Hello, which isn't set up on this PC. \
                         Set it up in Settings, Accounts, Sign-in options."
                    }
                    .into(),
                    url: None,
                    action: None,
                });
            }
            (V::NotSetUp, _) => {
                self.open_mode(Mode::Bank);
                self.notice = Some(ui::Notice {
                    text: concat!(
                        unlock!(),
                        " isn't set up here, so Bank mode opened without it."
                    )
                    .into(),
                    url: None,
                    action: None,
                });
            }
            (V::NotConfirmed, _) => {
                self.notice = Some(ui::Notice {
                    text: concat!(
                        "Bank mode stayed locked because ",
                        unlock!(),
                        " didn't confirm it was you."
                    )
                    .into(),
                    url: None,
                    action: None,
                });
            }
        }
    }

    fn open_mode(&mut self, mode: Mode) {
        if mode == self.space.mode {
            return;
        }
        let began = Instant::now();
        let next = match self.parked.iter().position(|space| space.mode == mode) {
            Some(index) => self.parked.remove(index),
            None => match new_space(
                mode,
                &self.rules,
                &self.main,
                self.page_bounds(),
                self.waker.clone(),
                &self.chrome,
                &self.filter,
            ) {
                Ok(space) => {
                    if mode == Mode::Bank {
                        self.rules.bank_event("bank_opened", &[]);
                    }
                    space
                }
                Err(error) => {
                    log::error!("{error:#}");
                    self.notice = Some(ui::Notice {
                        text: format!("{} mode couldn't open: {error}", mode.label()),
                        url: None,
                        action: None,
                    });
                    return;
                }
            },
        };
        // A switch still under way finishes first, so only one old mode is ever up.
        self.finish_handoff(true);
        self.leave_space();
        let left = std::mem::replace(&mut self.space, next);
        let left_mode = left.mode;
        self.parked.push(left);
        let engine_ms = began.elapsed().as_millis();
        self.enter_space();
        log::info!(
            "{} mode opened in {} ms (engine {engine_ms} ms)",
            mode.label(),
            began.elapsed().as_millis()
        );
        self.handoff = Some((left_mode, Instant::now()));
        self.finish_handoff(false);
    }

    /// Closes the mode showing (its last tab closed) and goes back to Everyday. Returns
    /// false when the mode showing is Everyday, which the browser doesn't close.
    fn close_space(&mut self) -> bool {
        if self.space.mode == Mode::Everyday {
            return false;
        }
        self.finish_handoff(true);
        let Some(index) = self
            .parked
            .iter()
            .position(|space| space.mode == Mode::Everyday)
        else {
            return false;
        };
        self.leave_space();
        let everyday = self.parked.remove(index);
        let closed = std::mem::replace(&mut self.space, everyday);
        log::info!("{} mode closed", closed.mode.label());
        if closed.mode == Mode::Bank {
            self.rules
                .bank_event("bank_closed", &[("storage", "wiped")]);
        }
        // Everyday shows first, then the closed mode's engine closes (and its folder, if
        // any, is deleted), so no frame shows an empty window.
        self.enter_space();
        let was_bank = closed.mode == Mode::Bank;
        drop(closed);
        if was_bank {
            self.bank_off_screen();
        }
        platform::release_free_memory();
        true
    }

    fn navigate(&mut self, text: &str) {
        self.notice = None;
        let url = address::parse(text);
        let Some(tab) = self.space.tabs.active().copied() else {
            self.open_new_tab(Some(url));
            return;
        };
        if let Err(error) = self.space.system.navigate(tab.engine_tab, &url) {
            log::error!("loading {url}: {error}");
        }
        self.focus_page();
    }

    /// Opens the tab closed last in this mode again, where it was. Returns whether there
    /// was one.
    fn reopen_closed_tab(&mut self) -> bool {
        let Some(page) = self.space.closed.pop() else {
            return false;
        };
        self.notice = None;
        self.open_new_tab(Some(page.url));
        true
    }

    /// Writes Everyday's open tabs down if they changed (or `now`), so they come back
    /// after a restart.
    pub(crate) fn save_session(&mut self, now: bool) {
        let Some(path) = self.session_path.clone() else {
            return;
        };
        if !self.settings.restore_tabs {
            return;
        }
        if !now
            && self
                .session_saved
                .is_some_and(|at| at.elapsed() < SESSION_EVERY)
        {
            return;
        }
        let everyday = if self.space.mode == Mode::Everyday {
            Some(&self.space)
        } else {
            self.parked
                .iter()
                .find(|space| space.mode == Mode::Everyday)
        };
        let Some(everyday) = everyday else {
            return;
        };
        let session = everyday.session();
        self.session_saved = Some(Instant::now());
        let text = session.to_json();
        if text == self.session_written {
            return;
        }
        match session.save(&path) {
            Ok(()) => self.session_written = text,
            Err(error) => log::warn!("saving open tabs: {error}"),
        }
    }

    /// Brings back the tabs Everyday had open last time, asleep but the one that was
    /// showing, so starting costs no more than one page. Returns how many came back.
    pub(crate) fn restore_session(&mut self) -> usize {
        let Some(path) = self.session_path.clone() else {
            return 0;
        };
        let Some(session) = crate::session::Session::load(&path) else {
            return 0;
        };
        if self.space.mode != Mode::Everyday {
            return 0;
        }
        let mut showing = None;
        let mut count = 0;
        for (index, saved) in session.tabs.iter().enumerate() {
            let Ok(url) = Url::parse(&saved.url) else {
                continue;
            };
            let id = self.space.tabs.add(engine_api::TabId(0), false);
            if let Some(tab) = self.space.tabs.get_mut(id) {
                tab.asleep = true;
            }
            let title = if saved.title.is_empty() {
                url.host_str().unwrap_or("").to_owned()
            } else {
                saved.title.clone()
            };
            self.space.asleep.insert(
                id,
                Asleep {
                    url,
                    title,
                    favicon: None,
                },
            );
            if index == session.active || showing.is_none() {
                showing = Some(id);
            }
            count += 1;
        }
        if let Some(id) = showing {
            self.space.tabs.set_active(id);
            self.show_active(Focus::Page);
        }
        log::info!("brought back {count} tabs from last time");
        count
    }

    /// Locks the window in for the rest of the Focus session: full screen, on top, with
    /// the system's ways out turned off.
    pub(crate) fn enter_lockdown(&mut self) {
        if self.lockdown.is_some() || self.space.mode != Mode::Focus || !self.rules.focus.blocking()
        {
            return;
        }
        self.lockdown = Some(crate::lockdown::Lockdown::new());
        self.lock_release = None;
        self.notice = None;
        self.overlay = false;
        #[cfg(target_os = "macos")]
        {
            use winit::platform::macos::WindowExtMacOS;
            self.main.set_simple_fullscreen(true);
        }
        #[cfg(not(target_os = "macos"))]
        self.main.set_fullscreen(Some(Fullscreen::Borderless(None)));
        self.main.set_window_level(WindowLevel::AlwaysOnTop);
        if !platform::lockdown(true) {
            log::warn!("lockdown: the system keys for leaving couldn't be turned off");
        }
        self.main.focus_window();
        self.relayout();
        self.shown = None;
        log::info!("Focus lockdown on");
    }

    /// Lets the window go again.
    pub(crate) fn exit_lockdown(&mut self, why: &str) {
        if self.lockdown.take().is_none() {
            return;
        }
        platform::lockdown(false);
        self.lock_release = None;
        self.main.set_window_level(WindowLevel::Normal);
        #[cfg(target_os = "macos")]
        {
            use winit::platform::macos::WindowExtMacOS;
            self.main.set_simple_fullscreen(false);
        }
        #[cfg(not(target_os = "macos"))]
        if !self.fullscreen {
            self.main.set_fullscreen(None);
        }
        self.relayout();
        self.shown = None;
        log::info!("Focus lockdown off: {why}");
    }

    /// A try at leaving lockdown that isn't the way out.
    fn lock_tried(&mut self) {
        if let Some(lock) = self.lockdown.as_mut() {
            lock.tried_to_leave(Instant::now());
        }
    }

    /// Reads the keys pressed during lockdown, asks for the password once the way out is
    /// typed, and lets go when it's confirmed or the Focus session ends.
    pub(crate) fn check_lockdown(&mut self) {
        if self.lockdown.is_none() {
            return;
        }
        if !self.rules.focus.blocking() || self.space.mode != Mode::Focus {
            self.exit_lockdown("the Focus session ended");
            return;
        }
        let now = Instant::now();
        let mut presses: Vec<crate::lockdown::Press> = platform::take_lock_keys()
            .into_iter()
            .map(|key| crate::lockdown::Press {
                key: key.key,
                ctrl: key.ctrl,
                shift: key.shift,
                alt: key.alt,
                blocked: key.blocked,
            })
            .collect();
        presses.append(&mut self.lock_test_keys);
        let Some(lock) = self.lockdown.as_mut() else {
            return;
        };
        let mut unlock = false;
        for press in &presses {
            if lock.key(press, now) == crate::lockdown::Outcome::Unlock {
                unlock = true;
            }
        }
        if lock
            .way_shown
            .is_some_and(|at| now.duration_since(at) >= Duration::from_secs(12))
        {
            lock.way_shown = None;
        }
        if unlock && !lock.verifying && self.lock_release.is_none() {
            lock.verifying = true;
            let answer = self.lock_answer.clone();
            let waker = self.waker.clone();
            if let Some(fake) = self.lock_fake_answer.take() {
                if let Ok(mut slot) = answer.lock() {
                    *slot = Some(fake);
                }
            } else {
                platform::verify_user(
                    native_handle(&self.main),
                    "Leave Focus lockdown in Oxide",
                    Box::new(move |verification| {
                        if let Ok(mut slot) = answer.lock() {
                            *slot = Some(verification);
                        }
                        waker();
                    }),
                );
            }
            log::info!("lockdown: way out typed; asking for the password");
        }
        let answer = self
            .lock_answer
            .lock()
            .ok()
            .and_then(|mut slot| slot.take());
        if let Some(answer) = answer {
            if let Some(lock) = self.lockdown.as_mut() {
                lock.verifying = false;
            }
            match answer {
                platform::Verification::Verified => {
                    self.rules.end_focus();
                    self.exit_lockdown("the way out was typed and the password confirmed");
                    return;
                }
                platform::Verification::NotSetUp => {
                    self.lock_release = Some(now + self.lock_wait);
                    log::info!("lockdown: no password prompt here; letting go after a wait");
                }
                platform::Verification::NotConfirmed => {
                    log::info!("lockdown: the password wasn't confirmed");
                }
            }
        }
        if self.lock_release.is_some_and(|at| now >= at) {
            self.rules.end_focus();
            self.exit_lockdown("the way out was typed and the wait ran out");
        }
    }

    fn activate(&mut self, id: u64) {
        if self.space.tabs.set_active(id) {
            self.notice = None;
            self.set_fullscreen(false);
            self.show_active(Focus::Page);
        }
    }

    /// Carries out one interface command. Returns false when the window should close.
    fn run(&mut self, command: ui::Command) -> bool {
        use ui::Command as C;
        let active = self.space.tabs.active().copied();
        if self.lockdown.is_some() {
            // Closing Focus's last tab would close Focus, so it counts as leaving.
            let last_tab =
                matches!(command, C::CloseTab { .. }) && self.space.tabs.iter().count() <= 1;
            if command.leaves_lockdown() || last_tab {
                self.lock_tried();
                return true;
            }
        }
        match command {
            C::BarsDrawn { compact } => {
                if compact && self.compacting.is_some() {
                    self.compacting = None;
                    self.compact = true;
                    self.relayout();
                }
            }
            C::Ready => {
                self.shown = None;
                self.interface_loads += 1;
            }
            C::Navigate { text } => {
                self.close_suggestions();
                self.navigate(&text);
            }
            C::Suggest { text } => self.suggest(text),
            C::WindowClose => {
                self.save_session(true);
                return false;
            }
            C::WindowMinimize => self.main.set_minimized(true),
            C::WindowMaximize => self.main.set_maximized(!self.main.is_maximized()),
            C::WindowDrag => {
                if let Err(error) = self.main.drag_window() {
                    log::debug!("moving the window: {error}");
                }
            }
            C::WindowResize { edge } => {
                let direction = match edge.as_str() {
                    "nw" => ResizeDirection::NorthWest,
                    "ne" => ResizeDirection::NorthEast,
                    _ => ResizeDirection::North,
                };
                if let Err(error) = self.main.drag_resize_window(direction) {
                    log::debug!("resizing the window: {error}");
                }
            }
            C::Probe { text } => self.probe = Some(text.chars().take(2000).collect()),
            C::SuggestHeight { height, card } => {
                let height = height.min(560);
                if height != self.suggest_height || card != self.suggest_card {
                    self.suggest_height = height;
                    self.suggest_card = card;
                    self.relayout();
                }
            }
            C::NewTab => self.open_new_tab(None),
            C::ReopenTab => {
                self.reopen_closed_tab();
            }
            C::CloseTab { id } => {
                if let Some(id) = id.or(active.map(|tab| tab.id)) {
                    return self.close_tab(id);
                }
            }
            C::Activate { id } => self.activate(id),
            C::ActivateIndex { index } => {
                let id = if index >= 8 {
                    self.space.tabs.last()
                } else {
                    self.space.tabs.at(index)
                };
                if let Some(id) = id {
                    self.activate(id);
                }
            }
            C::NextTab | C::PrevTab => {
                let step = if command == C::NextTab { 1 } else { -1 };
                if let Some(id) = self.space.tabs.neighbour(step) {
                    self.activate(id);
                }
            }
            C::Back | C::Forward | C::Reload => {
                if let Some(tab) = active {
                    let result = match command {
                        C::Back => self.space.system.go_back(tab.engine_tab),
                        C::Forward => self.space.system.go_forward(tab.engine_tab),
                        _ => self.space.system.reload(tab.engine_tab),
                    };
                    if let Err(error) = result {
                        log::warn!("{command:?}: {error}");
                    }
                }
            }
            C::FocusPage => self.focus_page(),
            C::FocusAddress => self.focus_address(false),
            C::ZoomIn => self.zoom(Some(true)),
            C::ZoomOut => self.zoom(Some(false)),
            C::ZoomReset => self.zoom(None),
            C::SwitchMode { mode } => self.switch_mode(mode),
            C::Warm { mode } => {
                let open =
                    mode == self.space.mode || self.parked.iter().any(|space| space.mode == mode);
                if !open && self.rules.enabled(mode) {
                    modes::warm(mode, &self.rules, native_handle(&self.main));
                }
            }
            C::OpenInEveryday { url } => {
                let url = Url::parse(&url)
                    .ok()
                    .filter(|url| matches!(url.scheme(), "http" | "https"));
                if let Some(url) = url {
                    self.switch_mode(Mode::Everyday);
                    if self.space.mode == Mode::Everyday {
                        self.open_new_tab(Some(url));
                    }
                }
            }
            C::OpenAnyway { url } => {
                let url = Url::parse(&url)
                    .ok()
                    .filter(|url| matches!(url.scheme(), "http" | "https"));
                if let Some(url) = url
                    && self.space.mode != Mode::Bank
                    && self.rules.open_anyway
                {
                    self.rules.allow(url.as_str());
                    self.notice = None;
                    match active {
                        Some(tab) if !tab.asleep => {
                            if let Err(error) = self.space.system.navigate(tab.engine_tab, &url) {
                                log::error!("loading {url}: {error}");
                            }
                        }
                        _ => self.open_new_tab(Some(url)),
                    }
                }
            }
            C::DismissNotice => self.notice = None,
            C::EndFocus => self.rules.end_focus(),
            C::StartFocus {
                minutes,
                pomodoro,
                lockdown,
            } => {
                if minutes.is_none() && !pomodoro {
                    self.rules.start_focus();
                } else {
                    let plan = self.rules.focus.plan();
                    self.rules.focus.start_with(crate::focus::Plan {
                        minutes: minutes.unwrap_or(plan.minutes),
                        pomodoro,
                    });
                }
                if lockdown {
                    self.enter_lockdown();
                }
            }
            C::LockIn => self.enter_lockdown(),
            C::OpenPanel { panel } => {
                let query = match &self.panel {
                    Some((showing, query)) if *showing == panel => query.clone(),
                    _ => String::new(),
                };
                self.panel = Some((panel, query));
                self.send_panel();
            }
            C::PanelSearch { text } => {
                if let Some((_, query)) = self.panel.as_mut() {
                    *query = text.chars().take(200).collect();
                    self.send_panel();
                }
            }
            C::ClosePanel => self.panel = None,
            C::OpenFromPanel { url } => {
                if let Ok(url) = Url::parse(&url)
                    && matches!(url.scheme(), "http" | "https")
                {
                    self.open_new_tab(Some(url));
                }
            }
            C::RemoveHistory { url } => {
                self.history.remove(&url);
                self.send_panel();
            }
            C::ClearHistory { hours } => {
                let gone = self.history.clear_recent(hours.map(|hours| hours * 3600));
                log::info!("history: {gone} pages forgotten");
                self.send_panel();
            }
            C::RemoveBookmark { url } => {
                self.bookmarks.remove(&url);
                self.shown = None;
                self.send_panel();
            }
            C::RevealDownload { index } => self.open_download(index, true),
            C::OpenDownload { index } => self.open_download(index, false),
            C::RemoveDownload { index } => {
                self.downloads.remove(index);
                self.send_panel();
            }
            C::ClearDownloads => {
                self.downloads.clear();
                self.send_panel();
            }
            C::ChangeSetting { name, value } => {
                let locked = name == "searchEngine" && self.rules.search_engine_locked;
                if !locked && self.settings.change(&name, &value) {
                    self.apply_settings();
                    if name == "restoreTabs"
                        && !self.settings.restore_tabs
                        && let Some(path) = &self.session_path
                    {
                        let _ = std::fs::remove_file(path);
                    }
                    self.shown = None;
                }
                self.send_panel();
            }
            C::Overlay { on } => {
                if on != self.overlay {
                    self.overlay = on;
                    if on {
                        self.close_suggestions();
                    }
                    self.relayout();
                }
            }
            C::ToggleBookmark => {
                if let Some(tab) = active
                    && keeps_bookmarks(self.space.mode)
                {
                    let info = if tab.asleep {
                        self.space
                            .asleep
                            .get(&tab.id)
                            .map(|asleep| (asleep.url.to_string(), asleep.title.clone()))
                    } else {
                        self.space.system.tab_info(tab.engine_tab).map(|info| {
                            (info.url.unwrap_or_default(), info.title.unwrap_or_default())
                        })
                    };
                    if let Some((url, title)) = info {
                        self.bookmarks.toggle(&url, &title);
                    }
                }
            }
        }
        true
    }

    /// Sends the interface suggestions for what's in the address bar: history and bookmarks
    /// at once, then the search engine's when they come (Everyday and Focus only).
    fn suggest(&mut self, text: String) {
        let mode = self.space.mode;
        if mode == Mode::Bank {
            return;
        }
        let rows = crate::suggest::build(&text, Some(&self.history), self.bookmarks.items(), &[]);
        self.suggest_kinds = rows.items.iter().map(|row| row.kind).collect();
        self.chrome.run_script(&rows.script());
        let remote_ok = matches!(mode, Mode::Everyday | Mode::Focus)
            && !crate::suggest::looks_like_address(&text)
            && !text.trim().is_empty()
            && text.len() <= 200
            && self.settings.suggestions
            && std::env::var("RUST_BROWSER_SUGGEST").map_or(true, |value| value != "0");
        self.suggest_query = text;
        if remote_ok {
            let waker = self.waker.clone();
            self.remote
                .get_or_insert_with(|| crate::suggest::Remote::start(waker))
                .ask(&self.suggest_query);
        }
    }

    /// Adds the search engine's suggestions once they come, if the text is still the same.
    fn take_remote_suggestions(&mut self) {
        let Some((query, found)) = self.remote.as_ref().and_then(|remote| remote.take()) else {
            return;
        };
        if !found.is_empty() {
            self.remote_answers += 1;
        }
        if query != self.suggest_query || self.suggest_height == 0 && found.is_empty() {
            return;
        }
        let rows =
            crate::suggest::build(&query, Some(&self.history), self.bookmarks.items(), &found);
        self.suggest_kinds = rows.items.iter().map(|row| row.kind).collect();
        self.chrome.run_script(&rows.script());
    }

    fn close_suggestions(&mut self) {
        self.suggest_query.clear();
        if self.suggest_height != 0 {
            self.suggest_height = 0;
            self.relayout();
        }
    }

    /// Sends the interface the current state if it changed, and updates the window title.
    fn sync_interface(&mut self) {
        here("sync_interface");
        // Mid-switch, the interface keeps showing the old mode until the new page shows.
        if self.handoff.is_some() {
            return;
        }
        let active = self.space.tabs.active().copied();
        let mut views = Vec::new();
        let mut active_info = None;
        let mut sites = Vec::new();
        for tab in self.space.tabs.iter().copied().collect::<Vec<_>>() {
            let info = match self.space.asleep.get(&tab.id) {
                Some(asleep) => engine_api::TabInfo {
                    url: Some(asleep.url.to_string()),
                    title: Some(asleep.title.clone()),
                    favicon: asleep.favicon.clone(),
                    ..Default::default()
                },
                None => self
                    .space
                    .system
                    .tab_info(tab.engine_tab)
                    .unwrap_or_default(),
            };
            let url = info.url.clone().unwrap_or_default();
            let title = match (&info.crashed, info.title.as_deref()) {
                (Some(_), _) => "Page crashed, press reload".to_owned(),
                (None, Some(title)) if !title.trim().is_empty() => title.trim().to_owned(),
                _ if url.is_empty() || ui::is_new_tab(&url) => "New tab".to_owned(),
                _ => Url::parse(&url)
                    .ok()
                    .and_then(|url| url.host_str().map(str::to_owned))
                    .unwrap_or(url.clone()),
            };
            let is_active = Some(tab.id) == active.map(|t| t.id);
            sites.push(site_key(&url));
            views.push(ui::TabView {
                id: tab.id,
                title,
                loading: is_loading(info.load),
                active: is_active,
                crashed: info.crashed.is_some(),
                favicon: info.favicon.clone(),
                asleep: tab.asleep,
                group: None,
            });
            if is_active {
                active_info = Some((tab, info));
            }
        }
        if self.space.mode == Mode::Focus {
            for (view, group) in views.iter_mut().zip(site_groups(&sites)) {
                view.group = group;
            }
        }
        let (active_id, zoom) = match &active_info {
            Some((tab, _)) => (tab.id, u32::from(tab.zoom)),
            None => (0, 100),
        };
        let info = active_info.map(|(_, info)| info).unwrap_or_default();
        let address = info
            .url
            .clone()
            .filter(|url| !ui::is_new_tab(url))
            .unwrap_or_default();
        if keeps_bookmarks(self.space.mode)
            && info.crashed.is_none()
            && info.load == Some(engine_api::LoadState::Complete)
        {
            self.history
                .visit(active_id, &address, info.title.as_deref().unwrap_or(""));
        }
        let mode = match self.space.mode {
            Mode::Everyday => String::new(),
            other => format!(" - {}", other.label()),
        };
        let window_title = views
            .iter()
            .find(|view| view.active)
            .map(|view| format!("{}{mode} - {APP_NAME}", view.title))
            .unwrap_or_else(|| format!("{APP_NAME}{mode}"));
        let open_modes = Mode::ALL
            .into_iter()
            .filter(|mode| {
                *mode == self.space.mode || self.parked.iter().any(|space| space.mode == *mode)
            })
            .collect();
        let bookmarked = (keeps_bookmarks(self.space.mode)
            && crate::bookmarks::can_bookmark(&address))
        .then(|| self.bookmarks.contains(&address));
        let compact = views.len() < 2;
        let state = ui::State {
            compact,
            tabs: views,
            address,
            can_go_back: info.can_go_back,
            can_go_forward: info.can_go_forward,
            loading: is_loading(info.load),
            active_id,
            zoom,
            mode: self.space.mode,
            open_modes,
            notice: self.notice.clone(),
            bookmarked,
            frameless: self.frameless,
            maximized: self.main.is_maximized(),
            window_active: self.window_active,
            focus_minutes: (self.space.mode == Mode::Focus)
                .then(|| self.rules.focus_minutes_left())
                .flatten(),
            focus_break: self.space.mode == Mode::Focus
                && self.rules.focus.phase() == Some(crate::focus::Phase::Break),
            focus_round: (self.space.mode == Mode::Focus)
                .then(|| self.rules.focus.round())
                .flatten(),
            focus_plan: (self.space.mode == Mode::Focus).then(|| self.rules.focus.plan()),
            lockdown: self.lockdown.as_ref().map(|lock| ui::LockView {
                progress: lock.progress(),
                length: crate::lockdown::SEQUENCE.len(),
                way: lock.way_shown.map(|_| crate::lockdown::sequence_text()),
                verifying: lock.verifying,
                wait: self
                    .lock_release
                    .map(|at| at.saturating_duration_since(Instant::now()).as_secs() + 1),
            }),
            lock_sequence: crate::lockdown::sequence_text(),
            focus_lockdown: self.settings.focus_lockdown,
        };
        // Nothing to draw while the interface is hidden; it gets the state when it's back.
        if !self.fullscreen && self.shown.as_ref() != Some(&state) {
            self.chrome.run_script(&state.script());
            self.shown = Some(state);
        }
        // The tab strip comes and goes with the second tab: the page moves to match.
        // Growing, the view grows first so the strip has room; shrinking, the interface
        // redraws in one row first and says so (`bars_drawn`), then the page moves up.
        if compact != self.compact {
            if !compact {
                self.compacting = None;
                self.compact = false;
                self.relayout();
            } else if self.fullscreen
                || self
                    .compacting
                    .is_some_and(|since| since.elapsed() >= COMPACT_WAIT)
            {
                self.compacting = None;
                self.compact = true;
                self.relayout();
            } else if self.compacting.is_none() {
                self.compacting = Some(Instant::now());
            }
        } else {
            self.compacting = None;
        }
        if self.shown_title != window_title {
            self.main.set_title(&window_title);
            self.shown_title = window_title;
        }
    }

    /// The browser command for a shortcut typed while the window itself has focus.
    fn shortcut(&self, key: &Key) -> Option<ui::Command> {
        let ctrl = self.modifiers.control_key() || self.modifiers.super_key();
        let alt = self.modifiers.alt_key();
        let shift = self.modifiers.shift_key();
        let name = match key {
            Key::Named(NamedKey::F5) => "F5",
            Key::Named(NamedKey::Tab) => "Tab",
            Key::Named(NamedKey::ArrowLeft) => "ArrowLeft",
            Key::Named(NamedKey::ArrowRight) => "ArrowRight",
            Key::Named(NamedKey::PageUp) => "PageUp",
            Key::Named(NamedKey::PageDown) => "PageDown",
            Key::Named(NamedKey::BrowserBack) => "BrowserBack",
            Key::Named(NamedKey::BrowserForward) => "BrowserForward",
            Key::Character(c) => c.as_str(),
            _ => return None,
        };
        Shortcut::for_key(name, ctrl, alt, shift).map(ui::Command::for_shortcut)
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        // Nothing copied in Bank mode outlives the browser.
        self.clipboard.clear_now();
    }
}

/// Bank and Private keep nothing, bookmarks included.
fn keeps_bookmarks(mode: Mode) -> bool {
    matches!(mode, Mode::Everyday | Mode::Focus)
}

fn is_loading(load: Option<LoadState>) -> bool {
    matches!(load, Some(LoadState::Started | LoadState::HeadParsed))
}

/// The site a tab is on, for grouping: the host without `www.`, cut to its last two
/// labels (three for addresses like `example.co.in`). Empty for pages with no host.
fn site_key(url: &str) -> String {
    let Some(host) = site_guard::host_of(url) else {
        return String::new();
    };
    let labels: Vec<&str> = host.split('.').collect();
    let keep = match labels.as_slice() {
        [.., second, last]
            if last.len() == 2
                && matches!(*second, "co" | "com" | "org" | "net" | "gov" | "ac" | "edu") =>
        {
            3
        }
        _ => 2,
    };
    labels[labels.len().saturating_sub(keep)..].join(".")
}

/// A colour for each tab whose site has two or more tabs open, so they read as a group;
/// sites with one tab get none.
fn site_groups(sites: &[String]) -> Vec<Option<u8>> {
    let mut colours: Vec<(&str, u8)> = Vec::new();
    sites
        .iter()
        .map(|site| {
            if site.is_empty() || sites.iter().filter(|other| *other == site).count() < 2 {
                return None;
            }
            if let Some((_, colour)) = colours.iter().find(|(known, _)| *known == site) {
                return Some(*colour);
            }
            let colour = (colours.len() % 6) as u8;
            colours.push((site, colour));
            Some(colour)
        })
        .collect()
}

pub struct App {
    start: Option<Url>,
    proxy: Arc<Mutex<EventLoopProxy<UserEvent>>>,
    running: Option<Running>,
    error: Option<anyhow::Error>,
    selftest: Option<selftest::SelfTest>,
    /// When the app was made, to time startup.
    began: Instant,
    /// `--startup-time`: quit once the first page has loaded, logging how long it took.
    exit_when_ready: bool,
}

impl App {
    pub fn new(start: Option<Url>, proxy: EventLoopProxy<UserEvent>) -> Self {
        Self {
            start,
            proxy: Arc::new(Mutex::new(proxy)),
            running: None,
            error: None,
            selftest: None,
            began: Instant::now(),
            exit_when_ready: false,
        }
    }

    /// Quits as soon as the first page has loaded (for timing startup).
    pub fn exit_when_ready(mut self) -> Self {
        self.exit_when_ready = true;
        self
    }

    /// Runs the self-test once the window is up.
    pub fn with_selftest(mut self, test: selftest::SelfTest) -> Self {
        self.selftest = Some(test);
        self
    }

    /// Called after the event loop ends. Closes every mode, waits a little for sealed
    /// folders to be deleted, and reports a startup error, if any.
    pub fn finish(mut self) -> Result<()> {
        drop(self.running.take());
        modes::finish_wipes(Duration::from_secs(10));
        match self.error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    fn waker(&self) -> Arc<dyn Fn() + Send + Sync> {
        let proxy = self.proxy.clone();
        Arc::new(move || {
            if let Ok(proxy) = proxy.lock() {
                let _ = proxy.send_event(UserEvent::Wake);
            }
        })
    }

    fn start(&mut self, event_loop: &ActiveEventLoop) -> Result<()> {
        let began = Instant::now();
        // 1280 by 860, or maximized on a screen too small for that (a 1366 by 768 laptop),
        // so the toolbar's right end is never off screen.
        let small_screen = event_loop.primary_monitor().is_some_and(|monitor| {
            let size = monitor.size().to_logical::<f64>(monitor.scale_factor());
            size.width < 1400.0 || size.height < 960.0
        });
        let attributes = Window::default_attributes()
            .with_title(APP_NAME)
            .with_inner_size(LogicalSize::new(1280.0, 860.0))
            .with_min_inner_size(LogicalSize::new(560.0, 360.0))
            .with_maximized(small_screen);
        // The icon built into the exe (see build.rs); a build without it has none.
        #[cfg(windows)]
        let attributes = {
            use winit::platform::windows::IconExtWindows;
            let icon = winit::window::Icon::from_resource(1, None).ok();
            attributes.with_window_icon(icon)
        };
        // On a Mac the title bar goes too: the page runs to the top edge under a clear
        // title bar, and the browser's own bar holds the window buttons, as on Windows.
        #[cfg(target_os = "macos")]
        let attributes = {
            use winit::platform::macos::WindowAttributesExtMacOS;
            attributes
                .with_titlebar_transparent(true)
                .with_fullsize_content_view(true)
                .with_title_hidden(true)
                .with_titlebar_buttons_hidden(true)
        };
        let main = Rc::new(event_loop.create_window(attributes)?);
        platform::install_menu(APP_NAME);
        // One bar at the top: the tab strip, with its own window buttons.
        let frameless =
            cfg!(target_os = "macos") || platform::merge_title_bar(native_handle(&main));
        let scale = main.scale_factor();
        let size = main.inner_size();
        // Views paint the window's theme until their page draws, so nothing flashes white.
        engine_system::set_dark_theme(main.theme() == Some(winit::window::Theme::Dark));
        // One tab to begin with: the one-bar interface. The first update corrects it.
        let chrome_height = (ui::COMPACT_HEIGHT * scale).round() as u32;
        let page = Bounds {
            x: 0,
            y: chrome_height as i32,
            width: size.width,
            height: size.height.saturating_sub(chrome_height),
        };
        // The interface first: it starts the WebView2 browser process the tabs share.
        let commands: Rc<RefCell<VecDeque<ui::Command>>> = Rc::default();
        let chrome = make_chrome(
            &main,
            Bounds {
                x: 0,
                y: 0,
                width: size.width,
                height: chrome_height,
            },
            commands.clone(),
            self.waker(),
        )?;
        log::info!(
            "startup: window and interface in {} ms",
            began.elapsed().as_millis()
        );

        modes::wipe_leftovers();
        let rules = Rules::load();
        let filter = Rc::new(RefCell::new(content_filter::Filter::load()));
        let everyday = new_space(
            Mode::Everyday,
            &rules,
            &main,
            page,
            self.waker(),
            &chrome,
            &filter,
        )?;

        let now = Instant::now();
        let notice = rules.policy_error.clone().map(|text| ui::Notice {
            text,
            url: None,
            action: None,
        });
        let settings = crate::settings::Settings::load();
        let mut running = Running {
            settings,
            filter,
            clipboard: ClipboardGuard::new(rules.clipboard_lifetime),
            bank_gate: BankGate::new(rules.bank_lock),
            bookmarks: crate::bookmarks::Bookmarks::load(),
            downloads: crate::downloads::Downloads::load(),
            panel: None,
            panel_rows: 0,
            history: crate::history::History::load(),
            remote: None,
            suggest_query: String::new(),
            suggest_height: 0,
            suggest_card: None,
            chrome_shape: None,
            remote_answers: 0,
            suggest_kinds: Vec::new(),
            lockdown: None,
            lock_answer: Arc::default(),
            lock_release: None,
            lock_wait: Duration::from_secs(60),
            lock_test_keys: Vec::new(),
            lock_fake_answer: None,
            overlay: false,
            session_path: if self.selftest.is_some() || self.exit_when_ready {
                None
            } else {
                crate::session::default_path()
            },
            session_written: String::new(),
            session_saved: None,
            probe: None,
            frameless,
            window_active: true,
            rules,
            space: everyday,
            parked: Vec::new(),
            chrome,
            main,
            waker: self.waker(),
            commands,
            shown: None,
            shown_title: String::new(),
            modifiers: ModifiersState::empty(),
            notice,
            next_tidy: now + TIDY_EVERY,
            next_memory_log: now + Duration::from_secs(30),
            occluded: false,
            fullscreen: false,
            compact: true,
            compacting: None,
            handoff: None,
            next_pressure: now + pressure_every(),
            pending_wake: None,
            last_relief: None,
            under_pressure: false,
            restarts: Vec::new(),
            fatal: None,
            engine_restarts: 0,
            interface_loads: 0,
            page_crashes: 0,
            tabs_slept_for_memory: 0,
            peak_pressure: 0,
        };
        log::info!(
            "startup: Everyday ready in {} ms",
            began.elapsed().as_millis()
        );
        running.apply_settings();
        running.relayout();
        let start = self.start.take();
        if start.is_some() || !running.settings.restore_tabs || running.restore_session() == 0 {
            running.open_new_tab(start);
        }
        log::info!(
            "startup: first tab opened in {} ms",
            began.elapsed().as_millis()
        );
        running.sync_interface();
        self.running = Some(running);
        Ok(())
    }

    /// Runs queued interface commands, lets the engine work and refreshes the interface.
    fn tick(&mut self, event_loop: &ActiveEventLoop) {
        let Some(running) = self.running.as_mut() else {
            return;
        };
        running.check_windows_hello();
        running.pump();
        running.take_remote_suggestions();
        running.history.save_if_due();
        running.save_session(false);
        running.check_lockdown();
        if let Some(error) = running.fatal.take() {
            self.error = Some(error);
            event_loop.exit();
            return;
        }
        loop {
            let next = running.commands.borrow_mut().pop_front();
            let Some(command) = next else { break };
            if !running.run(command) {
                running.save_session(true);
                event_loop.exit();
                return;
            }
        }
        running.sync_interface();
    }
}

impl ApplicationHandler<UserEvent> for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.running.is_some() {
            return;
        }
        if let Err(error) = self.start(event_loop) {
            self.error = Some(error);
            event_loop.exit();
        }
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, _event: UserEvent) {
        self.tick(event_loop);
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        let Some(running) = self.running.as_mut() else {
            return;
        };
        if self.exit_when_ready {
            let loaded = running
                .space
                .tabs
                .active()
                .and_then(|tab| running.space.system.tab_info(tab.engine_tab))
                .is_some_and(|info| info.load == Some(LoadState::Complete));
            if loaded {
                log::info!(
                    "startup: first page shown in {} ms",
                    self.began.elapsed().as_millis()
                );
                // The event loop can ask again before it stops: log once.
                self.exit_when_ready = false;
                event_loop.exit();
                return;
            }
            event_loop.set_control_flow(ControlFlow::WaitUntil(
                Instant::now() + Duration::from_millis(50),
            ));
            return;
        }
        let testing = if let Some(test) = self.selftest.as_mut() {
            if test.drive(running) {
                event_loop.exit();
                return;
            }
            running.pump();
            if let Some(error) = running.fatal.take() {
                self.error = Some(error);
                event_loop.exit();
                return;
            }
            running.sync_interface();
            true
        } else {
            false
        };
        let now = Instant::now();
        if now >= running.next_tidy {
            running.next_tidy = now + TIDY_EVERY;
            running.space.tidy();
            for space in &mut running.parked {
                space.tidy();
            }
            running.sync_interface();
        }
        let bank = running.space.mode == Mode::Bank;
        let cleared = running.clipboard.cleared;
        let clipboard = running.clipboard.check(bank);
        if running.clipboard.cleared != cleared {
            running
                .rules
                .bank_event("clipboard_cleared", &[("when", "after the time allowed")]);
        }
        // The toolbar shows Focus minutes left; refresh it as each minute passes.
        let focus = (running.space.mode == Mode::Focus)
            .then(|| running.rules.focus_left())
            .flatten()
            .map(|left| now + Duration::from_millis(left.as_millis() as u64 % 60_000 + 50));
        if focus.is_some() {
            // A pomodoro round or break began by itself: say so, and ask for a glance.
            if let Some(phase) = running.rules.focus.take_news() {
                let text = match phase {
                    crate::focus::Phase::Break => format!(
                        "Break time: distracting sites are open for {} minutes",
                        running.rules.focus_minutes_left().unwrap_or(0)
                    ),
                    crate::focus::Phase::Focus => {
                        "Back to focus: distracting sites are blocked again".to_owned()
                    }
                };
                running.notice = Some(ui::Notice {
                    text,
                    url: None,
                    action: None,
                });
                running
                    .main
                    .request_user_attention(Some(winit::window::UserAttentionType::Informational));
            }
            running.sync_interface();
        }
        running.finish_pending_wake();
        if now >= running.next_pressure {
            running.next_pressure = now + pressure_every();
            running.relieve_memory();
            running.sync_interface();
        }
        if now >= running.next_memory_log {
            running.next_memory_log = now + MEMORY_LOG_EVERY;
            running.log_memory();
        }
        running.filter.borrow_mut().update();
        let test = testing.then(|| now + Duration::from_millis(250));
        let room = running
            .pending_wake
            .is_some()
            .then(|| now + Duration::from_millis(50));
        // A tab or mode waiting to show, or the bar waiting to shrink, checks again soon.
        let showing = (running.handoff.is_some()
            || running.compacting.is_some()
            || !running.space.system.revealed())
        .then(|| now + Duration::from_millis(20));
        if showing.is_some() {
            running.pump();
            running.sync_interface();
        }
        // Lockdown reads its keys often, and counts down a wait by the second.
        let locked = running.lockdown.is_some().then(|| {
            running.check_lockdown();
            running.sync_interface();
            now + Duration::from_millis(100)
        });
        let wake = [clipboard, focus, test, room, showing, locked]
            .into_iter()
            .flatten()
            .fold(
                running
                    .next_tidy
                    .min(running.next_memory_log)
                    .min(running.next_pressure),
                Instant::min,
            );
        event_loop.set_control_flow(ControlFlow::WaitUntil(wake));
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        _window_id: WindowId,
        event: WindowEvent,
    ) {
        let Some(running) = self.running.as_mut() else {
            return;
        };
        match event {
            WindowEvent::CloseRequested if running.lockdown.is_some() => {
                running.lock_tried();
                running.sync_interface();
                return;
            }
            WindowEvent::CloseRequested => {
                running.save_session(true);
                event_loop.exit();
                return;
            }
            WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => {
                running.relayout();
            }
            // Minimized or covered: hide the pages so WebView2 stops drawing them and
            // slows their timers, as it does for background tabs.
            WindowEvent::Occluded(occluded) if occluded != running.occluded => {
                running.occluded = occluded;
                running.space.system.set_visible(!occluded);
                running.chrome.set_low_memory(occluded);
            }
            WindowEvent::ThemeChanged(theme) => {
                engine_system::set_dark_theme(theme == winit::window::Theme::Dark);
                running.chrome.apply_theme();
                running.space.system.apply_theme();
                for space in &running.parked {
                    space.system.apply_theme();
                }
            }
            WindowEvent::Focused(focused) => running.window_active = focused,
            WindowEvent::ModifiersChanged(modifiers) => running.modifiers = modifiers.state(),
            WindowEvent::KeyboardInput { event, .. } if event.state == ElementState::Pressed => {
                if running.fullscreen && event.logical_key == Key::Named(NamedKey::Escape) {
                    running.set_fullscreen(false);
                } else if let Some(command) = running.shortcut(&event.logical_key) {
                    running.commands.borrow_mut().push_back(command);
                }
            }
            _ => {}
        }
        self.tick(event_loop);
    }
}

/// The ad blocker, in the form the engine takes it.
fn filter_hooks(filter: &Rc<RefCell<content_filter::Filter>>) -> engine_api::FilterHooks {
    let block = filter.clone();
    let site = filter.clone();
    let generic = filter.clone();
    let webkit = filter.clone();
    engine_api::FilterHooks {
        block: Rc::new(move |url, page, kind| {
            block
                .borrow()
                .should_block(url, page, content_filter::request_kind(kind))
        }),
        site_script: Rc::new(move |page| {
            content_filter::style_script(&site.borrow().page_resources(page).hide)
        }),
        collect_script: content_filter::COLLECT_SCRIPT,
        generic_script: Rc::new(move |page, collected| {
            content_filter::style_script(&generic.borrow().class_id_selectors(page, collected))
        }),
        rule_list: Rc::new(move || {
            webkit
                .borrow()
                .webkit_rules()
                .map(|rules| (rules.id, rules.json))
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sites_group_by_domain() {
        assert_eq!(site_key("https://mail.google.com/x"), "google.com");
        assert_eq!(site_key("https://www.hdfcbank.co.in/"), "hdfcbank.co.in");
        assert_eq!(site_key("about:blank"), "");
        let sites: Vec<String> = ["a.com", "b.com", "a.com", "", "c.com", "b.com"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(
            site_groups(&sites),
            vec![Some(0), Some(1), Some(0), None, None, Some(1)]
        );
    }
}

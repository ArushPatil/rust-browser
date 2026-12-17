//! The window, the interface, the two engines and the event loop.
//!
//! Layout: the interface webview (tab strip and toolbar) across the top; below it, the page
//! area. Servo draws into a borderless child window covering the page area; system webview
//! tabs are child views covering the same area. Only the active tab's engine is visible,
//! so the two never overlap.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;
use std::str::FromStr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow};
use engine_api::{
    Bounds, Engine, EngineEvent, EngineKind, InputEvent, LoadState, MouseButton, Shortcut, Theme,
    Url,
};
use engine_servo::ServoEngine;
use engine_system::{ChromeView, SystemEngine};
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use winit::event::{ElementState, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoopProxy};
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::raw_window_handle::{HasDisplayHandle, HasWindowHandle};
use winit::window::{CursorIcon, Window, WindowId};

use crate::rules::{self, EngineRules};
use crate::tabs::{Route, Tabs, zoom_step};
use crate::{address, keys, ui};

const APP_NAME: &str = "Rust Browser";

#[derive(Debug, Clone, Copy)]
pub enum UserEvent {
    /// An engine or the interface has work for the UI thread.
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

/// How often the browser looks for idle tabs to put to sleep.
const SLEEP_CHECK: Duration = Duration::from_secs(30);
/// When memory is this full (percent), idle tabs sleep after `PRESSURE_IDLE` instead.
const PRESSURE_LOAD: u32 = 85;
const PRESSURE_IDLE: Duration = Duration::from_secs(60);

/// How long a background tab stays open unused before it sleeps. Set
/// `RUST_BROWSER_SLEEP_MINUTES` to change it; 0 turns sleeping off.
fn sleep_after() -> Option<Duration> {
    let minutes = std::env::var("RUST_BROWSER_SLEEP_MINUTES")
        .ok()
        .and_then(|text| text.trim().parse::<f64>().ok())
        .unwrap_or(15.0);
    (minutes > 0.0).then(|| Duration::from_secs_f64(minutes * 60.0))
}

struct Running {
    /// The ad blocker both engines use.
    filter: Rc<RefCell<content_filter::Filter>>,
    // Field order matters: views and engines drop before the windows they draw into.
    chrome: ChromeView,
    servo: ServoEngine,
    system: SystemEngine,
    servo_window: Rc<Window>,
    main: Rc<Window>,
    commands: Rc<RefCell<VecDeque<ui::Command>>>,
    tabs: Tabs,
    rules: EngineRules,
    /// The last state sent to the interface, to send only changes.
    shown: Option<ui::State>,
    shown_title: String,
    cursor: PhysicalPosition<f64>,
    modifiers: ModifiersState,
    /// Tabs closed to save memory, by browser tab id.
    asleep: HashMap<u64, Asleep>,
    sleep_after: Option<Duration>,
    next_sleep_check: Instant,
    /// Hosts that showed a bot check this session; later visits open in the system webview.
    challenged: HashSet<String>,
    /// When to give memory back after tabs closed or slept. Closed pages finish freeing
    /// over several seconds, so it runs twice: soon after, and again a little later.
    release_at: Vec<Instant>,
    /// The window is minimized or fully covered, so nothing needs drawing.
    occluded: bool,
}

impl Running {
    fn engine(&mut self, kind: EngineKind) -> &mut dyn Engine {
        match kind {
            EngineKind::Servo => &mut self.servo,
            EngineKind::System => &mut self.system,
        }
    }

    fn chrome_height(&self) -> u32 {
        (ui::HEIGHT * self.main.scale_factor()).round() as u32
    }

    fn page_bounds(&self) -> Bounds {
        let size = self.main.inner_size();
        let top = self.chrome_height().min(size.height);
        Bounds {
            x: 0,
            y: top as i32,
            width: size.width,
            height: size.height - top,
        }
    }

    fn relayout(&mut self) {
        let size = self.main.inner_size();
        self.chrome.set_bounds(Bounds {
            x: 0,
            y: 0,
            width: size.width,
            height: self.chrome_height().min(size.height),
        });
        let page = self.page_bounds();
        self.servo_window
            .set_outer_position(PhysicalPosition::new(page.x, page.y));
        let _ = self
            .servo_window
            .request_inner_size(PhysicalSize::new(page.width.max(1), page.height.max(1)));
        self.servo.set_bounds(page);
        self.system.set_bounds(page);
    }

    fn pump(&mut self) {
        self.servo.pump();
        self.system.pump();
        for kind in [EngineKind::Servo, EngineKind::System] {
            for event in self.engine(kind).take_events() {
                match event {
                    EngineEvent::TabOpenedByPage(engine_tab) => {
                        self.tabs.add(kind, engine_tab, true);
                        self.show_active(Focus::Page);
                    }
                    EngineEvent::TabClosedByPage(engine_tab) => {
                        if let Some(id) = self.tabs.find(kind, engine_tab) {
                            self.tabs.remove(id);
                            self.show_active(Focus::Page);
                        }
                    }
                    EngineEvent::Shortcut(shortcut) => self
                        .commands
                        .borrow_mut()
                        .push_back(ui::Command::for_shortcut(shortcut)),
                }
            }
        }
        if let Some(name) = self.servo.take_cursor() {
            if name == "none" {
                self.servo_window.set_cursor_visible(false);
            } else {
                self.servo_window.set_cursor_visible(true);
                let icon = CursorIcon::from_str(name).unwrap_or_default();
                self.servo_window.set_cursor(icon);
            }
        }
        if let Some(menu) = self.servo.take_menu() {
            self.show_page_menu(menu);
        }
        self.hand_off_listed_sites();
    }

    /// Shows a Servo page's right-click menu or dropdown and carries out the choice. The
    /// right-click menu also gets the browser's own items.
    fn show_page_menu(&mut self, menu: engine_servo::PageMenu) {
        let other = if cfg!(target_os = "macos") {
            "Safari's engine"
        } else {
            "Edge"
        };
        let reopen = format!("Open this page in {other}");
        let link = menu.link();
        let link_label = format!("Open link in {other}");
        let mut extras = Vec::new();
        if menu.is_context_menu() {
            if link.is_some() {
                extras.push(link_label.as_str());
            }
            extras.push(reopen.as_str());
        }
        let picked = crate::menu::show(&self.servo_window, &menu.entries, &extras);
        match picked {
            crate::menu::Picked::Page(index) => menu.choose(index),
            crate::menu::Picked::Extra(index) => {
                menu.dismiss();
                if extras.get(index) == Some(&reopen.as_str()) {
                    self.commands
                        .borrow_mut()
                        .push_back(ui::Command::SwitchEngine);
                } else if let Some(url) = link.as_deref().and_then(|link| Url::parse(link).ok()) {
                    self.open_in(EngineKind::System, url);
                }
            }
            crate::menu::Picked::Nothing => menu.dismiss(),
        }
    }

    /// The engine a new page at `url` should open in, and why.
    fn engine_for(&self, url: &Url) -> (EngineKind, Route) {
        let challenged = url
            .host_str()
            .is_some_and(|host| self.challenged.contains(&host.to_ascii_lowercase()));
        if challenged {
            (EngineKind::System, Route::Challenge)
        } else if self.rules.wants_system(url) {
            (EngineKind::System, Route::SiteList)
        } else {
            (EngineKind::Servo, Route::Default)
        }
    }

    /// Servo tabs that reached a site on the list (by a link, say), or a bot check Servo
    /// can't pass, move to the system webview, unless someone chose Servo by hand.
    fn hand_off_listed_sites(&mut self) {
        let moves: Vec<(u64, Url, Route)> = self
            .tabs
            .iter()
            .filter(|tab| {
                tab.engine == EngineKind::Servo && tab.route != Route::ByHand && !tab.asleep
            })
            .filter_map(|tab| {
                let info = self.servo.tab_info(tab.engine_tab)?;
                let url = Url::parse(info.url.as_deref()?).ok()?;
                if rules::is_challenge(&url, info.title.as_deref()) {
                    return Some((
                        tab.id,
                        rules::without_challenge_params(&url),
                        Route::Challenge,
                    ));
                }
                self.rules
                    .wants_system(&url)
                    .then_some((tab.id, url, Route::SiteList))
            })
            .collect();
        for (id, url, route) in moves {
            if route == Route::Challenge {
                log::info!("{url} showed a bot check Servo can't pass; moving the tab");
                if let Some(host) = url.host_str() {
                    self.challenged.insert(host.to_ascii_lowercase());
                }
            } else {
                log::info!("{url} is on the system webview list; moving the tab");
            }
            self.move_tab(id, EngineKind::System, &url, route);
        }
    }

    /// Reopens a tab in another engine at `url`, keeping its place in the tab strip.
    fn move_tab(&mut self, id: u64, to: EngineKind, url: &Url, route: Route) {
        let Some(tab) = self.tabs.get(id).copied() else {
            return;
        };
        let was_active = self.tabs.active().map(|t| t.id) == Some(id);
        let new_engine_tab = match self.engine(to).open_tab(url) {
            Ok(engine_tab) => engine_tab,
            Err(error) => {
                log::error!("opening {url} in {to}: {error}");
                return;
            }
        };
        if tab.asleep {
            self.asleep.remove(&id);
        } else if let Err(error) = self.engine(tab.engine).close_tab(tab.engine_tab) {
            log::warn!("closing the old {} tab: {error}", tab.engine);
        }
        if let Some(tab) = self.tabs.get_mut(id) {
            tab.engine = to;
            tab.engine_tab = new_engine_tab;
            tab.route = route;
            tab.asleep = false;
        }
        self.apply_zoom(id);
        if was_active {
            self.show_active(Focus::Page);
        } else if let Some(active) = self.tabs.active().copied() {
            // Opening a tab made it the engine's active one; put the real one back.
            let _ = self.engine(active.engine).activate(active.engine_tab);
        }
    }

    /// Shows the active tab: activates it in its engine, shows that engine and hides the
    /// other, then puts keyboard focus where `focus` says.
    fn show_active(&mut self, focus: Focus) {
        let Some(mut tab) = self.tabs.active().copied() else {
            return;
        };
        if tab.asleep {
            self.wake(tab.id);
            match self.tabs.get(tab.id).copied() {
                Some(woken) if !woken.asleep => tab = woken,
                _ => return,
            }
        }
        if let Err(error) = self.engine(tab.engine).activate(tab.engine_tab) {
            log::warn!("activating tab {}: {error}", tab.id);
        }
        let servo_shown = tab.engine == EngineKind::Servo;
        // Show the new engine before hiding the old one, so the area is never empty.
        if servo_shown {
            self.servo_window.set_visible(true);
            self.servo.set_visible(true);
            self.system.set_visible(false);
        } else {
            self.system.set_visible(true);
            self.servo.set_visible(false);
            self.servo_window.set_visible(false);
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

    /// Sends a tab's zoom to its engine, if it isn't 100%.
    fn apply_zoom(&mut self, id: u64) {
        let Some(tab) = self.tabs.get(id).copied() else {
            return;
        };
        if tab.asleep || tab.zoom == 100 {
            return;
        }
        if let Err(error) = self
            .engine(tab.engine)
            .set_zoom(tab.engine_tab, f64::from(tab.zoom) / 100.0)
        {
            log::warn!("zooming tab {id}: {error}");
        }
    }

    /// Zooms the active tab in, out (`Some(true)`, `Some(false)`) or back to 100% (`None`).
    fn zoom(&mut self, direction: Option<bool>) {
        let Some(tab) = self.tabs.active().copied() else {
            return;
        };
        let zoom = direction.map_or(100, |zoom_in| zoom_step(tab.zoom, zoom_in));
        match self
            .engine(tab.engine)
            .set_zoom(tab.engine_tab, f64::from(zoom) / 100.0)
        {
            Ok(()) => {
                if let Some(tab) = self.tabs.get_mut(tab.id) {
                    tab.zoom = zoom;
                }
            }
            Err(error) => log::warn!("zooming tab {}: {error}", tab.id),
        }
    }

    /// Closes a background tab's page to free its memory, keeping what's needed to reopen
    /// it. Returns false if the tab can't sleep now.
    fn put_to_sleep(&mut self, id: u64) -> bool {
        let Some(tab) = self.tabs.get(id).copied() else {
            return false;
        };
        let active = self.tabs.active().map(|t| t.id) == Some(id);
        if active || tab.asleep || !self.engine(tab.engine).can_sleep(tab.engine_tab) {
            return false;
        }
        let Some(info) = self.engine(tab.engine).tab_info(tab.engine_tab) else {
            return false;
        };
        // Pages still loading, or with no address yet, stay open.
        if is_loading(info.load) {
            return false;
        }
        let Some(url) = info.url.as_deref().and_then(|url| Url::parse(url).ok()) else {
            return false;
        };
        if let Err(error) = self.engine(tab.engine).close_tab(tab.engine_tab) {
            log::warn!("putting tab {id} to sleep: {error}");
            return false;
        }
        log::info!("tab {id} ({url}) was idle; closed it to save memory");
        let title = info.title.unwrap_or_default();
        self.asleep.insert(
            id,
            Asleep {
                url,
                title,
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
        let Some(tab) = self.tabs.get(id).copied() else {
            return;
        };
        let Some(asleep) = self.asleep.remove(&id) else {
            return;
        };
        match self.engine(tab.engine).open_tab(&asleep.url) {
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

    /// Puts background tabs that went unused for a while to sleep. Sooner, and the least
    /// recently used first, when the computer is short of memory.
    fn sleep_idle_tabs(&mut self) {
        let Some(after) = self.sleep_after else {
            return;
        };
        let pressure = platform::memory_load_percent().is_some_and(|load| load >= PRESSURE_LOAD);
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
            slept |= self.put_to_sleep(id);
        }
        if slept {
            self.schedule_release();
            if let Some(tab) = self.tabs.active().copied() {
                // Keep the engine showing the tab the browser shows.
                let _ = self.engine(tab.engine).activate(tab.engine_tab);
            }
        }
    }

    fn focus_page(&mut self) {
        let Some(tab) = self.tabs.active().copied() else {
            return;
        };
        if tab.engine == EngineKind::Servo {
            let focused = self
                .servo_window
                .window_handle()
                .map(|handle| platform::focus_child_window(handle.as_raw()))
                .unwrap_or(false);
            if !focused {
                self.servo_window.focus_window();
            }
        }
        self.engine(tab.engine).focus();
    }

    fn open_new_tab(&mut self, url: Option<Url>) {
        let (url, focus) = match url {
            Some(url) => (url, Focus::Page),
            None => (ui::new_tab_url(), Focus::EmptyAddress),
        };
        let (kind, route) = self.engine_for(&url);
        self.open_tab_with(kind, route, &url, focus);
    }

    /// Opens a link in a new tab in the engine the person picked from a menu.
    fn open_in(&mut self, kind: EngineKind, url: Url) {
        self.open_tab_with(kind, Route::ByHand, &url, Focus::Page);
    }

    fn open_tab_with(&mut self, kind: EngineKind, route: Route, url: &Url, focus: Focus) {
        match self.engine(kind).open_tab(url) {
            Ok(engine_tab) => {
                let id = self.tabs.add(kind, engine_tab, false);
                if let Some(tab) = self.tabs.get_mut(id) {
                    tab.route = route;
                }
                self.show_active(focus);
            }
            Err(error) => log::error!("opening {url}: {error}"),
        }
    }

    /// Gives memory back once closed or sleeping pages have had time to free theirs.
    fn schedule_release(&mut self) {
        let now = Instant::now();
        self.release_at = vec![now + Duration::from_secs(3), now + Duration::from_secs(20)];
    }

    /// Runs a memory release that is due. Returns the next one, if any.
    fn release_if_due(&mut self, now: Instant) -> Option<Instant> {
        if self.release_at.first().is_some_and(|due| *due <= now) {
            self.release_at.remove(0);
            self.servo.release_memory();
        }
        self.release_at.first().copied()
    }

    /// Closes a tab. Returns false when it was the last one, so the window should close.
    fn close_tab(&mut self, id: u64) -> bool {
        let Some(tab) = self.tabs.remove(id) else {
            return true;
        };
        if tab.asleep {
            self.asleep.remove(&id);
        } else if let Err(error) = self.engine(tab.engine).close_tab(tab.engine_tab) {
            log::warn!("closing tab {id}: {error}");
        }
        if self.tabs.is_empty() {
            return false;
        }
        self.schedule_release();
        self.show_active(Focus::Page);
        true
    }

    fn navigate(&mut self, text: &str) {
        let url = address::parse(text);
        let (wanted, route) = self.engine_for(&url);
        let Some(tab) = self.tabs.active().copied() else {
            self.open_new_tab(Some(url));
            return;
        };
        if let Some(tab) = self.tabs.get_mut(tab.id) {
            // Typing an address hands the choice of engine back to the site list.
            tab.route = route;
        }
        if tab.engine == wanted {
            if let Err(error) = self.engine(tab.engine).navigate(tab.engine_tab, &url) {
                log::error!("loading {url}: {error}");
            }
            self.focus_page();
        } else {
            self.move_tab(tab.id, wanted, &url, route);
        }
    }

    fn switch_engine(&mut self) {
        let Some(tab) = self.tabs.active().copied() else {
            return;
        };
        let url = self
            .engine(tab.engine)
            .tab_info(tab.engine_tab)
            .and_then(|info| info.url)
            .and_then(|url| Url::parse(&url).ok())
            .unwrap_or_else(ui::new_tab_url);
        let to = match tab.engine {
            EngineKind::Servo => EngineKind::System,
            EngineKind::System => EngineKind::Servo,
        };
        self.move_tab(tab.id, to, &url, Route::ByHand);
    }

    /// Carries out one interface command. Returns false when the window should close.
    fn run(&mut self, command: ui::Command) -> bool {
        use ui::Command as C;
        let active = self.tabs.active().copied();
        match command {
            C::Ready => self.shown = None,
            C::Navigate { text } => self.navigate(&text),
            C::NewTab => self.open_new_tab(None),
            C::CloseTab { id } => {
                if let Some(id) = id.or(active.map(|tab| tab.id)) {
                    return self.close_tab(id);
                }
            }
            C::Activate { id } => {
                if self.tabs.set_active(id) {
                    self.show_active(Focus::Page);
                }
            }
            C::ActivateIndex { index } => {
                let id = if index >= 8 {
                    self.tabs.last()
                } else {
                    self.tabs.at(index)
                };
                if let Some(id) = id
                    && self.tabs.set_active(id)
                {
                    self.show_active(Focus::Page);
                }
            }
            C::NextTab | C::PrevTab => {
                let step = if command == C::NextTab { 1 } else { -1 };
                if let Some(id) = self.tabs.neighbour(step)
                    && self.tabs.set_active(id)
                {
                    self.show_active(Focus::Page);
                }
            }
            C::Back | C::Forward | C::Reload => {
                if let Some(tab) = active {
                    let engine = self.engine(tab.engine);
                    let result = match command {
                        C::Back => engine.go_back(tab.engine_tab),
                        C::Forward => engine.go_forward(tab.engine_tab),
                        _ => engine.reload(tab.engine_tab),
                    };
                    if let Err(error) = result {
                        log::warn!("{command:?}: {error}");
                    }
                }
            }
            C::SwitchEngine => self.switch_engine(),
            C::FocusPage => self.focus_page(),
            C::FocusAddress => self.focus_address(false),
            C::ZoomIn => self.zoom(Some(true)),
            C::ZoomOut => self.zoom(Some(false)),
            C::ZoomReset => self.zoom(None),
        }
        true
    }

    /// Sends the interface the current state if it changed, and updates the window title.
    fn sync_interface(&mut self) {
        let active = self.tabs.active().copied();
        let mut views = Vec::new();
        let mut active_info = None;
        for tab in self.tabs.iter().copied().collect::<Vec<_>>() {
            let info = match self.asleep.get(&tab.id) {
                Some(asleep) => engine_api::TabInfo {
                    url: Some(asleep.url.to_string()),
                    title: Some(asleep.title.clone()),
                    favicon: asleep.favicon.clone(),
                    ..Default::default()
                },
                None => self
                    .engine(tab.engine)
                    .tab_info(tab.engine_tab)
                    .unwrap_or_default(),
            };
            let url = info.url.clone().unwrap_or_default();
            let title = match (&info.crashed, info.title.as_deref()) {
                (Some(_), _) => "Page crashed".to_owned(),
                (None, Some(title)) if !title.trim().is_empty() => title.trim().to_owned(),
                _ if url.is_empty() || ui::is_new_tab(&url) => "New tab".to_owned(),
                _ => Url::parse(&url)
                    .ok()
                    .and_then(|url| url.host_str().map(str::to_owned))
                    .unwrap_or(url.clone()),
            };
            let is_active = Some(tab.id) == active.map(|t| t.id);
            views.push(ui::TabView {
                id: tab.id,
                title,
                loading: is_loading(info.load),
                engine: engine_name(tab.engine),
                active: is_active,
                crashed: info.crashed.is_some(),
                favicon: info.favicon.clone(),
                asleep: tab.asleep,
                reason: tab.route.explain(tab.engine, ui::SYSTEM_NAME),
            });
            if is_active {
                active_info = Some((tab, info));
            }
        }
        let (engine, reason, active_id, zoom) = match &active_info {
            Some((tab, _)) => (
                tab.engine,
                tab.route.explain(tab.engine, ui::SYSTEM_NAME),
                tab.id,
                u32::from(tab.zoom),
            ),
            None => (EngineKind::Servo, String::new(), 0, 100),
        };
        let info = active_info.map(|(_, info)| info).unwrap_or_default();
        let address = info
            .url
            .filter(|url| !ui::is_new_tab(url))
            .unwrap_or_default();
        let window_title = views
            .iter()
            .find(|view| view.active)
            .map(|view| format!("{} - {APP_NAME}", view.title))
            .unwrap_or_else(|| APP_NAME.to_owned());
        let state = ui::State {
            tabs: views,
            address,
            can_go_back: info.can_go_back,
            can_go_forward: info.can_go_forward,
            loading: is_loading(info.load),
            engine: engine_name(engine),
            system_name: ui::SYSTEM_NAME,
            engine_reason: reason,
            active_id,
            zoom,
        };
        if self.shown.as_ref() != Some(&state) {
            self.chrome.run_script(&state.script());
            self.shown = Some(state);
        }
        if self.shown_title != window_title {
            self.main.set_title(&window_title);
            self.shown_title = window_title;
        }
    }

    /// The browser command for a shortcut typed while Servo's area or the window has focus.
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

fn is_loading(load: Option<LoadState>) -> bool {
    matches!(load, Some(LoadState::Started | LoadState::HeadParsed))
}

fn engine_name(kind: EngineKind) -> &'static str {
    match kind {
        EngineKind::Servo => "servo",
        EngineKind::System => "system",
    }
}

fn theme_of(window: &Window) -> Theme {
    match window.theme() {
        Some(winit::window::Theme::Dark) => Theme::Dark,
        _ => Theme::Light,
    }
}

pub struct App {
    start: Option<Url>,
    proxy: Arc<Mutex<EventLoopProxy<UserEvent>>>,
    running: Option<Running>,
    error: Option<anyhow::Error>,
}

impl App {
    pub fn new(start: Option<Url>, proxy: EventLoopProxy<UserEvent>) -> Self {
        Self {
            start,
            proxy: Arc::new(Mutex::new(proxy)),
            running: None,
            error: None,
        }
    }

    /// Called after the event loop ends. Reports a startup error, if any.
    pub fn finish(self) -> Result<()> {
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
        let main = Rc::new(
            event_loop.create_window(
                Window::default_attributes()
                    .with_title(APP_NAME)
                    .with_inner_size(LogicalSize::new(1280.0, 860.0)),
            )?,
        );
        let scale = main.scale_factor();
        let size = main.inner_size();
        let chrome_height = (ui::HEIGHT * scale).round() as u32;
        let page = Bounds {
            x: 0,
            y: chrome_height as i32,
            width: size.width,
            height: size.height.saturating_sub(chrome_height),
        };
        let parent = main.window_handle()?.as_raw();

        // The interface first, so it is ready to show state as soon as tabs exist.
        let commands: Rc<RefCell<VecDeque<ui::Command>>> = Rc::default();
        let queue = commands.clone();
        let wake = self.waker();
        // SAFETY: `parent` is the main window, which `Running` drops after the view.
        let chrome = unsafe {
            ChromeView::new(
                parent,
                Bounds {
                    x: 0,
                    y: 0,
                    width: size.width,
                    height: chrome_height,
                },
                ui::HTML,
                Box::new(move |message| {
                    if let Some(command) = ui::Command::parse(&message) {
                        queue.borrow_mut().push_back(command);
                        wake();
                    }
                }),
            )
        }
        .map_err(|e| anyhow!("starting the interface: {e}"))?;

        // Servo's child window covers the page area.
        let attributes = Window::default_attributes()
            .with_decorations(false)
            .with_position(PhysicalPosition::new(page.x, page.y))
            .with_inner_size(PhysicalSize::new(page.width.max(1), page.height.max(1)));
        // SAFETY: `parent` is the main window, which outlives the child: `Running` drops
        // the child window before the main one.
        let attributes = unsafe { attributes.with_parent_window(Some(parent)) };
        let servo_window = Rc::new(event_loop.create_window(attributes)?);
        let servo_size = servo_window.inner_size();
        let redraw_window = servo_window.clone();
        let mut servo = ServoEngine::new(
            event_loop.display_handle()?,
            servo_window.window_handle()?,
            servo_size.width,
            servo_size.height,
            scale as f32,
            self.waker(),
            Rc::new(move || redraw_window.request_redraw()),
        )
        .map_err(|e| anyhow!("starting Servo: {e}"))?;
        servo.set_theme(theme_of(&main));

        // SAFETY: the main window outlives the engine: `Running` drops engines first.
        let mut system = unsafe { SystemEngine::new(parent, page, self.waker()) }
            .map_err(|e| anyhow!("starting the system webview: {e}"))?;

        // One ad blocker for both engines, so the lists are in memory once.
        let filter = Rc::new(RefCell::new(content_filter::Filter::load()));
        servo.set_content_filter(filter.clone());
        system.set_filter_hooks(filter_hooks(&filter));

        let mut running = Running {
            filter,
            chrome,
            servo,
            system,
            servo_window,
            main,
            commands,
            tabs: Tabs::default(),
            rules: EngineRules::shipped(),
            shown: None,
            shown_title: String::new(),
            cursor: PhysicalPosition::default(),
            modifiers: ModifiersState::empty(),
            asleep: HashMap::new(),
            sleep_after: sleep_after(),
            next_sleep_check: Instant::now() + SLEEP_CHECK,
            challenged: HashSet::new(),
            release_at: Vec::new(),
            occluded: false,
        };
        running.relayout();
        running.open_new_tab(self.start.take());
        running.sync_interface();
        self.running = Some(running);
        Ok(())
    }

    /// Runs queued interface commands, lets the engines work and refreshes the interface.
    fn tick(&mut self, event_loop: &ActiveEventLoop) {
        let Some(running) = self.running.as_mut() else {
            return;
        };
        running.pump();
        loop {
            let next = running.commands.borrow_mut().pop_front();
            let Some(command) = next else { break };
            if !running.run(command) {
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
        let now = Instant::now();
        if now >= running.next_sleep_check {
            running.next_sleep_check = now + SLEEP_CHECK;
            running.sleep_idle_tabs();
            running.sync_interface();
        }
        running.filter.borrow_mut().update();
        let mut wake = running.next_sleep_check;
        if let Some(due) = running.release_if_due(now) {
            wake = wake.min(due);
        }
        // A Servo draw that was put off to keep to the display's frame rate.
        if let Some(due) = running.servo.paint_due() {
            if due <= now {
                running.servo_window.request_redraw();
            } else {
                wake = wake.min(due);
            }
        }
        event_loop.set_control_flow(ControlFlow::WaitUntil(wake));
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        window_id: WindowId,
        event: WindowEvent,
    ) {
        let Some(running) = self.running.as_mut() else {
            return;
        };
        let is_servo = running.servo_window.id() == window_id;

        match event {
            WindowEvent::CloseRequested if !is_servo => {
                event_loop.exit();
                return;
            }
            WindowEvent::Resized(_) if !is_servo => running.relayout(),
            WindowEvent::ScaleFactorChanged { scale_factor, .. } if !is_servo => {
                running.servo.set_scale_factor(scale_factor as f32);
                running.relayout();
            }
            // Minimized or covered: hide Servo's pages so Servo stops animating and drawing
            // them, as it does for background tabs.
            WindowEvent::Occluded(occluded) if !is_servo && occluded != running.occluded => {
                running.occluded = occluded;
                let servo_active = running
                    .tabs
                    .active()
                    .is_some_and(|tab| tab.engine == EngineKind::Servo);
                if occluded {
                    running.servo.set_visible(false);
                } else if servo_active {
                    running.servo.set_visible(true);
                }
            }
            WindowEvent::ThemeChanged(theme) if !is_servo => {
                running.servo.set_theme(match theme {
                    winit::window::Theme::Dark => Theme::Dark,
                    winit::window::Theme::Light => Theme::Light,
                });
            }
            WindowEvent::RedrawRequested if is_servo => running.servo.paint(),
            WindowEvent::ModifiersChanged(modifiers) => running.modifiers = modifiers.state(),
            WindowEvent::KeyboardInput { event, .. } => {
                if event.state == ElementState::Pressed
                    && let Some(command) = running.shortcut(&event.logical_key)
                {
                    running.commands.borrow_mut().push_back(command);
                } else if is_servo
                    && let Some(key) = keys::to_keyboard_event(&event, running.modifiers)
                {
                    running.servo.handle_input(InputEvent::Keyboard(key));
                }
            }
            WindowEvent::CursorMoved { position, .. } if is_servo => {
                running.cursor = position;
                running.servo.handle_input(InputEvent::MouseMove {
                    x: position.x as f32,
                    y: position.y as f32,
                });
            }
            WindowEvent::CursorLeft { .. } if is_servo => {
                running.servo.handle_input(InputEvent::MouseLeft);
            }
            WindowEvent::MouseInput { state, button, .. } if is_servo => {
                let button = match button {
                    winit::event::MouseButton::Left => MouseButton::Primary,
                    winit::event::MouseButton::Right => MouseButton::Secondary,
                    winit::event::MouseButton::Middle => MouseButton::Middle,
                    winit::event::MouseButton::Back => MouseButton::Back,
                    winit::event::MouseButton::Forward => MouseButton::Forward,
                    winit::event::MouseButton::Other(_) => return,
                };
                let pressed = state == ElementState::Pressed;
                if pressed {
                    // Clicking the page takes keyboard focus from the address bar.
                    running.focus_page();
                    // The mouse's own back and forward buttons move through history.
                    let history = match button {
                        MouseButton::Back => Some(ui::Command::Back),
                        MouseButton::Forward => Some(ui::Command::Forward),
                        _ => None,
                    };
                    if let Some(command) = history {
                        running.commands.borrow_mut().push_back(command);
                    }
                }
                let (x, y) = (running.cursor.x as f32, running.cursor.y as f32);
                running.servo.handle_input(InputEvent::MouseButton {
                    button,
                    pressed,
                    x,
                    y,
                });
            }
            WindowEvent::MouseWheel { delta, .. } if is_servo => {
                // Wheel notches go to Servo as lines, which the engine scrolls smoothly;
                // touchpads already send pixels.
                let (dx, dy, lines) = match delta {
                    MouseScrollDelta::LineDelta(x, y) => (f64::from(x), f64::from(y), true),
                    MouseScrollDelta::PixelDelta(p) => (p.x, p.y, false),
                };
                let (x, y) = (running.cursor.x as f32, running.cursor.y as f32);
                running.servo.handle_input(InputEvent::Wheel {
                    dx,
                    dy,
                    lines,
                    x,
                    y,
                });
            }
            _ => {}
        }
        self.tick(event_loop);
    }
}

/// The ad blocker, in the form the system webview engine takes it.
fn filter_hooks(filter: &Rc<RefCell<content_filter::Filter>>) -> engine_api::FilterHooks {
    let block = filter.clone();
    let site = filter.clone();
    let generic = filter.clone();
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
    }
}

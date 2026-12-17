//! The window, the interface, the engine and the event loop.
//!
//! Layout: the interface webview (tab strip and toolbar) across the top; below it, the page
//! area, where each tab is a system webview child view. Only the active tab's view is
//! visible. A page in full screen gets the whole window and the interface hides.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow};
use engine_api::{Bounds, Engine, EngineEvent, LoadState, Shortcut, Url};
use engine_system::{ChromeView, SystemEngine};
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{ElementState, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoopProxy};
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::raw_window_handle::HasWindowHandle;
use winit::window::{Fullscreen, Window, WindowId};

use crate::tabs::{Tabs, zoom_step};
use crate::{address, ui};

const APP_NAME: &str = "Rust Browser";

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
/// How often the log gets a line with the browser's total memory.
const MEMORY_LOG_EVERY: Duration = Duration::from_secs(300);
/// When memory is this full (percent), idle tabs sleep after `PRESSURE_IDLE` instead.
const PRESSURE_LOAD: u32 = 85;
const PRESSURE_IDLE: Duration = Duration::from_secs(120);

/// How long a background tab stays open unused before its page is closed (it reopens
/// when picked). Hidden tabs are suspended long before this, which already stops their
/// CPU use; closing frees the rest of their memory. Set `RUST_BROWSER_SLEEP_MINUTES` to
/// change it; 0 turns it off.
fn sleep_after() -> Option<Duration> {
    let minutes = std::env::var("RUST_BROWSER_SLEEP_MINUTES")
        .ok()
        .and_then(|text| text.trim().parse::<f64>().ok())
        .unwrap_or(30.0);
    (minutes > 0.0).then(|| Duration::from_secs_f64(minutes * 60.0))
}

struct Running {
    /// The ad blocker.
    filter: Rc<RefCell<content_filter::Filter>>,
    // Field order matters: tabs share the interface's browser process, and both drop
    // before the window they draw into.
    system: SystemEngine,
    chrome: ChromeView,
    main: Rc<Window>,
    commands: Rc<RefCell<VecDeque<ui::Command>>>,
    tabs: Tabs,
    /// The last state sent to the interface, to send only changes.
    shown: Option<ui::State>,
    shown_title: String,
    modifiers: ModifiersState,
    /// Tabs closed to save memory, by browser tab id.
    asleep: HashMap<u64, Asleep>,
    sleep_after: Option<Duration>,
    next_tidy: Instant,
    next_memory_log: Instant,
    /// The window is minimized or fully covered, so nothing needs drawing.
    occluded: bool,
    /// A page is full screen: it fills the window and the interface is hidden.
    fullscreen: bool,
}

impl Running {
    fn chrome_height(&self) -> u32 {
        if self.fullscreen {
            return 0;
        }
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
        self.system.set_bounds(page);
    }

    /// Gives the whole window to the page (a video in full screen), or puts the interface
    /// back.
    fn set_fullscreen(&mut self, on: bool) {
        if on == self.fullscreen {
            return;
        }
        self.fullscreen = on;
        self.main
            .set_fullscreen(on.then_some(Fullscreen::Borderless(None)));
        self.chrome.set_visible(!on);
        self.relayout();
        if !on {
            // The interface was hidden; it may have missed changes.
            self.shown = None;
        }
    }

    fn pump(&mut self) {
        self.system.pump();
        for event in self.system.take_events() {
            match event {
                EngineEvent::TabOpenedByPage(engine_tab) => {
                    self.set_fullscreen(false);
                    self.tabs.add(engine_tab, true);
                    self.show_active(Focus::Page);
                }
                EngineEvent::TabClosedByPage(engine_tab) => {
                    if let Some(id) = self.tabs.find(engine_tab) {
                        self.tabs.remove(id);
                        if self.tabs.is_empty() {
                            self.open_new_tab(None);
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
            }
        }
    }

    /// Shows the active tab, waking it first if it was asleep, then puts keyboard focus
    /// where `focus` says.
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
        if let Err(error) = self.system.activate(tab.engine_tab) {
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
        self.system.focus();
    }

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

    /// Zooms the active tab in, out (`Some(true)`, `Some(false)`) or back to 100% (`None`).
    fn zoom(&mut self, direction: Option<bool>) {
        let Some(tab) = self.tabs.active().copied() else {
            return;
        };
        let zoom = direction.map_or(100, |zoom_in| zoom_step(tab.zoom, zoom_in));
        match self
            .system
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
        if active || tab.asleep || !self.system.can_sleep(tab.engine_tab) {
            return false;
        }
        let Some(info) = self.system.tab_info(tab.engine_tab) else {
            return false;
        };
        // Pages still loading, or with no address yet, stay open.
        if is_loading(info.load) {
            return false;
        }
        let Some(url) = info.url.as_deref().and_then(|url| Url::parse(url).ok()) else {
            return false;
        };
        if let Err(error) = self.system.close_tab(tab.engine_tab) {
            log::warn!("putting tab {id} to sleep: {error}");
            return false;
        }
        log::info!("tab {id} ({url}) was idle; closed it to save memory");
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
        if slept && let Some(tab) = self.tabs.active().copied() {
            // Keep the engine showing the tab the browser shows.
            let _ = self.system.activate(tab.engine_tab);
        }
    }

    /// Writes the browser's total memory (this process and its WebView2 processes) to
    /// the log, so a long session can be checked afterwards.
    fn log_memory(&self) {
        match platform::snapshot_process_tree() {
            Ok(snapshot) => log::info!(
                "Memory: {} private, {} working set, {} processes, {} tabs ({} asleep)",
                platform::mib(snapshot.total_private_bytes),
                platform::mib(snapshot.total_working_set_bytes),
                snapshot.processes.len(),
                self.tabs.iter().count(),
                self.asleep.len(),
            ),
            Err(error) => log::debug!("measuring memory: {error}"),
        }
    }

    fn open_new_tab(&mut self, url: Option<Url>) {
        let (url, focus) = match url {
            Some(url) => (url, Focus::Page),
            None => (ui::new_tab_url(), Focus::EmptyAddress),
        };
        self.set_fullscreen(false);
        match self.system.open_tab(&url) {
            Ok(engine_tab) => {
                self.tabs.add(engine_tab, false);
                self.show_active(focus);
            }
            Err(error) => log::error!("opening {url}: {error}"),
        }
    }

    /// Closes a tab. Returns false when it was the last one, so the window should close.
    fn close_tab(&mut self, id: u64) -> bool {
        let Some(tab) = self.tabs.remove(id) else {
            return true;
        };
        if tab.asleep {
            self.asleep.remove(&id);
        } else if let Err(error) = self.system.close_tab(tab.engine_tab) {
            log::warn!("closing tab {id}: {error}");
        }
        if self.tabs.is_empty() {
            return false;
        }
        self.set_fullscreen(false);
        self.show_active(Focus::Page);
        true
    }

    fn navigate(&mut self, text: &str) {
        let url = address::parse(text);
        let Some(tab) = self.tabs.active().copied() else {
            self.open_new_tab(Some(url));
            return;
        };
        if let Err(error) = self.system.navigate(tab.engine_tab, &url) {
            log::error!("loading {url}: {error}");
        }
        self.focus_page();
    }

    fn activate(&mut self, id: u64) {
        if self.tabs.set_active(id) {
            self.set_fullscreen(false);
            self.show_active(Focus::Page);
        }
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
            C::Activate { id } => self.activate(id),
            C::ActivateIndex { index } => {
                let id = if index >= 8 {
                    self.tabs.last()
                } else {
                    self.tabs.at(index)
                };
                if let Some(id) = id {
                    self.activate(id);
                }
            }
            C::NextTab | C::PrevTab => {
                let step = if command == C::NextTab { 1 } else { -1 };
                if let Some(id) = self.tabs.neighbour(step) {
                    self.activate(id);
                }
            }
            C::Back | C::Forward | C::Reload => {
                if let Some(tab) = active {
                    let result = match command {
                        C::Back => self.system.go_back(tab.engine_tab),
                        C::Forward => self.system.go_forward(tab.engine_tab),
                        _ => self.system.reload(tab.engine_tab),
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
                None => self.system.tab_info(tab.engine_tab).unwrap_or_default(),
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
            views.push(ui::TabView {
                id: tab.id,
                title,
                loading: is_loading(info.load),
                active: is_active,
                crashed: info.crashed.is_some(),
                favicon: info.favicon.clone(),
                asleep: tab.asleep,
            });
            if is_active {
                active_info = Some((tab, info));
            }
        }
        let (active_id, zoom) = match &active_info {
            Some((tab, _)) => (tab.id, u32::from(tab.zoom)),
            None => (0, 100),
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
            active_id,
            zoom,
        };
        // Nothing to draw while the interface is hidden; it gets the state when it's back.
        if !self.fullscreen && self.shown.as_ref() != Some(&state) {
            self.chrome.run_script(&state.script());
            self.shown = Some(state);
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

fn is_loading(load: Option<LoadState>) -> bool {
    matches!(load, Some(LoadState::Started | LoadState::HeadParsed))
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

        // The interface first: it starts the WebView2 browser process the tabs share.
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

        // SAFETY: the main window outlives the engine: `Running` drops the engine first.
        let mut system = unsafe { SystemEngine::new(parent, page, self.waker(), &chrome) }
            .map_err(|e| anyhow!("starting the system webview: {e}"))?;

        let filter = Rc::new(RefCell::new(content_filter::Filter::load()));
        system.set_filter_hooks(filter_hooks(&filter));

        let now = Instant::now();
        let mut running = Running {
            filter,
            system,
            chrome,
            main,
            commands,
            tabs: Tabs::default(),
            shown: None,
            shown_title: String::new(),
            modifiers: ModifiersState::empty(),
            asleep: HashMap::new(),
            sleep_after: sleep_after(),
            next_tidy: now + TIDY_EVERY,
            next_memory_log: now + Duration::from_secs(30),
            occluded: false,
            fullscreen: false,
        };
        running.relayout();
        running.open_new_tab(self.start.take());
        running.sync_interface();
        self.running = Some(running);
        Ok(())
    }

    /// Runs queued interface commands, lets the engine work and refreshes the interface.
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
        if now >= running.next_tidy {
            running.next_tidy = now + TIDY_EVERY;
            running.tidy();
            running.sync_interface();
        }
        if now >= running.next_memory_log {
            running.next_memory_log = now + MEMORY_LOG_EVERY;
            running.log_memory();
        }
        running.filter.borrow_mut().update();
        let wake = running.next_tidy.min(running.next_memory_log);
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
            WindowEvent::CloseRequested => {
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
                running.system.set_visible(!occluded);
            }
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

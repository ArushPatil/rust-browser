//! The window, the interface, the two engines and the event loop.
//!
//! Layout: the interface webview (tab strip and toolbar) across the top; below it, the page
//! area. Servo draws into a borderless child window covering the page area; system webview
//! tabs are child views covering the same area. Only the active tab's engine is visible,
//! so the two never overlap.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::str::FromStr;
use std::sync::{Arc, Mutex};

use anyhow::{Result, anyhow};
use engine_api::{
    Bounds, Engine, EngineEvent, EngineKind, InputEvent, LoadState, MouseButton, Theme, Url,
};
use engine_servo::ServoEngine;
use engine_system::{ChromeView, SystemEngine};
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use winit::event::{ElementState, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoopProxy};
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::raw_window_handle::{HasDisplayHandle, HasWindowHandle};
use winit::window::{CursorIcon, Window, WindowId};

use crate::rules::EngineRules;
use crate::tabs::Tabs;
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
    Address,
}

struct Running {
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
        self.hand_off_listed_sites();
    }

    /// Servo tabs that reached a site on the list (by a link, say) move to the system
    /// webview, unless someone chose Servo for that tab by hand.
    fn hand_off_listed_sites(&mut self) {
        let moves: Vec<(u64, Url)> = self
            .tabs
            .iter()
            .filter(|tab| tab.engine == EngineKind::Servo && !tab.engine_chosen)
            .filter_map(|tab| {
                let info = self.servo.tab_info(tab.engine_tab)?;
                let url = Url::parse(info.url.as_deref()?).ok()?;
                self.rules.wants_system(&url).then_some((tab.id, url))
            })
            .collect();
        for (id, url) in moves {
            log::info!("{url} is on the system webview list; moving the tab");
            self.move_tab(id, EngineKind::System, &url);
        }
    }

    /// Reopens a tab in another engine at `url`, keeping its place in the tab strip.
    fn move_tab(&mut self, id: u64, to: EngineKind, url: &Url) {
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
        if let Err(error) = self.engine(tab.engine).close_tab(tab.engine_tab) {
            log::warn!("closing the old {} tab: {error}", tab.engine);
        }
        if let Some(tab) = self.tabs.get_mut(id) {
            tab.engine = to;
            tab.engine_tab = new_engine_tab;
        }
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
        let Some(tab) = self.tabs.active().copied() else {
            return;
        };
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
            Focus::Address => {
                self.chrome.focus();
                self.chrome
                    .run_script("window.ui && window.ui.focusAddress();");
            }
            Focus::Page => self.focus_page(),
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
            None => (ui::new_tab_url(), Focus::Address),
        };
        let kind = self.rules.engine_for(&url);
        match self.engine(kind).open_tab(&url) {
            Ok(engine_tab) => {
                self.tabs.add(kind, engine_tab, false);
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
        if let Err(error) = self.engine(tab.engine).close_tab(tab.engine_tab) {
            log::warn!("closing tab {id}: {error}");
        }
        if self.tabs.is_empty() {
            return false;
        }
        self.show_active(Focus::Page);
        true
    }

    fn navigate(&mut self, text: &str) {
        let url = address::parse(text);
        let wanted = self.rules.engine_for(&url);
        let Some(tab) = self.tabs.active().copied() else {
            self.open_new_tab(Some(url));
            return;
        };
        if let Some(tab) = self.tabs.get_mut(tab.id) {
            // Typing an address hands the choice of engine back to the site list.
            tab.engine_chosen = false;
        }
        if tab.engine == wanted {
            if let Err(error) = self.engine(tab.engine).navigate(tab.engine_tab, &url) {
                log::error!("loading {url}: {error}");
            }
            self.focus_page();
        } else {
            self.move_tab(tab.id, wanted, &url);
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
        if let Some(tab) = self.tabs.get_mut(tab.id) {
            tab.engine_chosen = true;
        }
        self.move_tab(tab.id, to, &url);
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
        }
        true
    }

    /// Sends the interface the current state if it changed, and updates the window title.
    fn sync_interface(&mut self) {
        let active = self.tabs.active().copied();
        let mut views = Vec::new();
        let mut active_info = None;
        for tab in self.tabs.iter().copied().collect::<Vec<_>>() {
            let info = self
                .engine(tab.engine)
                .tab_info(tab.engine_tab)
                .unwrap_or_default();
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
            });
            if is_active {
                active_info = Some((tab.engine, info));
            }
        }
        let (engine, info) = active_info.unwrap_or((EngineKind::Servo, Default::default()));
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
    fn shortcut(&mut self, key: &Key) -> Option<ui::Command> {
        use ui::Command as C;
        let ctrl = self.modifiers.control_key() || self.modifiers.super_key();
        let alt = self.modifiers.alt_key();
        let shift = self.modifiers.shift_key();
        Some(match key {
            Key::Named(NamedKey::F5) => C::Reload,
            Key::Named(NamedKey::Tab) if ctrl => {
                if shift {
                    C::PrevTab
                } else {
                    C::NextTab
                }
            }
            Key::Named(NamedKey::ArrowLeft) if alt => C::Back,
            Key::Named(NamedKey::ArrowRight) if alt => C::Forward,
            Key::Named(NamedKey::BrowserBack) => C::Back,
            Key::Named(NamedKey::BrowserForward) => C::Forward,
            Key::Character(c) if ctrl => match c.to_ascii_lowercase().as_str() {
                "t" => C::NewTab,
                "w" => C::CloseTab { id: None },
                "r" => C::Reload,
                "l" => {
                    self.chrome.focus();
                    self.chrome
                        .run_script("window.ui && window.ui.focusAddress();");
                    return None;
                }
                digit if digit.len() == 1 && ("1"..="9").contains(&digit) => C::ActivateIndex {
                    index: digit.parse::<usize>().unwrap_or(1) - 1,
                },
                _ => return None,
            },
            _ => return None,
        })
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
        let system = unsafe { SystemEngine::new(parent, page, self.waker()) }
            .map_err(|e| anyhow!("starting the system webview: {e}"))?;

        let mut running = Running {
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

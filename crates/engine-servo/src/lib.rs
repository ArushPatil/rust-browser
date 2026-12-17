//! Servo behind the [`engine_api::Engine`] trait.
//!
//! Servo draws with OpenGL into one native window that the shell gives us (in the spike,
//! a child window covering the Servo half of the main window). Every tab is a Servo
//! `WebView` on the same rendering context; only the active one is shown.
//!
//! Servo is pinned to 0.9.0. Before changing anything here, read the pinned source in
//! `~/.cargo/registry/src/*/servo-0.9.0/` (`webview.rs`, `webview_delegate.rs`,
//! `examples/winit_minimal.rs`) instead of guessing the API.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use dpi::PhysicalSize;
use engine_api::{
    Bounds, Engine, EngineError, EngineEvent, EngineKind, InputEvent, LoadState, MouseButton,
    ScriptCallback, TabId, TabIdAllocator, TabInfo, TabOrder, Theme, Url,
};
use euclid::Scale;
use raw_window_handle::{DisplayHandle, WindowHandle};
use servo::{
    CreateNewWebViewRequest, Cursor, DevicePoint, EventLoopWaker, JSValue, LoadStatus,
    MouseButtonAction, MouseButtonEvent, MouseLeftViewportEvent, MouseMoveEvent, RenderingContext,
    Servo, ServoBuilder, Theme as ServoTheme, WebView, WebViewBuilder, WebViewDelegate, WebViewId,
    WheelDelta, WheelEvent, WheelMode, WindowRenderingContext,
};

pub use servo::RgbaImage;

/// Installs the TLS crypto provider Servo's networking expects. Call once at startup,
/// before creating a [`ServoEngine`].
pub fn install_crypto_provider() {
    // Ignoring the error is fine: it only means a provider was already installed.
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
}

/// Wakes the shell's event loop from any thread. Servo calls it when it has work to do;
/// the shell must then call [`Engine::pump`] on the UI thread.
pub type Waker = Arc<dyn Fn() + Send + Sync>;

/// Asks the shell to redraw the Servo area. Called on the UI thread.
pub type RedrawRequest = Rc<dyn Fn()>;

#[derive(Clone)]
struct ServoWaker(Waker);

impl EventLoopWaker for ServoWaker {
    fn clone_box(&self) -> Box<dyn EventLoopWaker> {
        Box::new(self.clone())
    }

    fn wake(&self) {
        (self.0)();
    }
}

/// State the Servo delegate writes and the engine reads.
#[derive(Default)]
struct Shared {
    tab_of: RefCell<HashMap<WebViewId, TabId>>,
    info: RefCell<HashMap<TabId, TabInfo>>,
    frame_ready: Cell<bool>,
    theme: Cell<Theme>,
    scale: Cell<f32>,
    /// Webviews that pages opened, waiting for the engine to make them tabs.
    opened_by_page: RefCell<Vec<WebView>>,
    /// Webviews that pages closed with `window.close()`.
    closed_by_page: RefCell<Vec<WebViewId>>,
    /// The mouse cursor the page asked for, as a CSS name, until the shell takes it.
    cursor: Cell<Option<&'static str>>,
}

/// The CSS name of a Servo cursor, which is also what winit's `CursorIcon` parses.
fn css_cursor(cursor: Cursor) -> &'static str {
    match cursor {
        Cursor::None => "none",
        Cursor::Default => "default",
        Cursor::Pointer => "pointer",
        Cursor::ContextMenu => "context-menu",
        Cursor::Help => "help",
        Cursor::Progress => "progress",
        Cursor::Wait => "wait",
        Cursor::Cell => "cell",
        Cursor::Crosshair => "crosshair",
        Cursor::Text => "text",
        Cursor::VerticalText => "vertical-text",
        Cursor::Alias => "alias",
        Cursor::Copy => "copy",
        Cursor::Move => "move",
        Cursor::NoDrop => "no-drop",
        Cursor::NotAllowed => "not-allowed",
        Cursor::Grab => "grab",
        Cursor::Grabbing => "grabbing",
        Cursor::EResize => "e-resize",
        Cursor::NResize => "n-resize",
        Cursor::NeResize => "ne-resize",
        Cursor::NwResize => "nw-resize",
        Cursor::SResize => "s-resize",
        Cursor::SeResize => "se-resize",
        Cursor::SwResize => "sw-resize",
        Cursor::WResize => "w-resize",
        Cursor::EwResize => "ew-resize",
        Cursor::NsResize => "ns-resize",
        Cursor::NeswResize => "nesw-resize",
        Cursor::NwseResize => "nwse-resize",
        Cursor::ColResize => "col-resize",
        Cursor::RowResize => "row-resize",
        Cursor::AllScroll => "all-scroll",
        Cursor::ZoomIn => "zoom-in",
        Cursor::ZoomOut => "zoom-out",
    }
}

fn servo_theme(theme: Theme) -> ServoTheme {
    match theme {
        Theme::Light => ServoTheme::Light,
        Theme::Dark => ServoTheme::Dark,
    }
}

/// How far one mouse wheel notch scrolls, in CSS pixels. winit reports a notch as one
/// "line"; Edge and Chrome scroll 100 px per notch at Windows' default settings, so the two
/// engines feel the same.
const PIXELS_PER_NOTCH: f64 = 100.0;

/// How quickly a smooth scroll catches up: the remaining distance shrinks by about 63%
/// every `SCROLL_TIME_CONSTANT`, so a notch settles in roughly 150 ms, like Edge.
const SCROLL_TIME_CONSTANT: Duration = Duration::from_millis(45);

/// Servo 0.9 has no smooth scrolling: a wheel event scrolls the page in one jump. Mouse
/// wheels send coarse notches, so we spread each notch over a few frames ourselves.
/// Touchpads already send fine-grained pixel deltas and pass straight through.
#[derive(Debug, Default)]
struct SmoothScroll {
    remaining_x: f64,
    remaining_y: f64,
    point: (f32, f32),
    last_tick: Option<Instant>,
}

impl SmoothScroll {
    fn add(&mut self, dx: f64, dy: f64, point: (f32, f32)) {
        // A scroll in the other direction cancels what is left of the previous one.
        if dy.signum() != self.remaining_y.signum() && self.remaining_y != 0.0 {
            self.remaining_y = 0.0;
        }
        if dx.signum() != self.remaining_x.signum() && self.remaining_x != 0.0 {
            self.remaining_x = 0.0;
        }
        self.remaining_x += dx;
        self.remaining_y += dy;
        self.point = point;
        if self.last_tick.is_none() {
            self.last_tick = Some(Instant::now());
        }
    }

    fn active(&self) -> bool {
        self.remaining_x != 0.0 || self.remaining_y != 0.0
    }

    /// The part of the remaining distance to scroll this frame.
    fn tick(&mut self, now: Instant) -> Option<(f64, f64)> {
        if !self.active() {
            self.last_tick = None;
            return None;
        }
        let elapsed = now - self.last_tick.unwrap_or(now);
        self.last_tick = Some(now);
        let share = 1.0 - (-elapsed.as_secs_f64() / SCROLL_TIME_CONSTANT.as_secs_f64()).exp();
        let step = |remaining: &mut f64| {
            let mut part = *remaining * share;
            // Finish off the last pixel so the animation ends.
            if (*remaining - part).abs() < 0.5 {
                part = *remaining;
            }
            *remaining -= part;
            part
        };
        let dx = step(&mut self.remaining_x);
        let dy = step(&mut self.remaining_y);
        (dx != 0.0 || dy != 0.0).then_some((dx, dy))
    }
}

struct Delegate {
    shared: Rc<Shared>,
    redraw: RedrawRequest,
    rendering_context: Rc<WindowRenderingContext>,
}

impl Delegate {
    fn update(&self, webview: &WebView, change: impl FnOnce(&mut TabInfo)) {
        let Some(tab) = self.shared.tab_of.borrow().get(&webview.id()).copied() else {
            return;
        };
        if let Some(info) = self.shared.info.borrow_mut().get_mut(&tab) {
            change(info);
        }
    }
}

impl WebViewDelegate for Delegate {
    fn notify_new_frame_ready(&self, _webview: WebView) {
        self.shared.frame_ready.set(true);
        (self.redraw)();
    }

    fn notify_load_status_changed(&self, webview: WebView, status: LoadStatus) {
        if status == LoadStatus::Started {
            // Each new document asks for the theme again, so resend it on every load.
            webview.notify_theme_change(servo_theme(self.shared.theme.get()));
        }
        let load = match status {
            LoadStatus::Started => LoadState::Started,
            LoadStatus::HeadParsed => LoadState::HeadParsed,
            LoadStatus::Complete => LoadState::Complete,
            LoadStatus::Stopped => LoadState::Stopped,
        };
        self.update(&webview, |info| info.load = Some(load));
    }

    fn notify_page_title_changed(&self, webview: WebView, title: Option<String>) {
        self.update(&webview, |info| info.title = title);
    }

    fn notify_url_changed(&self, webview: WebView, url: Url) {
        self.update(&webview, |info| info.url = Some(url.to_string()));
    }

    fn notify_crashed(&self, webview: WebView, reason: String, _backtrace: Option<String>) {
        log::error!("Servo content crashed: {reason}");
        self.update(&webview, |info| info.crashed = Some(reason));
    }

    fn notify_cursor_changed(&self, _webview: WebView, cursor: Cursor) {
        self.shared.cursor.set(Some(css_cursor(cursor)));
    }

    fn request_create_new(&self, parent: WebView, request: CreateNewWebViewRequest) {
        // A link with target=_blank or window.open: the page gets a new tab. The engine
        // adopts it in `pump`, because only the engine can hand out tab ids.
        let webview = request
            .builder(self.rendering_context.clone())
            .hidpi_scale_factor(Scale::new(self.shared.scale.get()))
            .delegate(parent.delegate())
            .build();
        self.shared.opened_by_page.borrow_mut().push(webview);
    }

    fn notify_closed(&self, webview: WebView) {
        self.shared.closed_by_page.borrow_mut().push(webview.id());
    }
}

/// The Servo engine. Lives on the UI thread.
pub struct ServoEngine {
    servo: Servo,
    rendering_context: Rc<WindowRenderingContext>,
    delegate: Rc<Delegate>,
    scale: f32,
    size: PhysicalSize<u32>,
    visible: bool,
    ids: TabIdAllocator,
    order: TabOrder,
    webviews: HashMap<TabId, WebView>,
    scroll: SmoothScroll,
    events: Vec<EngineEvent>,
}

impl ServoEngine {
    /// Creates Servo drawing into the native window behind `window`.
    ///
    /// `width` and `height` are the window's client size in physical pixels and `scale` its
    /// DPI scale factor. `waker` is called from Servo's threads; `redraw` on the UI thread.
    pub fn new(
        display: DisplayHandle<'_>,
        window: WindowHandle<'_>,
        width: u32,
        height: u32,
        scale: f32,
        waker: Waker,
        redraw: RedrawRequest,
    ) -> Result<Self, EngineError> {
        let size = PhysicalSize::new(width.max(1), height.max(1));
        let rendering_context = WindowRenderingContext::new(display, window, size)
            .map_err(|error| EngineError::Backend(format!("OpenGL surface: {error:?}")))?;
        rendering_context
            .make_current()
            .map_err(|error| EngineError::Backend(format!("make_current: {error:?}")))?;

        let servo = ServoBuilder::default()
            .event_loop_waker(Box::new(ServoWaker(waker)))
            .build();
        // Not calling `servo.setup_logging()`: it installs its own global logger and
        // panics if the shell already set one. The shell owns logging.

        let rendering_context = Rc::new(rendering_context);
        let shared = Rc::new(Shared::default());
        shared.scale.set(scale);
        Ok(Self {
            servo,
            rendering_context: rendering_context.clone(),
            delegate: Rc::new(Delegate {
                shared,
                redraw,
                rendering_context,
            }),
            scale,
            size,
            visible: true,
            ids: TabIdAllocator::default(),
            order: TabOrder::default(),
            webviews: HashMap::new(),
            scroll: SmoothScroll::default(),
            events: Vec::new(),
        })
    }

    /// The mouse cursor the page asked for since the last call, as a CSS cursor name.
    pub fn take_cursor(&self) -> Option<&'static str> {
        self.delegate.shared.cursor.take()
    }

    /// Registers a webview as a new, active tab.
    fn add_tab(&mut self, webview: WebView, url: Option<String>) -> TabId {
        let tab = self.ids.allocate();
        webview.notify_theme_change(servo_theme(self.delegate.shared.theme.get()));
        self.delegate
            .shared
            .tab_of
            .borrow_mut()
            .insert(webview.id(), tab);
        self.delegate.shared.info.borrow_mut().insert(
            tab,
            TabInfo {
                url,
                ..TabInfo::default()
            },
        );
        self.webviews.insert(tab, webview);
        self.order.push_and_activate(tab);
        self.show_only(Some(tab));
        tab
    }

    /// Forgets a tab and drops its webview, which closes it in Servo.
    fn remove_tab(&mut self, tab: TabId) -> Result<(), EngineError> {
        let webview = self
            .webviews
            .remove(&tab)
            .ok_or(EngineError::NoSuchTab(tab))?;
        self.delegate
            .shared
            .tab_of
            .borrow_mut()
            .remove(&webview.id());
        self.delegate.shared.info.borrow_mut().remove(&tab);
        drop(webview);
        if let Some(next) = self.order.remove(tab) {
            self.show_only(Some(next));
        }
        Ok(())
    }

    /// Turns webviews that pages opened or closed into tab events.
    fn adopt_page_changes(&mut self) {
        let opened = std::mem::take(&mut *self.delegate.shared.opened_by_page.borrow_mut());
        for webview in opened {
            let url = webview.url().map(|url| url.to_string());
            let tab = self.add_tab(webview, url);
            self.events.push(EngineEvent::TabOpenedByPage(tab));
        }
        let closed = std::mem::take(&mut *self.delegate.shared.closed_by_page.borrow_mut());
        for id in closed {
            let tab = self.delegate.shared.tab_of.borrow().get(&id).copied();
            if let Some(tab) = tab
                && self.remove_tab(tab).is_ok()
            {
                self.events.push(EngineEvent::TabClosedByPage(tab));
            }
        }
    }

    /// The window's DPI scale factor changed.
    pub fn set_scale_factor(&mut self, scale: f32) {
        self.scale = scale;
        self.delegate.shared.scale.set(scale);
        for webview in self.webviews.values() {
            webview.set_hidpi_scale_factor(Scale::new(scale));
        }
    }

    /// Takes a screenshot of a tab once it has finished loading and rendering.
    pub fn screenshot(
        &self,
        tab: TabId,
        done: Box<dyn FnOnce(Result<RgbaImage, String>)>,
    ) -> Result<(), EngineError> {
        let webview = self.webview(tab)?;
        webview.take_screenshot(None, move |result| {
            done(result.map_err(|error| format!("{error:?}")))
        });
        Ok(())
    }

    fn webview(&self, tab: TabId) -> Result<&WebView, EngineError> {
        self.webviews.get(&tab).ok_or(EngineError::NoSuchTab(tab))
    }

    fn show_only(&self, tab: Option<TabId>) {
        for (id, webview) in &self.webviews {
            if self.visible && Some(*id) == tab {
                webview.show();
                webview.set_focused(true);
            } else {
                webview.hide();
                webview.set_focused(false);
            }
        }
        (self.delegate.redraw)();
    }

    fn active_webview(&self) -> Option<&WebView> {
        self.order.active().and_then(|tab| self.webviews.get(&tab))
    }

    fn send_wheel(&self, dx: f64, dy: f64, point: (f32, f32)) {
        let Some(webview) = self.active_webview() else {
            return;
        };
        webview.notify_input_event(servo::InputEvent::Wheel(WheelEvent::new(
            WheelDelta {
                x: dx,
                y: dy,
                z: 0.0,
                mode: WheelMode::DeltaPixel,
            },
            DevicePoint::new(point.0, point.1).into(),
            servo::Modifiers::empty(),
        )));
    }

    /// Sends this frame's share of any smooth scroll, and asks for another frame if more
    /// is left.
    fn advance_scroll(&mut self) {
        if let Some((dx, dy)) = self.scroll.tick(Instant::now()) {
            self.send_wheel(dx, dy, self.scroll.point);
        }
        if self.scroll.active() {
            (self.delegate.redraw)();
        }
    }
}

fn js_to_string(value: JSValue) -> String {
    match value {
        JSValue::String(text) => text,
        other => serde_json::to_string(&other).unwrap_or_else(|_| format!("{other:?}")),
    }
}

impl Engine for ServoEngine {
    fn kind(&self) -> EngineKind {
        EngineKind::Servo
    }

    fn open_tab(&mut self, url: &Url) -> Result<TabId, EngineError> {
        let webview = WebViewBuilder::new(&self.servo, self.rendering_context.clone())
            .url(url.clone())
            .hidpi_scale_factor(Scale::new(self.scale))
            .delegate(self.delegate.clone())
            .build();
        Ok(self.add_tab(webview, Some(url.to_string())))
    }

    fn close_tab(&mut self, tab: TabId) -> Result<(), EngineError> {
        // Dropping the last handle to a WebView closes it in Servo and frees its pipeline.
        self.remove_tab(tab)?;
        self.servo.spin_event_loop();
        Ok(())
    }

    fn navigate(&mut self, tab: TabId, url: &Url) -> Result<(), EngineError> {
        self.webview(tab)?.load(url.clone());
        Ok(())
    }

    fn reload(&mut self, tab: TabId) -> Result<(), EngineError> {
        self.webview(tab)?.reload();
        Ok(())
    }

    fn go_back(&mut self, tab: TabId) -> Result<(), EngineError> {
        let webview = self.webview(tab)?;
        if webview.can_go_back() {
            webview.go_back(1);
        }
        Ok(())
    }

    fn go_forward(&mut self, tab: TabId) -> Result<(), EngineError> {
        let webview = self.webview(tab)?;
        if webview.can_go_forward() {
            webview.go_forward(1);
        }
        Ok(())
    }

    fn focus(&mut self) {
        if let Some(webview) = self.active_webview() {
            webview.set_focused(true);
        }
    }

    fn take_events(&mut self) -> Vec<EngineEvent> {
        std::mem::take(&mut self.events)
    }

    fn activate(&mut self, tab: TabId) -> Result<(), EngineError> {
        if !self.order.set_active(tab) {
            return Err(EngineError::NoSuchTab(tab));
        }
        self.show_only(Some(tab));
        Ok(())
    }

    fn active_tab(&self) -> Option<TabId> {
        self.order.active()
    }

    fn tabs(&self) -> Vec<TabId> {
        self.order.tabs()
    }

    fn tab_info(&self, tab: TabId) -> Option<TabInfo> {
        let mut info = self.delegate.shared.info.borrow().get(&tab).cloned()?;
        if let Some(webview) = self.webviews.get(&tab) {
            // Prefer Servo's live values; the delegate copy covers crashes.
            if let Some(url) = webview.url() {
                info.url = Some(url.to_string());
            }
            if let Some(title) = webview.page_title() {
                info.title = Some(title);
            }
            info.can_go_back = webview.can_go_back();
            info.can_go_forward = webview.can_go_forward();
        }
        Some(info)
    }

    fn set_bounds(&mut self, bounds: Bounds) {
        let size = PhysicalSize::new(bounds.width.max(1), bounds.height.max(1));
        if size == self.size {
            return;
        }
        self.size = size;
        // All webviews share the rendering context, so resizing one resizes them all.
        if let Some(webview) = self.webviews.values().next() {
            webview.resize(size);
        } else {
            self.rendering_context.resize(size);
        }
    }

    fn set_visible(&mut self, visible: bool) {
        self.visible = visible;
        self.show_only(self.order.active());
    }

    fn evaluate_script(
        &mut self,
        tab: TabId,
        script: &str,
        done: ScriptCallback,
    ) -> Result<(), EngineError> {
        self.webview(tab)?
            .evaluate_javascript(script, move |result| {
                done(
                    result
                        .map(js_to_string)
                        .map_err(|error| EngineError::Backend(format!("{error:?}"))),
                )
            });
        Ok(())
    }

    fn set_theme(&mut self, theme: Theme) {
        self.delegate.shared.theme.set(theme);
        for webview in self.webviews.values() {
            webview.notify_theme_change(servo_theme(theme));
        }
    }

    fn handle_input(&mut self, event: InputEvent) {
        if let InputEvent::Wheel {
            dx,
            dy,
            lines,
            x,
            y,
        } = event
        {
            if lines {
                let notch = PIXELS_PER_NOTCH * f64::from(self.scale);
                self.scroll.add(dx * notch, dy * notch, (x, y));
                self.advance_scroll();
            } else {
                self.send_wheel(dx, dy, (x, y));
            }
            return;
        }
        let Some(webview) = self.active_webview() else {
            return;
        };
        let point = |x: f32, y: f32| DevicePoint::new(x, y).into();
        let event = match event {
            InputEvent::MouseMove { x, y } => {
                servo::InputEvent::MouseMove(MouseMoveEvent::new(point(x, y)))
            }
            InputEvent::MouseButton {
                button,
                pressed,
                x,
                y,
            } => {
                let action = if pressed {
                    MouseButtonAction::Down
                } else {
                    MouseButtonAction::Up
                };
                let button = match button {
                    MouseButton::Primary => servo::MouseButton::Primary,
                    MouseButton::Middle => servo::MouseButton::Auxiliary,
                    MouseButton::Secondary => servo::MouseButton::Secondary,
                    MouseButton::Back => servo::MouseButton::Back,
                    MouseButton::Forward => servo::MouseButton::Forward,
                };
                servo::InputEvent::MouseButton(MouseButtonEvent::new(action, button, point(x, y)))
            }
            InputEvent::MouseLeft => {
                servo::InputEvent::MouseLeftViewport(MouseLeftViewportEvent::default())
            }
            InputEvent::Wheel { .. } => return,
            InputEvent::Keyboard(event) => {
                servo::InputEvent::Keyboard(servo::KeyboardEvent::new(event))
            }
        };
        webview.notify_input_event(event);
    }

    fn pump(&mut self) {
        self.servo.spin_event_loop();
        self.adopt_page_changes();
    }

    fn paint(&mut self) {
        if !self.visible {
            return;
        }
        // Redraws arrive about once per display frame, which is the pace a smooth scroll
        // should move at.
        self.advance_scroll();
        let Some(webview) = self.active_webview() else {
            return;
        };
        let _ = self.rendering_context.make_current();
        self.delegate.shared.frame_ready.set(false);
        webview.paint();
        self.rendering_context.present();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smooth_scroll_covers_the_whole_distance_and_stops() {
        let mut scroll = SmoothScroll::default();
        scroll.add(0.0, 100.0, (0.0, 0.0));
        let start = scroll.last_tick.unwrap();
        let mut total = 0.0;
        let mut frames = 0;
        let mut now = start;
        while let Some((_, dy)) = {
            now += Duration::from_millis(16);
            scroll.tick(now)
        } {
            assert!(dy > 0.0);
            total += dy;
            frames += 1;
            assert!(frames < 100, "never settled");
        }
        assert!((total - 100.0).abs() < 1e-9);
        assert!((5..=30).contains(&frames), "took {frames} frames");
        assert!(!scroll.active());
    }

    #[test]
    fn scrolling_back_cancels_the_rest_of_the_old_scroll() {
        let mut scroll = SmoothScroll::default();
        scroll.add(0.0, 100.0, (0.0, 0.0));
        scroll.add(0.0, -30.0, (0.0, 0.0));
        assert_eq!(scroll.remaining_y, -30.0);
    }
}

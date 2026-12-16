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

use dpi::PhysicalSize;
use engine_api::{
    Bounds, Engine, EngineError, EngineKind, InputEvent, LoadState, MouseButton, ScriptCallback,
    TabId, TabIdAllocator, TabInfo, TabOrder, Url,
};
use euclid::Scale;
use raw_window_handle::{DisplayHandle, WindowHandle};
use servo::{
    DevicePoint, EventLoopWaker, JSValue, LoadStatus, MouseButtonAction, MouseButtonEvent,
    MouseLeftViewportEvent, MouseMoveEvent, RenderingContext, Servo, ServoBuilder, WebView,
    WebViewBuilder, WebViewDelegate, WebViewId, WheelDelta, WheelEvent, WheelMode,
    WindowRenderingContext,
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
}

struct Delegate {
    shared: Rc<Shared>,
    redraw: RedrawRequest,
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

        Ok(Self {
            servo,
            rendering_context: Rc::new(rendering_context),
            delegate: Rc::new(Delegate {
                shared: Rc::default(),
                redraw,
            }),
            scale,
            size,
            visible: true,
            ids: TabIdAllocator::default(),
            order: TabOrder::default(),
            webviews: HashMap::new(),
        })
    }

    /// The window's DPI scale factor changed.
    pub fn set_scale_factor(&mut self, scale: f32) {
        self.scale = scale;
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
        let tab = self.ids.allocate();
        let webview = WebViewBuilder::new(&self.servo, self.rendering_context.clone())
            .url(url.clone())
            .hidpi_scale_factor(Scale::new(self.scale))
            .delegate(self.delegate.clone())
            .build();
        self.delegate
            .shared
            .tab_of
            .borrow_mut()
            .insert(webview.id(), tab);
        self.delegate.shared.info.borrow_mut().insert(
            tab,
            TabInfo {
                url: Some(url.to_string()),
                ..TabInfo::default()
            },
        );
        self.webviews.insert(tab, webview);
        self.order.push_and_activate(tab);
        self.show_only(Some(tab));
        Ok(tab)
    }

    fn close_tab(&mut self, tab: TabId) -> Result<(), EngineError> {
        // Dropping the last handle to a WebView closes it in Servo and frees its pipeline.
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

    fn handle_input(&mut self, event: InputEvent) {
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
            InputEvent::Wheel {
                dx,
                dy,
                lines,
                x,
                y,
            } => servo::InputEvent::Wheel(WheelEvent::new(
                WheelDelta {
                    x: dx,
                    y: dy,
                    z: 0.0,
                    mode: if lines {
                        WheelMode::DeltaLine
                    } else {
                        WheelMode::DeltaPixel
                    },
                },
                point(x, y),
                servo::Modifiers::empty(),
            )),
            InputEvent::Keyboard(event) => {
                servo::InputEvent::Keyboard(servo::KeyboardEvent::new(event))
            }
        };
        webview.notify_input_event(event);
    }

    fn pump(&mut self) {
        self.servo.spin_event_loop();
    }

    fn paint(&mut self) {
        if !self.visible {
            return;
        }
        let Some(webview) = self.active_webview() else {
            return;
        };
        let _ = self.rendering_context.make_current();
        self.delegate.shared.frame_ready.set(false);
        webview.paint();
        self.rendering_context.present();
    }
}

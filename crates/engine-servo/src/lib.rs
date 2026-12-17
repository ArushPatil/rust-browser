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
    ConsoleLogLevel, CreateNewWebViewRequest, Cursor, DevicePoint, EventLoopWaker, JSValue,
    LoadStatus, MouseButtonAction, MouseButtonEvent, MouseLeftViewportEvent, MouseMoveEvent,
    Preferences, RenderingContext, Servo, ServoBuilder, Theme as ServoTheme, WebResourceLoad,
    WebResourceResponse, WebView, WebViewBuilder, WebViewDelegate, WebViewId, WheelDelta,
    WheelEvent, WheelMode, WindowRenderingContext,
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
    /// The webview on screen, if Servo's area is visible.
    shown: Cell<Option<WebViewId>>,
    theme: Cell<Theme>,
    scale: Cell<f32>,
    /// Webviews that pages opened, waiting for the engine to make them tabs.
    opened_by_page: RefCell<Vec<WebView>>,
    /// Webviews that pages closed with `window.close()`.
    closed_by_page: RefCell<Vec<WebViewId>>,
    /// The mouse cursor the page asked for, as a CSS name, until the shell takes it.
    cursor: Cell<Option<&'static str>>,
    /// When each webview's current load started, for the load log lines.
    load_started: RefCell<HashMap<WebViewId, Instant>>,
    /// The ad blocker, once the shell hands it over.
    filter: RefCell<Option<Rc<RefCell<content_filter::Filter>>>>,
    /// Requests blocked during each webview's current load, for the load log line.
    blocked: RefCell<HashMap<WebViewId, u32>>,
    /// Ad-hiding scripts to run once Servo's own callbacks have returned. Running a script
    /// from inside a Servo callback (another script's result, above all) panics.
    scripts: RefCell<Vec<(WebView, String)>>,
    /// Pages to look for ad boxes on, with what to do with the classes and ids found.
    collects: RefCell<Vec<(WebView, CollectCallback)>>,
    /// A right-click menu or dropdown a page asked for, waiting for the shell to show it.
    menu: RefCell<Option<PageMenu>>,
}

/// One line of a [`PageMenu`].
#[derive(Clone, Debug, PartialEq)]
pub enum MenuEntry {
    /// Something to choose. `checked` marks a dropdown's current choice.
    Item {
        label: String,
        enabled: bool,
        checked: bool,
    },
    /// A heading that can't be chosen (a dropdown's option group).
    Heading(String),
    Separator,
}

enum MenuKind {
    Context(servo::ContextMenu, Vec<servo::ContextMenuAction>),
    Select(servo::SelectElement, Vec<usize>),
}

/// A menu a Servo page asked for: the right-click menu, or a `<select>` dropdown. The shell
/// shows `entries` as a native menu, then calls [`PageMenu::choose`] with the index of the
/// chosen item (counting only [`MenuEntry::Item`]s) or [`PageMenu::dismiss`]. Servo carries
/// out the choice itself: going back, copying a link, opening it in a new tab and so on.
pub struct PageMenu {
    pub entries: Vec<MenuEntry>,
    kind: MenuKind,
}

impl PageMenu {
    /// True for the right-click menu, where the shell may add items of its own.
    pub fn is_context_menu(&self) -> bool {
        matches!(self.kind, MenuKind::Context(..))
    }

    /// The link the menu was opened on, if any.
    pub fn link(&self) -> Option<String> {
        match &self.kind {
            MenuKind::Context(menu, _) => menu.element_info().link_url.as_ref().map(Url::to_string),
            MenuKind::Select(..) => None,
        }
    }

    /// Carries out the `index`th item.
    pub fn choose(self, index: usize) {
        match self.kind {
            MenuKind::Context(menu, actions) => match actions.get(index) {
                Some(action) => menu.select(*action),
                None => menu.dismiss(),
            },
            MenuKind::Select(mut select, ids) => {
                if let Some(id) = ids.get(index) {
                    select.select(vec![*id]);
                }
                select.submit();
            }
        }
    }

    /// Closes the menu without choosing anything.
    pub fn dismiss(self) {
        match self.kind {
            MenuKind::Context(menu, _) => menu.dismiss(),
            // Submitting the unchanged choice is how a dropdown is closed.
            MenuKind::Select(select, _) => select.submit(),
        }
    }

    fn id(&self) -> servo::EmbedderControlId {
        match &self.kind {
            MenuKind::Context(menu, _) => menu.id(),
            MenuKind::Select(select, _) => select.id(),
        }
    }

    fn from_context(menu: servo::ContextMenu) -> Self {
        use servo::{ContextMenuAction as A, ContextMenuItem};
        let mut entries = Vec::new();
        let mut actions = Vec::new();
        for item in menu.items() {
            match item {
                ContextMenuItem::Item {
                    label: _,
                    action,
                    enabled,
                } => {
                    let label = match action {
                        A::GoBack => "Back",
                        A::GoForward => "Forward",
                        A::Reload => "Reload",
                        A::CopyLink => "Copy link address",
                        A::OpenLinkInNewWebView => "Open link in new tab",
                        A::CopyImageLink => "Copy image address",
                        A::OpenImageInNewView => "Open image in new tab",
                        A::Cut => "Cut",
                        A::Copy => "Copy",
                        A::Paste => "Paste",
                        A::SelectAll => "Select all",
                    };
                    entries.push(MenuEntry::Item {
                        label: label.to_owned(),
                        enabled: *enabled,
                        checked: false,
                    });
                    actions.push(*action);
                }
                ContextMenuItem::Separator => {
                    // No separator first, last or twice in a row.
                    if entries
                        .last()
                        .is_some_and(|last| *last != MenuEntry::Separator)
                    {
                        entries.push(MenuEntry::Separator);
                    }
                }
            }
        }
        if entries.last() == Some(&MenuEntry::Separator) {
            entries.pop();
        }
        Self {
            entries,
            kind: MenuKind::Context(menu, actions),
        }
    }

    fn from_select(select: servo::SelectElement) -> Self {
        use servo::SelectElementOptionOrOptgroup as O;
        let chosen = select.selected_options();
        let mut entries = Vec::new();
        let mut ids = Vec::new();
        let mut add = |option: &servo::SelectElementOption, entries: &mut Vec<MenuEntry>| {
            entries.push(MenuEntry::Item {
                label: option.label.clone(),
                enabled: !option.is_disabled,
                checked: chosen.contains(&option.id),
            });
            ids.push(option.id);
        };
        for entry in select.options() {
            match entry {
                O::Option(option) => add(option, &mut entries),
                O::Optgroup { label, options } => {
                    entries.push(MenuEntry::Heading(label.clone()));
                    for option in options {
                        add(option, &mut entries);
                    }
                }
            }
        }
        Self {
            entries,
            kind: MenuKind::Select(select, ids),
        }
    }
}

type CollectCallback = Box<dyn FnOnce(Result<JSValue, servo::JavaScriptEvaluationError>)>;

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

impl Delegate {
    fn filter(&self) -> Option<Rc<RefCell<content_filter::Filter>>> {
        self.shared.filter.borrow().clone()
    }

    /// Hides the boxes this site's filter rules name, as early as the page allows.
    fn hide_site_ads(&self, webview: &WebView, url: &str) {
        let Some(filter) = self.filter() else {
            return;
        };
        let hide = filter.borrow().page_resources(url).hide;
        if let Some(script) = content_filter::style_script(&hide) {
            self.shared
                .scripts
                .borrow_mut()
                .push((webview.clone(), script));
        }
    }

    /// Looks at the classes and ids on the loaded page and hides the ones the generic rules
    /// mark as ads, so the page closes up around them.
    fn hide_generic_ads(&self, webview: &WebView, url: &str) {
        let Some(filter) = self.filter() else {
            return;
        };
        if !filter.borrow().is_ready() {
            return;
        }
        let page = webview.clone();
        let url = url.to_owned();
        let shared = self.shared.clone();
        let collect = move |result: Result<JSValue, _>| {
            let Ok(collected) = result.map(js_to_string) else {
                return;
            };
            let selectors = filter.borrow().class_id_selectors(&url, &collected);
            if let Some(script) = content_filter::style_script(&selectors) {
                log::debug!("Hiding {} ad boxes on {url}", selectors.len());
                shared.scripts.borrow_mut().push((page, script));
            }
        };
        // Deferred like the others; the collected names come back in a later callback.
        self.shared
            .collects
            .borrow_mut()
            .push((webview.clone(), Box::new(collect)));
    }
}

impl WebViewDelegate for Delegate {
    fn load_web_resource(&self, webview: WebView, load: WebResourceLoad) {
        let Some(filter) = self.filter() else {
            return;
        };
        let request = load.request();
        if request.is_for_main_frame {
            return;
        }
        let page = request
            .referrer_url
            .as_ref()
            .map(|url| url.to_string())
            .or_else(|| webview.url().map(|url| url.to_string()))
            .unwrap_or_default();
        let kind = content_filter::request_kind(&format!("{:?}", request.destination));
        let url = request.url.to_string();
        if filter.borrow().should_block(&url, &page, kind) {
            log::debug!("Blocked {kind} {url}");
            *self
                .shared
                .blocked
                .borrow_mut()
                .entry(webview.id())
                .or_default() += 1;
            let response = WebResourceResponse::new(request.url.clone().into_url());
            load.intercept(response).cancel();
        }
    }

    fn notify_new_frame_ready(&self, webview: WebView) {
        // Only the shown tab's frames need drawing. Background tabs still send some (Servo
        // throttles them, but not to zero), and redrawing the window for each of those
        // costs CPU for nothing.
        if self.shared.shown.get() != Some(webview.id()) {
            return;
        }
        self.shared.frame_ready.set(true);
        (self.redraw)();
    }

    fn notify_load_status_changed(&self, webview: WebView, status: LoadStatus) {
        let url = webview.url().map(|url| url.to_string()).unwrap_or_default();
        match status {
            LoadStatus::Started => {
                // Each new document asks for the theme again, so resend it on every load.
                webview.notify_theme_change(servo_theme(self.shared.theme.get()));
                let mut started = self.shared.load_started.borrow_mut();
                let recent = started
                    .get(&webview.id())
                    .is_some_and(|start| start.elapsed() < Duration::from_secs(2));
                if !recent {
                    // A link click or a page's own redirect, not the address bar.
                    started.insert(webview.id(), Instant::now());
                    self.shared.blocked.borrow_mut().remove(&webview.id());
                    log::info!("Navigation started: {url}");
                }
            }
            LoadStatus::Complete | LoadStatus::Stopped => {
                let took = self
                    .shared
                    .load_started
                    .borrow_mut()
                    .remove(&webview.id())
                    .map(|start| format!(" in {:.1} s", start.elapsed().as_secs_f32()))
                    .unwrap_or_default();
                let how = if status == LoadStatus::Complete {
                    "finished"
                } else {
                    "stopped"
                };
                let blocked = match self.shared.blocked.borrow().get(&webview.id()) {
                    Some(count) => format!(", {count} ad and tracker requests blocked"),
                    None => String::new(),
                };
                log::info!("Page {how}{took}{blocked}: {url}");
                if status == LoadStatus::Complete {
                    self.hide_generic_ads(&webview, &url);
                }
                // Draw the finished page now. Without this the window could keep showing the
                // half-loaded page until something else asked for a redraw.
                if self.shared.shown.get() == Some(webview.id()) {
                    self.shared.frame_ready.set(true);
                    (self.redraw)();
                }
            }
            LoadStatus::HeadParsed => self.hide_site_ads(&webview, &url),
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

    fn show_console_message(&self, _webview: WebView, level: ConsoleLogLevel, message: String) {
        // Pages' console output, for debugging: RUST_LOG=page_console=debug.
        log::debug!(target: "page_console", "{level:?}: {message}");
    }

    fn show_embedder_control(&self, _webview: WebView, control: servo::EmbedderControl) {
        let menu = match control {
            servo::EmbedderControl::ContextMenu(menu) => PageMenu::from_context(menu),
            servo::EmbedderControl::SelectElement(select) if !select.allow_select_multiple() => {
                PageMenu::from_select(select)
            }
            // Other controls (colour and file pickers, multi-selects, tooltips) aren't
            // drawn yet; dropping them answers Servo with "nothing chosen".
            _ => return,
        };
        if let Some(old) = self.shared.menu.borrow_mut().replace(menu) {
            old.dismiss();
        }
        (self.redraw)();
    }

    fn hide_embedder_control(&self, _webview: WebView, control: servo::EmbedderControlId) {
        let mut menu = self.shared.menu.borrow_mut();
        if menu.as_ref().is_some_and(|menu| menu.id() == control) {
            menu.take();
        }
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

    fn notify_favicon_changed(&self, webview: WebView) {
        let icon = webview.favicon().and_then(|image| favicon_data_url(&image));
        self.update(&webview, |info| info.favicon = icon);
    }
}

/// The largest favicon we keep, in pixels per side. The tab strip draws icons at 16 CSS
/// pixels, so 32 covers 200% displays.
const FAVICON_SIZE: u32 = 32;

/// Turns Servo's decoded favicon into a small PNG `data:` URL the tab strip can show.
fn favicon_data_url(image: &servo::Image) -> Option<String> {
    use base64::Engine as _;
    use image::{ImageEncoder, RgbaImage, imageops};

    let (width, height) = (image.width, image.height);
    if width == 0 || height == 0 {
        return None;
    }
    let pixels = width as usize * height as usize;
    let data = image.data();
    let rgba: Vec<u8> = match image.format {
        servo::PixelFormat::RGBA8 => data.get(..pixels * 4)?.to_vec(),
        servo::PixelFormat::BGRA8 => data
            .get(..pixels * 4)?
            .chunks_exact(4)
            .flat_map(|p| [p[2], p[1], p[0], p[3]])
            .collect(),
        servo::PixelFormat::RGB8 => data
            .get(..pixels * 3)?
            .chunks_exact(3)
            .flat_map(|p| [p[0], p[1], p[2], 255])
            .collect(),
        servo::PixelFormat::K8 => data
            .get(..pixels)?
            .iter()
            .flat_map(|&k| [k, k, k, 255])
            .collect(),
        servo::PixelFormat::KA8 => data
            .get(..pixels * 2)?
            .chunks_exact(2)
            .flat_map(|p| [p[0], p[0], p[0], p[1]])
            .collect(),
    };
    let mut icon = RgbaImage::from_raw(width, height, rgba)?;
    if width > FAVICON_SIZE || height > FAVICON_SIZE {
        let scale = f64::from(FAVICON_SIZE) / f64::from(width.max(height));
        let w = ((f64::from(width) * scale).round() as u32).max(1);
        let h = ((f64::from(height) * scale).round() as u32).max(1);
        icon = imageops::resize(&icon, w, h, imageops::FilterType::Triangle);
    }
    let mut png = Vec::new();
    image::codecs::png::PngEncoder::new(&mut png)
        .write_image(
            icon.as_raw(),
            icon.width(),
            icon.height(),
            image::ExtendedColorType::Rgba8,
        )
        .ok()?;
    Some(format!(
        "data:image/png;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(png)
    ))
}

/// Servo's defaults are tuned for testing a single page, not for many tabs open for hours.
/// Two of them account for most of the memory that kept growing in the Windows test:
///
/// - `session_history_max_length` (20): Servo keeps each tab's last 20 pages alive in memory
///   (document, script heap, layout and display lists) so Back is instant. With a dozen tabs
///   that is a few hundred whole pages. We keep one per tab, as Chrome's back-forward cache
///   roughly does; going back further reloads the page.
/// - `network_http_cache_size` (5000): the in-memory HTTP cache holds up to 5000 responses
///   whatever their size, shared by all tabs and never emptied when a tab closes. We keep 150
///   in memory and let the rest go to Servo's disk cache.
///
/// Both can be changed for experiments with `RUST_BROWSER_HISTORY_PAGES` and
/// `RUST_BROWSER_HTTP_CACHE_ENTRIES`.
fn memory_preferences() -> Preferences {
    fn from_env(name: &str, default: u64) -> u64 {
        std::env::var(name)
            .ok()
            .and_then(|value| value.trim().parse().ok())
            .unwrap_or(default)
    }
    // Responses pushed out of the small memory cache go to a cache file on disk, so repeat
    // visits stay fast without holding every image and script in memory.
    let disk_cache = platform::cache_dir()
        .map(|dir| {
            dir.join("http-cache.sqlite3")
                .to_string_lossy()
                .into_owned()
        })
        .unwrap_or_default();
    Preferences {
        session_history_max_length: from_env("RUST_BROWSER_HISTORY_PAGES", 1) as i64,
        network_http_cache_size: from_env("RUST_BROWSER_HTTP_CACHE_ENTRIES", 150),
        network_http_disk_cache: disk_cache,
        ..Preferences::default()
    }
}

/// One line of Servo's memory report: what it measures (a path such as
/// `url(https://...)/js` or `image-cache`) and its size in bytes.
#[derive(Debug, Clone)]
pub struct MemoryLine {
    pub path: String,
    pub bytes: usize,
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
    /// When the window was last drawn, and whether a draw was put off because it came
    /// sooner than one display frame after that. See [`ServoEngine::paint_due`].
    last_paint: Option<Instant>,
    paint_put_off: bool,
}

/// The shortest time between two draws: one frame of a 60 Hz display. Servo asks to be
/// drawn far more often than that while a page animates (about 240 times a second for one
/// CSS spinner in our test), and each draw costs CPU the eye can't see.
const FRAME: Duration = Duration::from_micros(16_667);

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
            .preferences(memory_preferences())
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
            last_paint: None,
            paint_put_off: false,
        })
    }

    /// Logs a navigation the shell started and times it. Servo doesn't report the start of
    /// a tab's first load, so this covers what `notify_load_status_changed` can't.
    fn note_navigation(&self, webview: &WebView, url: &Url) {
        let shared = &self.delegate.shared;
        shared
            .load_started
            .borrow_mut()
            .insert(webview.id(), Instant::now());
        shared.blocked.borrow_mut().remove(&webview.id());
        log::info!("Navigation started: {url}");
    }

    /// Runs the ad-hiding work the delegate queued, now that no Servo callback is running.
    fn run_ad_scripts(&self) {
        let shared = &self.delegate.shared;
        let scripts = std::mem::take(&mut *shared.scripts.borrow_mut());
        for (webview, script) in scripts {
            webview.evaluate_javascript(script, |_| {});
        }
        let collects = std::mem::take(&mut *shared.collects.borrow_mut());
        for (webview, done) in collects {
            webview.evaluate_javascript(content_filter::COLLECT_SCRIPT, done);
        }
    }

    /// Takes the right-click menu or dropdown a page is waiting on, if any.
    pub fn take_menu(&self) -> Option<PageMenu> {
        self.delegate.shared.menu.borrow_mut().take()
    }

    /// Turns on ad and tracker blocking for every page this engine shows.
    pub fn set_content_filter(&self, filter: Rc<RefCell<content_filter::Filter>>) {
        *self.delegate.shared.filter.borrow_mut() = Some(filter);
    }

    /// Asks Servo to measure its own memory, by part and by page. `done` runs on another
    /// thread once the report is ready, with the largest lines first.
    pub fn memory_report(&self, done: impl FnOnce(Vec<MemoryLine>) + Send + 'static) {
        let mut done = Some(done);
        let callback = servo_base::generic_channel::GenericCallback::new(
            move |result: Result<servo::profile_traits::mem::MemoryReportResult, _>| {
                let Some(done) = done.take() else { return };
                let mut lines: Vec<MemoryLine> = result
                    .map(|report| {
                        report
                            .results
                            .into_iter()
                            .flat_map(|process| process.reports)
                            .map(|report| MemoryLine {
                                path: report.path.join("/"),
                                bytes: report.size,
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                lines.sort_by_key(|line| std::cmp::Reverse(line.bytes));
                done(lines);
            },
        );
        match callback {
            Ok(callback) => self.servo.create_memory_report(callback),
            Err(error) => log::warn!("memory report: {error:?}"),
        }
    }

    /// Gives memory back after tabs close or sleep. Servo's in-memory HTTP cache is shared
    /// by all tabs and isn't emptied when a tab closes, so it is dropped; then the allocator
    /// returns freed memory to the system. Call it after tabs close or sleep, not on every
    /// event: the next visit to a site fetches again what was only in memory.
    pub fn release_memory(&self) {
        let started = Instant::now();
        // Moving the cache to disk (`store_http_cache_to_disk`) keeps it but took about 5 s
        // for a few hundred megabytes in our test, with the window frozen. Dropping it takes
        // milliseconds; responses that were pushed out to disk earlier stay there.
        self.servo.network_manager().clear_cache();
        platform::release_free_memory();
        log::info!("released memory in {:?}", started.elapsed());
    }

    /// When a draw that came too soon after the last one is due. The shell should ask for a
    /// redraw of Servo's window at that time (or right away once it has passed).
    pub fn paint_due(&self) -> Option<Instant> {
        if !self.paint_put_off {
            return None;
        }
        Some(
            self.last_paint
                .map_or_else(Instant::now, |last| last + FRAME),
        )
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
        self.delegate.shared.shown.set(None);
        for (id, webview) in &self.webviews {
            if self.visible && Some(*id) == tab {
                self.delegate.shared.shown.set(Some(webview.id()));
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
        self.note_navigation(&webview, url);
        Ok(self.add_tab(webview, Some(url.to_string())))
    }

    fn close_tab(&mut self, tab: TabId) -> Result<(), EngineError> {
        // Dropping the last handle to a WebView closes it in Servo and frees its pipeline.
        self.remove_tab(tab)?;
        self.servo.spin_event_loop();
        Ok(())
    }

    fn navigate(&mut self, tab: TabId, url: &Url) -> Result<(), EngineError> {
        let webview = self.webview(tab)?.clone();
        self.note_navigation(&webview, url);
        webview.load(url.clone());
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

    fn set_zoom(&mut self, tab: TabId, zoom: f64) -> Result<(), EngineError> {
        self.webview(tab)?.set_page_zoom(zoom as f32);
        Ok(())
    }

    fn can_sleep(&self, tab: TabId) -> bool {
        // No media support is built in (no gstreamer), so a Servo page never plays sound.
        self.webviews.contains_key(&tab)
    }

    fn pump(&mut self) {
        self.servo.spin_event_loop();
        self.adopt_page_changes();
        self.run_ad_scripts();
    }

    fn paint(&mut self) {
        if !self.visible {
            return;
        }
        let now = Instant::now();
        if self.last_paint.is_some_and(|last| now < last + FRAME) {
            self.paint_put_off = true;
            return;
        }
        self.last_paint = Some(now);
        self.paint_put_off = false;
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

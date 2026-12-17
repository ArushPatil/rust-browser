//! Engine-neutral types and the [`Engine`] trait.
//!
//! The browser shell only ever talks to engines through this crate. Servo is the default
//! engine (`engine-servo`); the system webview (WebView2 on Windows, WKWebView on macOS,
//! in `engine-system`) is the fallback for sites Servo can't handle yet. Keeping both
//! behind one trait is what lets a tab switch engines later on.
//!
//! Engines are single-threaded: they live on the UI thread and are not `Send`.

use std::fmt;
use std::rc::Rc;

/// Says whether to stop a request: its URL, the page's URL and the kind of request.
pub type BlockCheck = Rc<dyn Fn(&str, &str, &str) -> bool>;
/// Makes a script that hides a page's ad boxes, from the page's URL.
pub type SiteScript = Rc<dyn Fn(&str) -> Option<String>>;
/// Makes a script that hides a page's ad boxes, from the page's URL and what
/// [`FilterHooks::collect_script`] returned.
pub type GenericScript = Rc<dyn Fn(&str, &str) -> Option<String>>;

/// How an engine asks the shell's ad blocker about a page. The shell builds these from its
/// one blocker, so every engine shares the same lists.
#[derive(Clone)]
pub struct FilterHooks {
    /// Whether to stop a request: the request's URL, the page's URL and the engine's own
    /// name for the kind of request ("Script", "Image", ...).
    pub block: BlockCheck,
    /// A script that hides this page's site-specific ad boxes, if there are any.
    pub site_script: SiteScript,
    /// A script that returns the page's classes and ids as JSON, for `generic_script`.
    pub collect_script: &'static str,
    /// From the page's URL and what `collect_script` returned: a script that hides the
    /// page's boxes the generic rules mark as ads, if any.
    pub generic_script: GenericScript,
}

pub use keyboard_types;
pub use url::Url;

/// Identifies a tab inside one engine. Ids are never reused within an engine instance.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize)]
pub struct TabId(pub u64);

impl fmt::Display for TabId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "tab-{}", self.0)
    }
}

/// Which engine draws a tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EngineKind {
    /// Servo, the Rust engine. The default.
    Servo,
    /// The operating system's webview: WebView2 on Windows, WKWebView on macOS.
    System,
}

impl fmt::Display for EngineKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Servo => "servo",
            Self::System => "system",
        })
    }
}

impl std::str::FromStr for EngineKind {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_ascii_lowercase().as_str() {
            "servo" => Ok(Self::Servo),
            "system" | "webview2" | "wkwebview" | "webview" => Ok(Self::System),
            other => Err(format!(
                "unknown engine `{other}` (use `servo` or `system`)"
            )),
        }
    }
}

/// How far a tab's current page has loaded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LoadState {
    /// Navigation started; nothing parsed yet.
    Started,
    /// `<head>` parsed (Servo only; the system webview skips this state).
    HeadParsed,
    /// The document and its subresources finished loading.
    Complete,
    /// The load was stopped by the page or by us.
    Stopped,
}

/// What the shell can read about a tab at any moment.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
pub struct TabInfo {
    pub url: Option<String>,
    pub title: Option<String>,
    pub load: Option<LoadState>,
    /// Set when the engine reported that this tab's content crashed.
    pub crashed: Option<String>,
    /// Whether the tab has a page to go back to.
    pub can_go_back: bool,
    /// Whether the tab has a page to go forward to.
    pub can_go_forward: bool,
    /// The page's icon as an image URL (`data:image/...` or http/https), when known.
    pub favicon: Option<String>,
}

/// Something an engine did on its own that the shell needs to know about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EngineEvent {
    /// A page opened a new tab (a `target=_blank` link or `window.open`). The engine has
    /// already made the tab and shown it.
    TabOpenedByPage(TabId),
    /// A page closed its own tab with `window.close()`. The engine has already closed it.
    TabClosedByPage(TabId),
    /// A browser shortcut was pressed while one of this engine's pages had keyboard focus.
    /// The engine kept the key from the page.
    Shortcut(Shortcut),
}

/// Browser keyboard shortcuts, in engine-neutral form. Engines whose pages take keys
/// before the shell sees them (the system webview) report these as
/// [`EngineEvent::Shortcut`]; the shell maps its own key events to the same values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shortcut {
    NewTab,
    CloseTab,
    Reload,
    FocusAddress,
    NextTab,
    PrevTab,
    Back,
    Forward,
    /// Ctrl+1 to Ctrl+8 pick a tab by position (counting from 0); Ctrl+9 the last tab.
    TabAt(u8),
    ZoomIn,
    ZoomOut,
    ZoomReset,
}

impl Shortcut {
    /// The shortcut for a key, if any. `key` is a character as typed (`"t"`, `"="`) or a
    /// named key (`"Tab"`, `"ArrowLeft"`, `"F5"`, `"BrowserBack"`). `ctrl` counts the
    /// Command key on macOS.
    pub fn for_key(key: &str, ctrl: bool, alt: bool, shift: bool) -> Option<Self> {
        Some(match key {
            "F5" => Self::Reload,
            "BrowserBack" => Self::Back,
            "BrowserForward" => Self::Forward,
            "Tab" if ctrl => {
                if shift {
                    Self::PrevTab
                } else {
                    Self::NextTab
                }
            }
            "ArrowLeft" if alt && !ctrl => Self::Back,
            "ArrowRight" if alt && !ctrl => Self::Forward,
            "PageUp" if ctrl => Self::PrevTab,
            "PageDown" if ctrl => Self::NextTab,
            _ if !ctrl || alt => return None,
            other => match other.to_ascii_lowercase().as_str() {
                "t" if !shift => Self::NewTab,
                "w" if !shift => Self::CloseTab,
                "r" => Self::Reload,
                "l" => Self::FocusAddress,
                "=" | "+" => Self::ZoomIn,
                "-" | "_" => Self::ZoomOut,
                "0" => Self::ZoomReset,
                digit if digit.len() == 1 && ("1"..="9").contains(&digit) => {
                    Self::TabAt(digit.as_bytes()[0] - b'1')
                }
                _ => return None,
            },
        })
    }
}

/// The system's light or dark appearance, which pages see as `prefers-color-scheme`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Theme {
    #[default]
    Light,
    Dark,
}

/// A rectangle in physical pixels, relative to the host window's client area.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Bounds {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// Mouse buttons the shell forwards to engines that need it (Servo).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseButton {
    Primary,
    Middle,
    Secondary,
    Back,
    Forward,
}

/// Input in engine-neutral form. Points are physical pixels inside the engine's area.
///
/// The system webview receives OS input directly through its own native window, so only
/// Servo uses these.
#[derive(Debug, Clone, PartialEq)]
pub enum InputEvent {
    MouseMove {
        x: f32,
        y: f32,
    },
    MouseButton {
        button: MouseButton,
        pressed: bool,
        x: f32,
        y: f32,
    },
    MouseLeft,
    /// `lines` is true when the deltas count lines rather than pixels.
    Wheel {
        dx: f64,
        dy: f64,
        lines: bool,
        x: f32,
        y: f32,
    },
    Keyboard(keyboard_types::KeyboardEvent),
}

/// Errors an engine call can return.
#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    #[error("no such tab: {0}")]
    NoSuchTab(TabId),
    #[error("{0} is not supported by this engine yet")]
    Unsupported(&'static str),
    #[error("engine error: {0}")]
    Backend(String),
}

/// Result of running JavaScript in a tab, flattened to a string.
pub type ScriptResult = Result<String, EngineError>;

/// Called once when a script finishes. Runs on the UI thread.
pub type ScriptCallback = Box<dyn FnOnce(ScriptResult)>;

/// Everything the shell needs from a web engine.
///
/// Host-window layout is the shell's job: it decides where each engine draws and calls
/// [`Engine::set_bounds`] so the engine can resize its views to match.
pub trait Engine {
    /// Which engine this is.
    fn kind(&self) -> EngineKind;

    /// Open a new tab at `url`. The new tab becomes the active (visible) tab.
    fn open_tab(&mut self, url: &Url) -> Result<TabId, EngineError>;

    /// Close a tab and release everything it holds. If it was active, another tab (if any)
    /// becomes active.
    fn close_tab(&mut self, tab: TabId) -> Result<(), EngineError>;

    /// Load `url` in an existing tab.
    fn navigate(&mut self, tab: TabId, url: &Url) -> Result<(), EngineError>;

    /// Reload a tab.
    fn reload(&mut self, tab: TabId) -> Result<(), EngineError>;

    /// Go to the previous page in a tab's history.
    fn go_back(&mut self, tab: TabId) -> Result<(), EngineError>;

    /// Go to the next page in a tab's history.
    fn go_forward(&mut self, tab: TabId) -> Result<(), EngineError>;

    /// Give keyboard focus to the active tab's page.
    fn focus(&mut self) {}

    /// Events since the last call, oldest first. Call after [`Engine::pump`].
    fn take_events(&mut self) -> Vec<EngineEvent> {
        Vec::new()
    }

    /// Show `tab` and hide the engine's other tabs.
    fn activate(&mut self, tab: TabId) -> Result<(), EngineError>;

    /// The tab currently shown, if any.
    fn active_tab(&self) -> Option<TabId>;

    /// All open tabs, oldest first.
    fn tabs(&self) -> Vec<TabId>;

    /// Current URL, title, load state and crash status of a tab.
    fn tab_info(&self, tab: TabId) -> Option<TabInfo>;

    /// The engine's drawing area inside the host window changed.
    fn set_bounds(&mut self, bounds: Bounds);

    /// Show or hide all of this engine's views (used when another engine takes the area).
    fn set_visible(&mut self, visible: bool);

    /// Run `script` in `tab` and report the result through `done`.
    fn evaluate_script(
        &mut self,
        tab: TabId,
        script: &str,
        done: ScriptCallback,
    ) -> Result<(), EngineError>;

    /// The system switched between light and dark mode. Engines that follow the OS by
    /// themselves (the system webview) ignore this.
    fn set_theme(&mut self, _theme: Theme) {}

    /// Forward input. Engines with their own native window ignore this.
    fn handle_input(&mut self, _event: InputEvent) {}

    /// Let the engine do pending work. Call when the engine asked to be woken up. Cheap
    /// when there is nothing to do.
    fn pump(&mut self) {}

    /// Draw the active tab if a new frame is ready. Engines that draw themselves ignore this.
    fn paint(&mut self) {}

    /// Set a tab's page zoom; 1.0 is 100%.
    fn set_zoom(&mut self, _tab: TabId, _zoom: f64) -> Result<(), EngineError> {
        Err(EngineError::Unsupported("page zoom"))
    }

    /// Whether the shell may close this background tab to save memory and reopen it
    /// later. False while the page plays sound, or when the engine can't tell.
    fn can_sleep(&self, _tab: TabId) -> bool {
        false
    }

    /// Put a tab to sleep, keeping it restorable (step 3 of the plan).
    fn suspend_tab(&mut self, _tab: TabId) -> Result<(), EngineError> {
        Err(EngineError::Unsupported("suspending a tab"))
    }

    /// Wake a tab put to sleep with [`Engine::suspend_tab`] (step 3 of the plan).
    fn resume_tab(&mut self, _tab: TabId) -> Result<(), EngineError> {
        Err(EngineError::Unsupported("resuming a tab"))
    }
}

/// Hands out increasing [`TabId`]s.
#[derive(Debug, Default)]
pub struct TabIdAllocator {
    next: u64,
}

impl TabIdAllocator {
    pub fn allocate(&mut self) -> TabId {
        self.next += 1;
        TabId(self.next)
    }
}

/// Keeps tab order and the active tab for engines that store tabs in a map.
#[derive(Debug, Default)]
pub struct TabOrder {
    order: Vec<TabId>,
    active: Option<TabId>,
}

impl TabOrder {
    pub fn push_and_activate(&mut self, tab: TabId) {
        self.order.push(tab);
        self.active = Some(tab);
    }

    /// Removes `tab`. Returns the tab that should become active, if `tab` was active.
    pub fn remove(&mut self, tab: TabId) -> Option<TabId> {
        let index = self.order.iter().position(|t| *t == tab)?;
        self.order.remove(index);
        if self.active == Some(tab) {
            let next = self.order.get(index).or_else(|| self.order.last()).copied();
            self.active = next;
            next
        } else {
            None
        }
    }

    pub fn set_active(&mut self, tab: TabId) -> bool {
        if self.order.contains(&tab) {
            self.active = Some(tab);
            true
        } else {
            false
        }
    }

    pub fn active(&self) -> Option<TabId> {
        self.active
    }

    pub fn tabs(&self) -> Vec<TabId> {
        self.order.clone()
    }

    pub fn contains(&self, tab: TabId) -> bool {
        self.order.contains(&tab)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closing_active_tab_activates_the_next_one_then_the_previous() {
        let mut ids = TabIdAllocator::default();
        let mut order = TabOrder::default();
        let (a, b, c) = (ids.allocate(), ids.allocate(), ids.allocate());
        order.push_and_activate(a);
        order.push_and_activate(b);
        order.push_and_activate(c);
        assert!(order.set_active(b));

        assert_eq!(order.remove(b), Some(c), "the tab to the right takes over");
        assert_eq!(
            order.remove(c),
            Some(a),
            "with nothing to the right, the left one does"
        );
        assert_eq!(order.remove(a), None);
        assert_eq!(order.active(), None);
    }

    #[test]
    fn closing_an_inactive_tab_keeps_the_active_one() {
        let mut ids = TabIdAllocator::default();
        let mut order = TabOrder::default();
        let (a, b) = (ids.allocate(), ids.allocate());
        order.push_and_activate(a);
        order.push_and_activate(b);
        assert_eq!(order.remove(a), None);
        assert_eq!(order.active(), Some(b));
        assert_eq!(order.tabs(), vec![b]);
    }

    #[test]
    fn shortcuts_map_from_keys() {
        assert_eq!(
            Shortcut::for_key("t", true, false, false),
            Some(Shortcut::NewTab)
        );
        assert_eq!(
            Shortcut::for_key("T", true, false, false),
            Some(Shortcut::NewTab)
        );
        assert_eq!(Shortcut::for_key("t", false, false, false), None);
        assert_eq!(
            Shortcut::for_key("t", true, true, false),
            None,
            "AltGr is Ctrl+Alt"
        );
        assert_eq!(
            Shortcut::for_key("Tab", true, false, true),
            Some(Shortcut::PrevTab)
        );
        assert_eq!(
            Shortcut::for_key("ArrowLeft", false, true, false),
            Some(Shortcut::Back)
        );
        assert_eq!(
            Shortcut::for_key("F5", false, false, false),
            Some(Shortcut::Reload)
        );
        assert_eq!(
            Shortcut::for_key("1", true, false, false),
            Some(Shortcut::TabAt(0))
        );
        assert_eq!(
            Shortcut::for_key("9", true, false, false),
            Some(Shortcut::TabAt(8))
        );
        assert_eq!(
            Shortcut::for_key("=", true, false, false),
            Some(Shortcut::ZoomIn)
        );
        assert_eq!(
            Shortcut::for_key("+", true, false, true),
            Some(Shortcut::ZoomIn)
        );
        assert_eq!(
            Shortcut::for_key("0", true, false, false),
            Some(Shortcut::ZoomReset)
        );
        assert_eq!(
            Shortcut::for_key("a", true, false, false),
            None,
            "Ctrl+A stays with the page"
        );
    }

    #[test]
    fn engine_names_parse() {
        assert_eq!("Servo".parse::<EngineKind>(), Ok(EngineKind::Servo));
        assert_eq!("webview2".parse::<EngineKind>(), Ok(EngineKind::System));
        assert!("gecko".parse::<EngineKind>().is_err());
    }
}

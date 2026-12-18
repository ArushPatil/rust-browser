//! Stand-ins for platforms without a system webview here (Linux). Creating either type
//! fails, so the code that uses them still compiles and reports a clear error at runtime.

use std::convert::Infallible;
use std::sync::Arc;

use engine_api::{Bounds, Engine, EngineError, ScriptCallback, TabId, TabInfo, Url};
use raw_window_handle::RawWindowHandle;

/// Wakes the shell's event loop.
pub type Waker = Arc<dyn Fn() + Send + Sync>;

/// Called with each message the interface page posts.
pub type MessageHandler = Box<dyn Fn(String)>;

const UNSUPPORTED: EngineError =
    EngineError::Unsupported("the system webview on this platform (Windows and macOS only)");

/// Never constructed on this platform.
pub struct SystemEngine {
    never: Infallible,
}

impl SystemEngine {
    /// Always fails on this platform.
    ///
    /// # Safety
    ///
    /// Nothing to uphold here; the signature matches the Windows and macOS version.
    pub unsafe fn new(
        _parent: RawWindowHandle,
        _bounds: Bounds,
        _waker: Waker,
        _chrome: &ChromeView,
        _profile: crate::Profile,
    ) -> Result<Self, EngineError> {
        Err(UNSUPPORTED)
    }

    /// Does nothing on this platform.
    pub fn set_filter_hooks(&mut self, _hooks: engine_api::FilterHooks) {}

    pub fn network_blocking_ready(&self) -> bool {
        false
    }

    pub fn bounds(&self) -> Bounds {
        Bounds::default()
    }

    pub fn shown_tab(&self) -> Option<engine_api::TabId> {
        None
    }

    pub fn is_visible(&self) -> bool {
        false
    }

    pub fn revealed(&self) -> bool {
        true
    }

    pub fn set_reveal_when_ready(&mut self, _on: bool) {}

    /// Does nothing on this platform.
    pub fn apply_theme(&self) {}

    /// How many tabs are suspended now.
    pub fn suspended_count(&self) -> usize {
        0
    }

    /// Never runs on this platform.
    pub fn tidy(&mut self) -> usize {
        match self.never {}
    }
}

impl Engine for SystemEngine {
    fn open_tab(&mut self, _url: &Url) -> Result<TabId, EngineError> {
        match self.never {}
    }
    fn close_tab(&mut self, _tab: TabId) -> Result<(), EngineError> {
        match self.never {}
    }
    fn navigate(&mut self, _tab: TabId, _url: &Url) -> Result<(), EngineError> {
        match self.never {}
    }
    fn reload(&mut self, _tab: TabId) -> Result<(), EngineError> {
        match self.never {}
    }
    fn go_back(&mut self, _tab: TabId) -> Result<(), EngineError> {
        match self.never {}
    }
    fn go_forward(&mut self, _tab: TabId) -> Result<(), EngineError> {
        match self.never {}
    }
    fn activate(&mut self, _tab: TabId) -> Result<(), EngineError> {
        match self.never {}
    }
    fn active_tab(&self) -> Option<TabId> {
        match self.never {}
    }
    fn tabs(&self) -> Vec<TabId> {
        match self.never {}
    }
    fn tab_info(&self, _tab: TabId) -> Option<TabInfo> {
        match self.never {}
    }
    fn set_bounds(&mut self, _bounds: Bounds) {
        match self.never {}
    }
    fn set_visible(&mut self, _visible: bool) {
        match self.never {}
    }
    fn evaluate_script(
        &mut self,
        _tab: TabId,
        _script: &str,
        _done: ScriptCallback,
    ) -> Result<(), EngineError> {
        match self.never {}
    }
}

/// Never constructed on this platform.
pub struct ChromeView {
    never: Infallible,
}

impl ChromeView {
    /// Always fails on this platform.
    ///
    /// # Safety
    ///
    /// Nothing to uphold here; the signature matches the Windows and macOS version.
    pub unsafe fn new(
        _parent: RawWindowHandle,
        _bounds: Bounds,
        _html: &str,
        _on_message: MessageHandler,
    ) -> Result<Self, EngineError> {
        Err(UNSUPPORTED)
    }

    pub fn set_bounds(&self, _bounds: Bounds) {
        match self.never {}
    }

    pub fn raise(&self) {}

    pub fn set_shape(&self, _shape: Option<crate::Shape>) {}

    pub fn set_low_memory(&self, _low: bool) {}

    pub fn apply_theme(&self) {}

    pub fn run_script(&self, _script: &str) {
        match self.never {}
    }

    pub fn focus(&self) {
        match self.never {}
    }

    pub fn set_visible(&self, _visible: bool) {
        match self.never {}
    }
}

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};

use engine_api::{
    Bounds, Engine, EngineError, EngineEvent, EngineKind, FilterHooks, LoadState, ScriptCallback,
    Shortcut, TabId, TabIdAllocator, TabInfo, TabOrder, Url,
};
use raw_window_handle::{HandleError, HasWindowHandle, RawWindowHandle, WindowHandle};
use wry::dpi::{PhysicalPosition, PhysicalSize};
use wry::{NewWindowResponse, PageLoadEvent, Rect, WebView, WebViewBuilder};

/// Wakes the shell's event loop. Called on the UI thread after a script result arrives, so
/// the shell calls [`Engine::pump`] and the result reaches its callback.
pub type Waker = Arc<dyn Fn() + Send + Sync>;

/// The parent window, re-borrowed for each new child view.
pub(crate) struct Parent(pub(crate) RawWindowHandle);

impl HasWindowHandle for Parent {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        // SAFETY: `SystemEngine::new`'s caller promised the window outlives the engine,
        // and the engine owns this `Parent`.
        Ok(unsafe { WindowHandle::borrow_raw(self.0) })
    }
}

type InfoMap = Rc<RefCell<HashMap<TabId, TabInfo>>>;

/// The system webview engine. Lives on the UI thread.
pub struct SystemEngine {
    parent: Parent,
    bounds: Bounds,
    visible: bool,
    ids: TabIdAllocator,
    order: TabOrder,
    webviews: HashMap<TabId, WebView>,
    info: InfoMap,
    waker: Waker,
    next_script: u64,
    pending_scripts: HashMap<u64, ScriptCallback>,
    script_tx: Sender<(u64, String)>,
    script_rx: Receiver<(u64, String)>,
    /// URLs pages asked to open in a new window, waiting to become tabs in `pump`.
    popups: Rc<RefCell<Vec<String>>>,
    /// Tabs whose page finished loading and whose icon we haven't looked up yet.
    needs_icon: Rc<RefCell<Vec<TabId>>>,
    /// Browser shortcuts typed inside pages, waiting to become events in `pump`.
    shortcuts: Rc<RefCell<Vec<Shortcut>>>,
    events: Vec<EngineEvent>,
    /// The ad blocker's hooks, once the shell hands them over.
    filter: Option<FilterHooks>,
    /// Hiding scripts worked out from a page's classes and ids, waiting to run in `pump`.
    pending_css: Rc<RefCell<Vec<(TabId, String)>>>,
}

/// Finds the page's icon: the first `<link rel="icon">` (any of its spellings), or else
/// the site's `/favicon.ico`.
const FAVICON_SCRIPT: &str = r#"(() => {
  const link = document.querySelector('link[rel~="icon" i], link[rel="apple-touch-icon" i]');
  if (link && link.href) return link.href;
  return location.protocol.startsWith("http") ? new URL("/favicon.ico", location.href).href : "";
})()"#;

/// The longest icon address we pass to the tab strip (a `data:` icon can be large).
const MAX_ICON_URL: usize = 64 * 1024;

/// Keeps only icon addresses the tab strip can safely load as an image.
pub(crate) fn usable_icon_url(text: &str) -> Option<String> {
    let text = text.trim();
    if text.is_empty() || text.len() > MAX_ICON_URL {
        return None;
    }
    if text.starts_with("data:image/") {
        return Some(text.to_owned());
    }
    let url = Url::parse(text).ok()?;
    matches!(url.scheme(), "http" | "https").then(|| url.to_string())
}

impl SystemEngine {
    /// Turns on ad blocking for tabs opened from now on. Network blocking needs WebView2
    /// (Windows); hiding ad boxes works on both platforms.
    pub fn set_filter_hooks(&mut self, hooks: FilterHooks) {
        self.filter = Some(hooks);
    }

    /// Hides a loaded page's ad boxes: the site's own rules at once, then the generic
    /// rules that match the classes and ids on the page.
    fn hide_ads(&mut self, tab: TabId) {
        let Some(filter) = self.filter.clone() else {
            return;
        };
        let Some(url) = self
            .info
            .borrow()
            .get(&tab)
            .and_then(|info| info.url.clone())
        else {
            return;
        };
        if let (Some(script), Some(webview)) = ((filter.site_script)(&url), self.webviews.get(&tab))
        {
            let _ = webview.evaluate_script(&script);
        }
        let pending = self.pending_css.clone();
        let waker = self.waker.clone();
        let collected = self.evaluate_script(
            tab,
            filter.collect_script,
            Box::new(move |result| {
                if let Ok(found) = result
                    && let Some(script) = (filter.generic_script)(&url, &found)
                {
                    pending.borrow_mut().push((tab, script));
                    waker();
                }
            }),
        );
        if let Err(error) = collected {
            log::debug!("looking for ad boxes in {tab}: {error}");
        }
    }

    /// Creates the engine. Child views are made on demand, one per tab.
    ///
    /// # Safety
    ///
    /// `parent` must be a valid window handle (an `HWND` on Windows, an `NSView` on macOS)
    /// that stays alive for as long as this engine exists.
    pub unsafe fn new(
        parent: RawWindowHandle,
        bounds: Bounds,
        waker: Waker,
    ) -> Result<Self, EngineError> {
        let (script_tx, script_rx) = mpsc::channel();
        Ok(Self {
            parent: Parent(parent),
            bounds,
            visible: true,
            ids: TabIdAllocator::default(),
            order: TabOrder::default(),
            webviews: HashMap::new(),
            info: Rc::default(),
            waker,
            next_script: 0,
            pending_scripts: HashMap::new(),
            script_tx,
            script_rx,
            popups: Rc::default(),
            needs_icon: Rc::default(),
            shortcuts: Rc::default(),
            events: Vec::new(),
            filter: None,
            pending_css: Rc::default(),
        })
    }

    fn rect(&self) -> Rect {
        Rect {
            position: PhysicalPosition::new(self.bounds.x, self.bounds.y).into(),
            size: PhysicalSize::new(self.bounds.width.max(1), self.bounds.height.max(1)).into(),
        }
    }

    fn webview(&self, tab: TabId) -> Result<&WebView, EngineError> {
        self.webviews.get(&tab).ok_or(EngineError::NoSuchTab(tab))
    }

    fn show_only(&self, tab: Option<TabId>) {
        for (id, webview) in &self.webviews {
            let show = self.visible && Some(*id) == tab;
            if let Err(error) = webview.set_visible(show) {
                log::warn!("set_visible({show}) on {id}: {error}");
            }
            if show {
                let _ = webview.focus();
            }
        }
    }
}

fn backend(error: wry::Error) -> EngineError {
    EngineError::Backend(error.to_string())
}

impl Engine for SystemEngine {
    fn kind(&self) -> EngineKind {
        EngineKind::System
    }

    fn open_tab(&mut self, url: &Url) -> Result<TabId, EngineError> {
        let tab = self.ids.allocate();
        self.info.borrow_mut().insert(
            tab,
            TabInfo {
                url: Some(url.to_string()),
                ..TabInfo::default()
            },
        );

        let load_info = self.info.clone();
        let title_info = self.info.clone();
        let popups = self.popups.clone();
        let waker = self.waker.clone();
        // Loads and title changes arrive from WebView2 without waking the shell, so wake it
        // to let the interface catch up.
        let load_waker = self.waker.clone();
        let title_waker = self.waker.clone();
        let needs_icon = self.needs_icon.clone();
        let webview = WebViewBuilder::new()
            .with_url(url.as_str())
            .with_bounds(self.rect())
            .with_visible(self.visible)
            .with_on_page_load_handler(move |event, url| {
                let finished = matches!(event, PageLoadEvent::Finished);
                if let Some(info) = load_info.borrow_mut().get_mut(&tab) {
                    info.load = Some(match event {
                        PageLoadEvent::Started => LoadState::Started,
                        PageLoadEvent::Finished => LoadState::Complete,
                    });
                    info.url = Some(url);
                }
                if finished {
                    needs_icon.borrow_mut().push(tab);
                }
                load_waker();
            })
            .with_document_title_changed_handler(move |title| {
                if let Some(info) = title_info.borrow_mut().get_mut(&tab) {
                    info.title = Some(title);
                }
                title_waker();
            })
            // A target=_blank link or window.open: open it as a tab of ours in `pump`
            // instead of letting WebView2 make a separate window.
            .with_new_window_req_handler(move |url, _features| {
                popups.borrow_mut().push(url);
                waker();
                NewWindowResponse::Deny
            })
            .build_as_child(&self.parent)
            .map_err(backend)?;

        #[cfg(windows)]
        crate::win::watch_shortcuts(&webview, self.shortcuts.clone(), self.waker.clone());
        #[cfg(windows)]
        if let Some(filter) = &self.filter {
            crate::win::block_requests(&webview, filter.block.clone());
        }

        self.webviews.insert(tab, webview);
        self.order.push_and_activate(tab);
        self.show_only(Some(tab));
        Ok(tab)
    }

    fn close_tab(&mut self, tab: TabId) -> Result<(), EngineError> {
        // Dropping the wry WebView closes its WebView2 controller; WebView2 then frees the
        // renderer process if no other tab uses it.
        let webview = self
            .webviews
            .remove(&tab)
            .ok_or(EngineError::NoSuchTab(tab))?;
        drop(webview);
        self.info.borrow_mut().remove(&tab);
        if let Some(next) = self.order.remove(tab) {
            self.show_only(Some(next));
        }
        Ok(())
    }

    fn navigate(&mut self, tab: TabId, url: &Url) -> Result<(), EngineError> {
        self.webview(tab)?.load_url(url.as_str()).map_err(backend)
    }

    fn reload(&mut self, tab: TabId) -> Result<(), EngineError> {
        self.webview(tab)?.reload().map_err(backend)
    }

    fn go_back(&mut self, tab: TabId) -> Result<(), EngineError> {
        self.webview(tab)?.go_back().map_err(backend)
    }

    fn go_forward(&mut self, tab: TabId) -> Result<(), EngineError> {
        self.webview(tab)?.go_forward().map_err(backend)
    }

    fn focus(&mut self) {
        if let Some(webview) = self.order.active().and_then(|tab| self.webviews.get(&tab)) {
            let _ = webview.focus();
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
        let mut info = self.info.borrow().get(&tab).cloned()?;
        if let Some(webview) = self.webviews.get(&tab) {
            if let Ok(url) = webview.url() {
                info.url = Some(url);
            }
            info.can_go_back = webview.can_go_back().unwrap_or(false);
            info.can_go_forward = webview.can_go_forward().unwrap_or(false);
        }
        Some(info)
    }

    fn set_bounds(&mut self, bounds: Bounds) {
        self.bounds = bounds;
        let rect = self.rect();
        for (id, webview) in &self.webviews {
            if let Err(error) = webview.set_bounds(rect) {
                log::warn!("set_bounds on {id}: {error}");
            }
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
        let webview = self.webviews.get(&tab).ok_or(EngineError::NoSuchTab(tab))?;
        self.next_script += 1;
        let id = self.next_script;
        let tx = self.script_tx.clone();
        let waker = self.waker.clone();
        webview
            .evaluate_script_with_callback(script, move |result| {
                let _ = tx.send((id, result));
                waker();
            })
            .map_err(backend)?;
        self.pending_scripts.insert(id, done);
        Ok(())
    }

    fn set_zoom(&mut self, tab: TabId, zoom: f64) -> Result<(), EngineError> {
        self.webview(tab)?.zoom(zoom).map_err(backend)
    }

    fn can_sleep(&self, tab: TabId) -> bool {
        let Some(webview) = self.webviews.get(&tab) else {
            return false;
        };
        #[cfg(windows)]
        {
            crate::win::playing_audio(webview) == Some(false)
        }
        #[cfg(not(windows))]
        {
            // WebKit can't tell us whether the page plays sound, so never close its tabs.
            let _ = webview;
            false
        }
    }

    fn pump(&mut self) {
        let shortcuts = std::mem::take(&mut *self.shortcuts.borrow_mut());
        self.events
            .extend(shortcuts.into_iter().map(EngineEvent::Shortcut));
        let needs_icon = std::mem::take(&mut *self.needs_icon.borrow_mut());
        for &tab in &needs_icon {
            self.hide_ads(tab);
        }
        let css = std::mem::take(&mut *self.pending_css.borrow_mut());
        for (tab, script) in css {
            if let Some(webview) = self.webviews.get(&tab) {
                let _ = webview.evaluate_script(&script);
            }
        }
        for tab in needs_icon {
            let info = self.info.clone();
            let lookup = self.evaluate_script(
                tab,
                FAVICON_SCRIPT,
                Box::new(move |result| {
                    let icon = result.ok().as_deref().and_then(usable_icon_url);
                    if let Some(entry) = info.borrow_mut().get_mut(&tab) {
                        entry.favicon = icon;
                    }
                }),
            );
            if let Err(error) = lookup {
                log::debug!("looking up the icon of {tab}: {error}");
            }
        }
        let popups = std::mem::take(&mut *self.popups.borrow_mut());
        for url in popups {
            match Url::parse(&url) {
                Ok(url) => match self.open_tab(&url) {
                    Ok(tab) => self.events.push(EngineEvent::TabOpenedByPage(tab)),
                    Err(error) => log::warn!("opening {url} for a page: {error}"),
                },
                Err(error) => log::warn!("page asked to open `{url}`: {error}"),
            }
        }
        while let Ok((id, result)) = self.script_rx.try_recv() {
            if let Some(done) = self.pending_scripts.remove(&id) {
                // wry hands back the value JSON-encoded; unwrap plain strings.
                let text = match serde_json::from_str::<serde_json::Value>(&result) {
                    Ok(serde_json::Value::String(text)) => text,
                    _ => result,
                };
                done(Ok(text));
            }
        }
    }
}

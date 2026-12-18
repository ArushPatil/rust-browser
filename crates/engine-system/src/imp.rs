use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use engine_api::{
    Bounds, Engine, EngineError, EngineEvent, FilterHooks, LoadState, ScriptCallback, Shortcut,
    TabId, TabIdAllocator, TabInfo, TabOrder, Url,
};
use raw_window_handle::{HandleError, HasWindowHandle, RawWindowHandle, WindowHandle};
use wry::dpi::{PhysicalPosition, PhysicalSize};
use wry::{
    NewWindowFeatures, NewWindowResponse, PageLoadEvent, Rect, WebContext, WebView, WebViewBuilder,
};

use crate::{ChromeView, Profile};

/// Wakes the shell's event loop. Called on the UI thread after a page event arrives, so the
/// shell calls [`Engine::pump`] and the event reaches it.
pub type Waker = Arc<dyn Fn() + Send + Sync>;

/// The parent window, re-borrowed for each new child view.
pub(crate) struct Parent(pub(crate) RawWindowHandle);

impl HasWindowHandle for Parent {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        // SAFETY: `SystemEngine::new`'s and `ChromeView::new`'s callers promised the
        // window outlives the view, and the view's owner holds this `Parent`.
        Ok(unsafe { WindowHandle::borrow_raw(self.0) })
    }
}

pub(crate) fn rect(bounds: Bounds) -> Rect {
    Rect {
        position: PhysicalPosition::new(bounds.x, bounds.y).into(),
        size: PhysicalSize::new(bounds.width.max(1), bounds.height.max(1)).into(),
    }
}

/// What the tabs' page callbacks share with the engine. Callbacks hold it weakly, so
/// dropping the engine frees it.
pub(crate) struct Shared {
    parent: Parent,
    pub(crate) waker: Waker,
    ids: RefCell<TabIdAllocator>,
    pub(crate) info: RefCell<HashMap<TabId, TabInfo>>,
    bounds: Cell<Bounds>,
    /// The ad blocker's hooks, once the shell hands them over.
    pub(crate) filter: RefCell<Option<FilterHooks>>,
    /// Views made for pages' new windows (sign-in popups, target=_blank links), waiting
    /// to become tabs in `pump`.
    adopted: RefCell<Vec<(TabId, WebView)>>,
    /// Addresses pages asked to open where a view couldn't be handed over, opened as
    /// plain new tabs in `pump`.
    popups: RefCell<Vec<String>>,
    /// Downloads finished (address, where saved, whether it worked), for `pump`.
    downloads: RefCell<Vec<(String, Option<std::path::PathBuf>, bool)>>,
    /// Where each download under way is being saved (WebKit doesn't say when it ends).
    #[cfg(target_os = "macos")]
    download_paths: RefCell<HashMap<String, std::path::PathBuf>>,
    /// Tabs whose page is parsed: hide the site's ad boxes now, before it finishes.
    pub(crate) parsed: RefCell<Vec<TabId>>,
    /// Tabs whose page finished: look for generic ad boxes and the icon.
    finished: RefCell<Vec<TabId>>,
    /// Hiding scripts worked out from a page's classes and ids, waiting to run.
    css: RefCell<Vec<(TabId, String)>>,
    /// Browser shortcuts typed inside pages.
    pub(crate) shortcuts: RefCell<Vec<Shortcut>>,
    /// Pages entering or leaving full screen.
    pub(crate) fullscreen: RefCell<Vec<(TabId, bool)>>,
    /// Pages that closed themselves with `window.close()`.
    pub(crate) closed_by_page: RefCell<Vec<TabId>>,
    /// Addresses the profile's navigation check stopped, and why.
    blocked: RefCell<Vec<(TabId, String, String)>>,
    /// Pages that couldn't load: the tab and the address.
    pub(crate) failed: RefCell<Vec<(TabId, String)>>,
    /// When pages last opened windows, to stop floods.
    pub(crate) popup_times: RefCell<Vec<Instant>>,
    pub(crate) profile: Profile,
    /// The WebView2 environment every tab of this engine uses: one browser process, and
    /// new tabs open without starting a new one. The interface's for a shared profile;
    /// for a sealed one, the environment its first tab started.
    #[cfg(windows)]
    pub(crate) environment:
        RefCell<Option<webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Environment>>,
    /// WebKit's settings for the view a page's new window is about to get; the view must
    /// be built with them so the page and its pop-up can talk.
    /// A sealed profile's cookies and storage, held in memory and shared by its tabs
    /// only; gone when the engine is.
    #[cfg(target_os = "macos")]
    store: Option<objc2::rc::Retained<objc2_web_kit::WKWebsiteDataStore>>,
    #[cfg(target_os = "macos")]
    opener_config: RefCell<Option<objc2::rc::Retained<objc2_web_kit::WKWebViewConfiguration>>>,
    /// Pop-up tab to the tab that first opened it. A pop-up's messages arrive at that
    /// tab's handler, because WebKit gives the pop-up its opener's message channel.
    #[cfg(target_os = "macos")]
    opened_by: RefCell<HashMap<TabId, TabId>>,
    /// Tabs whose page plays sound, which never sleep.
    #[cfg(target_os = "macos")]
    playing: RefCell<HashSet<TabId>>,
    /// Tabs told to load an address that hasn't started yet. WKWebView reports the new
    /// address the moment it's asked, before the browser's checks can stop it.
    #[cfg(target_os = "macos")]
    pending: RefCell<HashSet<TabId>>,
    /// The ad blocker's compiled WebKit rule list, and the tabs that have it.
    #[cfg(target_os = "macos")]
    rules: RefCell<RuleState>,
    #[cfg(target_os = "macos")]
    ruled: RefCell<HashSet<TabId>>,
}

impl Shared {
    pub(crate) fn wake(&self) {
        (self.waker)();
    }

    fn allocate(&self, url: &str) -> TabId {
        let tab = self.ids.borrow_mut().allocate();
        self.info.borrow_mut().insert(
            tab,
            TabInfo {
                url: Some(url.to_owned()),
                load: Some(LoadState::Started),
                ..TabInfo::default()
            },
        );
        tab
    }
}

/// Builds one tab's view. `url` is `None` for a view a page's new window will fill.
fn build_tab(
    shared: &Rc<Shared>,
    tab: TabId,
    url: Option<&Url>,
    visible: bool,
) -> Result<WebView, EngineError> {
    let _call = crate::hang::EngineCall::enter("build_tab");
    let load = Rc::downgrade(shared);
    let title = Rc::downgrade(shared);
    let popup = Rc::downgrade(shared);
    let check = Rc::downgrade(shared);
    // A sealed engine's first tab starts its own WebView2 browser in the profile's folder.
    let mut context = WebContext::new(shared.profile.data_dir.clone());
    #[cfg(windows)]
    let own_browser = shared.environment.borrow().is_none() && shared.profile.data_dir.is_some();
    #[cfg(not(windows))]
    let own_browser = false;
    let builder = if own_browser {
        WebViewBuilder::new_with_web_context(&mut context)
    } else {
        WebViewBuilder::new()
    };
    let mut builder = builder
        .with_bounds(rect(shared.bounds.get()))
        .with_visible(visible)
        .with_background_color(crate::page_background())
        .with_on_page_load_handler(move |event, url| {
            let Some(shared) = load.upgrade() else { return };
            let started = matches!(event, PageLoadEvent::Started);
            #[cfg(target_os = "macos")]
            {
                shared.pending.borrow_mut().remove(&tab);
                if started {
                    shared.playing.borrow_mut().remove(&tab);
                }
            }
            if let Some(info) = shared.info.borrow_mut().get_mut(&tab) {
                info.load = Some(if started {
                    LoadState::Started
                } else {
                    LoadState::Complete
                });
                if started {
                    info.crashed = None;
                }
                info.url = Some(url.clone());
            }
            if started {
                log::info!("Navigation started: {url}");
            } else {
                log::info!("Page finished: {url}");
                shared.finished.borrow_mut().push(tab);
            }
            shared.wake();
        })
        .with_document_title_changed_handler(move |text| {
            let Some(shared) = title.upgrade() else {
                return;
            };
            if let Some(info) = shared.info.borrow_mut().get_mut(&tab) {
                info.title = Some(text);
            }
            shared.wake();
        })
        .with_new_window_req_handler(move |url, features| new_window(&popup, tab, url, features))
        .with_navigation_handler(move |url| allow_navigation(&check, tab, url))
        .with_initialization_script(crate::profile::PRIVACY_SCRIPT)
        .with_initialization_script(crate::profile::POPUP_SCRIPT)
        .with_incognito(shared.profile.in_private);
    if crate::profile::youtube_ads_blocked() {
        builder =
            builder.with_initialization_script_for_main_only(crate::profile::YOUTUBE_SCRIPT, false);
    }
    let done = Rc::downgrade(shared);
    builder = builder.with_download_completed_handler(move |url, path, ok| {
        let Some(shared) = done.upgrade() else {
            return;
        };
        #[cfg(target_os = "macos")]
        let path = path.or_else(|| shared.download_paths.borrow_mut().remove(&url));
        shared.downloads.borrow_mut().push((url, path, ok));
        shared.wake();
    });
    // WebKit saves a download only with this handler: keep its place in Downloads and note
    // it. (On Windows, Edge's own download bubble stays, so there's no handler there.)
    #[cfg(target_os = "macos")]
    {
        let started = Rc::downgrade(shared);
        builder = builder.with_download_started_handler(move |url, path| {
            if let Some(shared) = started.upgrade() {
                shared.download_paths.borrow_mut().insert(url, path.clone());
            }
            true
        });
    }
    if let Some(url) = url {
        builder = builder.with_url(url.as_str());
    }
    #[cfg(target_os = "macos")]
    {
        use wry::{WebViewBuilderExtDarwin, WebViewBuilderExtMacos};
        if let Some(config) = shared.opener_config.borrow_mut().take() {
            // A page's new window: same storage and message channel as its opener.
            builder = builder.with_webview_configuration(config);
        } else if let Some(config) = sealed_config(shared) {
            builder = builder.with_webview_configuration(config);
        } else if let Some(dir) = &shared.profile.data_dir {
            // A sealed profile kept on disk gets its own WebKit store (macOS 14 and later).
            builder = builder.with_data_store_identifier(crate::mac::store_id(dir));
        }
        let messages = Rc::downgrade(shared);
        let crashed = Rc::downgrade(shared);
        builder = builder
            .with_on_web_content_process_terminate_handler(move || {
                // The page's WebKit process ended (a crash, or macOS reclaiming memory):
                // the browser reloads it, or puts a hidden tab to sleep, as on Windows.
                let Some(shared) = crashed.upgrade() else {
                    return;
                };
                log::warn!("the page in {tab} stopped (its WebKit process ended)");
                if let Some(info) = shared.info.borrow_mut().get_mut(&tab) {
                    info.crashed = Some("its WebKit process ended".to_owned());
                    info.load = None;
                }
                shared.playing.borrow_mut().remove(&tab);
                shared.wake();
            })
            .with_initialization_script_for_main_only(crate::mac::PAGE_SCRIPT, true)
            .with_ipc_handler(move |request| {
                if let Some(shared) = messages.upgrade() {
                    page_message(&shared, tab, &request.uri().to_string(), request.body());
                }
            });
    }
    #[cfg(windows)]
    {
        use wry::WebViewBuilderExtWindows;
        builder = match shared.environment.borrow().clone() {
            Some(environment) => builder.with_environment(environment),
            None => builder.with_additional_browser_args(crate::profile::browser_args(
                shared.profile.smartscreen,
                shared.profile.quiet_network,
            )),
        };
    }
    let webview = builder.build_as_child(&shared.parent).map_err(backend)?;
    #[cfg(target_os = "macos")]
    if let RuleState::Ready(_, list) = &*shared.rules.borrow() {
        add_rules(&webview, list);
        shared.ruled.borrow_mut().insert(tab);
    }
    #[cfg(windows)]
    {
        use wry::WebViewExtWindows;
        let mut environment = shared.environment.borrow_mut();
        if environment.is_none() {
            log::info!(
                "started a sealed WebView2 engine in {:?}",
                shared.profile.data_dir
            );
            *environment = Some(webview.environment());
        }
        if let Some(dir) = &shared.profile.data_dir {
            crate::win::release_spare(dir);
        }
    }
    #[cfg(windows)]
    crate::win::attach(&webview, tab, shared);
    Ok(webview)
}

/// Asks the profile's navigation check about `url`; a stopped address is reported to the
/// shell.
fn allow_navigation(shared: &Weak<Shared>, tab: TabId, url: String) -> bool {
    let Some(shared) = shared.upgrade() else {
        return true;
    };
    let Some(check) = shared.profile.navigation_check.clone() else {
        return true;
    };
    match check(&url) {
        None => true,
        Some(reason) => {
            log::info!("stopped {url}: {reason}");
            shared.blocked.borrow_mut().push((tab, url, reason));
            shared.wake();
            false
        }
    }
}

/// Where the ad blocker's WebKit rule list stands. WebKit can't ask the browser about each
/// request as WebView2 can, so on macOS ads are blocked by a list WebKit compiles from the
/// same filter lists.
#[cfg(target_os = "macos")]
#[derive(Default)]
pub(crate) enum RuleState {
    #[default]
    None,
    Loading(u64),
    Failed(u64),
    Ready(u64, objc2::rc::Retained<objc2_web_kit::WKContentRuleList>),
}

/// Names of Oxide's lists in WebKit's store; the rest of the name is the content's id.
#[cfg(target_os = "macos")]
const RULE_PREFIX: &str = "oxide-ads-";

/// Starts loading the ad blocker's rule list when there's a new one: the copy WebKit kept
/// from an earlier run, or else a fresh compile. Both answer later, on the main thread.
#[cfg(target_os = "macos")]
fn load_rules(shared: &Rc<Shared>) {
    use objc2_foundation::{NSError, NSString};
    use objc2_web_kit::{WKContentRuleList, WKContentRuleListStore};
    let Some(rule_list) = shared
        .filter
        .borrow()
        .as_ref()
        .map(|hooks| hooks.rule_list.clone())
    else {
        return;
    };
    let Some((id, json)) = rule_list() else {
        return;
    };
    match &*shared.rules.borrow() {
        RuleState::Loading(current) | RuleState::Failed(current) | RuleState::Ready(current, _)
            if *current == id =>
        {
            return;
        }
        _ => {}
    }
    let Some(mtm) = objc2::MainThreadMarker::new() else {
        return;
    };
    // SAFETY: called on the main thread, as the marker shows.
    let Some(store) = (unsafe { WKContentRuleListStore::defaultStore(mtm) }) else {
        return;
    };
    *shared.rules.borrow_mut() = RuleState::Loading(id);
    let name = NSString::from_str(&format!("{RULE_PREFIX}{id:016x}"));
    let weak = Rc::downgrade(shared);
    let started = Instant::now();
    let found = block2::RcBlock::new(move |list: *mut WKContentRuleList, _: *mut NSError| {
        let Some(shared) = weak.upgrade() else {
            return;
        };
        // SAFETY: WebKit passes a valid list, or null when it has none by that name.
        match unsafe { objc2::rc::Retained::retain(list) } {
            Some(list) => rules_ready(&shared, id, list, started, "kept from before"),
            None => compile_rules(&shared, id, &json, started),
        }
    });
    // SAFETY: valid arguments; WebKit calls the block once, on the main thread.
    unsafe {
        store.lookUpContentRuleListForIdentifier_completionHandler(Some(&name), Some(&found))
    };
}

#[cfg(target_os = "macos")]
fn compile_rules(shared: &Rc<Shared>, id: u64, json: &str, started: Instant) {
    use objc2_foundation::{NSError, NSString};
    use objc2_web_kit::{WKContentRuleList, WKContentRuleListStore};
    if !matches!(*shared.rules.borrow(), RuleState::Loading(current) if current == id) {
        return;
    }
    let Some(mtm) = objc2::MainThreadMarker::new() else {
        return;
    };
    // SAFETY: called on the main thread, as the marker shows.
    let Some(store) = (unsafe { WKContentRuleListStore::defaultStore(mtm) }) else {
        return;
    };
    let name = NSString::from_str(&format!("{RULE_PREFIX}{id:016x}"));
    let text = NSString::from_str(json);
    let weak = Rc::downgrade(shared);
    let done = block2::RcBlock::new(move |list: *mut WKContentRuleList, error: *mut NSError| {
        let Some(shared) = weak.upgrade() else {
            return;
        };
        // SAFETY: WebKit passes a valid list, or null and an error.
        match unsafe { objc2::rc::Retained::retain(list) } {
            Some(list) => {
                rules_ready(&shared, id, list, started, "compiled");
                forget_old_rules(id);
            }
            None => {
                // SAFETY: a valid error or null.
                let reason = unsafe { error.as_ref() }
                    .map(|error| error.localizedDescription().to_string())
                    .unwrap_or_default();
                log::warn!("WebKit couldn't compile the ad block list: {reason}");
                *shared.rules.borrow_mut() = RuleState::Failed(id);
            }
        }
    });
    // SAFETY: valid arguments; WebKit calls the block once, on the main thread.
    unsafe {
        store.compileContentRuleListForIdentifier_encodedContentRuleList_completionHandler(
            Some(&name),
            Some(&text),
            Some(&done),
        );
    }
}

#[cfg(target_os = "macos")]
fn rules_ready(
    shared: &Shared,
    id: u64,
    list: objc2::rc::Retained<objc2_web_kit::WKContentRuleList>,
    started: Instant,
    how: &str,
) {
    if !matches!(*shared.rules.borrow(), RuleState::Loading(current) if current == id) {
        return;
    }
    log::info!(
        "Ad blocking on the network ready ({how}, {} ms)",
        started.elapsed().as_millis()
    );
    *shared.rules.borrow_mut() = RuleState::Ready(id, list);
    shared.ruled.borrow_mut().clear();
    shared.wake();
}

/// Removes the lists older runs compiled, so WebKit's store keeps only the current one.
#[cfg(target_os = "macos")]
fn forget_old_rules(current: u64) {
    use objc2_foundation::{NSArray, NSError, NSString};
    use objc2_web_kit::WKContentRuleListStore;
    let Some(mtm) = objc2::MainThreadMarker::new() else {
        return;
    };
    let keep = format!("{RULE_PREFIX}{current:016x}");
    let listed = block2::RcBlock::new(move |names: *mut NSArray<NSString>| {
        let Some(mtm) = objc2::MainThreadMarker::new() else {
            return;
        };
        // SAFETY: a valid array or null; called on the main thread.
        let (Some(names), Some(store)) = (unsafe { names.as_ref() }, unsafe {
            WKContentRuleListStore::defaultStore(mtm)
        }) else {
            return;
        };
        for name in names.iter() {
            let text = name.to_string();
            if text.starts_with(RULE_PREFIX) && text != keep {
                let removed = block2::RcBlock::new(|_: *mut NSError| {});
                // SAFETY: valid arguments.
                unsafe {
                    store.removeContentRuleListForIdentifier_completionHandler(
                        Some(&name),
                        Some(&removed),
                    );
                }
            }
        }
    });
    // SAFETY: called on the main thread, as the marker shows; valid block.
    unsafe {
        if let Some(store) = WKContentRuleListStore::defaultStore(mtm) {
            store.getAvailableContentRuleListIdentifiers(Some(&listed));
        }
    }
}

/// Puts the rule list on a tab's page (and any pop-up sharing its settings).
#[cfg(target_os = "macos")]
fn add_rules(webview: &WebView, list: &objc2_web_kit::WKContentRuleList) {
    use wry::WebViewExtMacOS;
    // SAFETY: plain WebKit calls on the main thread, where views live.
    unsafe {
        let controller = webview.webview().configuration().userContentController();
        controller.removeAllContentRuleLists();
        controller.addContentRuleList(list);
    }
}

/// The in-memory store a sealed profile's tabs share (Bank, Private): nothing reaches the
/// disk, and the profile's tabs see each other's sign-ins but no other profile's.
#[cfg(target_os = "macos")]
fn sealed_store(
    profile: &Profile,
) -> Option<objc2::rc::Retained<objc2_web_kit::WKWebsiteDataStore>> {
    let mtm = objc2::MainThreadMarker::new()?;
    // SAFETY: called on the main thread, as the marker shows.
    profile
        .in_private
        .then(|| unsafe { objc2_web_kit::WKWebsiteDataStore::nonPersistentDataStore(mtm) })
}

/// WebKit settings for a new tab of a sealed profile, pointing at its shared store.
#[cfg(target_os = "macos")]
fn sealed_config(
    shared: &Shared,
) -> Option<objc2::rc::Retained<objc2_web_kit::WKWebViewConfiguration>> {
    let store = shared.store.as_ref()?;
    let mtm = objc2::MainThreadMarker::new()?;
    // SAFETY: plain WebKit calls on the main thread, as the marker shows.
    unsafe {
        let config = objc2_web_kit::WKWebViewConfiguration::new(mtm);
        config.setWebsiteDataStore(store);
        Some(config)
    }
}

/// A page's report from [`crate::mac::PAGE_SCRIPT`], arriving at `tab`'s handler from
/// `tab` itself or from a pop-up it opened (`from` is the sending page's address).
#[cfg(target_os = "macos")]
fn page_message(shared: &Shared, tab: TabId, from: &str, body: &str) {
    use crate::mac::PageMessage;
    let Some(message) = crate::mac::page_message(body) else {
        return;
    };
    // Which page sent it: `tab`, or the one of its pop-ups showing that address.
    let sender = |popups_only: bool| {
        let opened_by = shared.opened_by.borrow();
        let info = shared.info.borrow();
        let mut popups: Vec<TabId> = opened_by
            .iter()
            .filter(|&(_, root)| *root == tab)
            .map(|(popup, _)| *popup)
            .collect();
        popups.sort();
        let same = |t: &TabId| {
            info.get(t)
                .and_then(|i| i.url.as_deref())
                .is_some_and(|url| url.trim_end_matches('/') == from.trim_end_matches('/'))
        };
        if let Some(popup) = popups.iter().rev().find(|t| same(t)) {
            return Some(*popup);
        }
        if !popups_only && (popups.is_empty() || same(&tab)) {
            return Some(tab);
        }
        // One pop-up and no match: it's the only page that can ask to close.
        (popups_only && popups.len() == 1).then(|| popups[0])
    };
    match message {
        PageMessage::Key(shortcut) => shared.shortcuts.borrow_mut().push(shortcut),
        PageMessage::Sound(on) => {
            let Some(page) = sender(false) else { return };
            if on {
                shared.playing.borrow_mut().insert(page);
            } else {
                shared.playing.borrow_mut().remove(&page);
            }
            return;
        }
        PageMessage::Close => {
            let Some(popup) = sender(true) else {
                log::info!("a page at {from} asked to close, but no pop-up shows it");
                return;
            };
            shared.closed_by_page.borrow_mut().push(popup);
        }
    }
    shared.wake();
}

/// A page asked for a new window. The new window becomes a tab of ours that keeps its
/// link to the page that opened it, so sign-in popups (banks, "Sign in with Google") can
/// report back. Where that can't be done it opens as a plain new tab.
/// At most this many page-opened windows in [`POPUP_WINDOW`]; more are stopped.
/// Loose enough for someone opening links in new tabs as fast as they can click.
const POPUP_LIMIT: usize = 6;
const POPUP_WINDOW: Duration = Duration::from_secs(1);

fn new_window(
    shared: &Weak<Shared>,
    opener: TabId,
    url: String,
    features: NewWindowFeatures,
) -> NewWindowResponse {
    let Some(shared) = shared.upgrade() else {
        return NewWindowResponse::Deny;
    };
    // A page may open a few windows (a sign-in pop-up, a link in a new tab), not a flood.
    {
        let now = Instant::now();
        let mut recent = shared.popup_times.borrow_mut();
        recent.retain(|at| now.duration_since(*at) < POPUP_WINDOW);
        if recent.len() >= POPUP_LIMIT {
            log::warn!("tab {opener} tried to open too many windows; stopped {url}");
            return NewWindowResponse::Deny;
        }
        recent.push(now);
    }
    #[cfg(not(target_os = "macos"))]
    let _ = (opener, &features);
    #[cfg(target_os = "macos")]
    {
        use wry::WebViewExtMacOS;
        let root = shared
            .opened_by
            .borrow()
            .get(&opener)
            .copied()
            .unwrap_or(opener);
        *shared.opener_config.borrow_mut() = Some(features.opener.target_configuration.clone());
        let tab = shared.allocate(&url);
        let built = build_tab(&shared, tab, None, false);
        shared.opener_config.borrow_mut().take();
        match built {
            Ok(webview) => {
                let view = objc2::rc::Retained::into_super(webview.webview());
                shared.opened_by.borrow_mut().insert(tab, root);
                shared.adopted.borrow_mut().push((tab, webview));
                shared.wake();
                return NewWindowResponse::Create { webview: view };
            }
            Err(error) => {
                log::warn!("making a tab for a page's new window: {error}");
                shared.info.borrow_mut().remove(&tab);
            }
        }
    }
    #[cfg(windows)]
    if shared.environment.borrow().is_some() {
        use wry::WebViewExtWindows;
        let tab = shared.allocate(&url);
        match build_tab(&shared, tab, None, false) {
            Ok(webview) => {
                let core = webview.webview();
                shared.adopted.borrow_mut().push((tab, webview));
                shared.wake();
                return NewWindowResponse::Create { webview: core };
            }
            Err(error) => {
                log::warn!("making a tab for a page's new window: {error}");
                shared.info.borrow_mut().remove(&tab);
            }
        }
    }
    shared.popups.borrow_mut().push(url);
    shared.wake();
    NewWindowResponse::Deny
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

/// The system webview engine. Lives on the UI thread.
pub struct SystemEngine {
    shared: Rc<Shared>,
    visible: bool,
    order: TabOrder,
    webviews: HashMap<TabId, WebView>,
    next_script: u64,
    pending_scripts: HashMap<u64, ScriptCallback>,
    script_tx: Sender<(u64, String)>,
    script_rx: Receiver<(u64, String)>,
    events: Vec<EngineEvent>,
    /// Hidden tabs, and since when.
    hidden_since: HashMap<TabId, Instant>,
    /// Hidden tabs WebView2 was asked to suspend.
    suspended: HashSet<TabId>,
    suspend_after: Option<Duration>,
    /// The tab whose view shows now, if any.
    shown: Option<TabId>,
    /// A new tab made hidden, waiting for its page to draw before it shows: since when,
    /// and whether it takes keyboard focus once shown. The tab that showed before stays
    /// up meanwhile, so the window never shows an empty view.
    revealing: Option<(TabId, Instant, bool)>,
    /// Whether new tabs wait for their page before they show (the self-test turns this
    /// off to measure the difference).
    reveal_when_ready: bool,
}

/// The longest a new tab stays hidden waiting for its page; slow pages show their
/// background colour after this, like any loading page.
const REVEAL_WAIT: Duration = Duration::from_millis(600);

impl SystemEngine {
    /// Creates the engine. Tab views are made on demand, one per tab, and share the
    /// interface view's browser process.
    ///
    /// # Safety
    ///
    /// `parent` must be a valid window handle (an `HWND` on Windows, an `NSView` on macOS)
    /// that stays alive for as long as this engine exists.
    pub unsafe fn new(
        parent: RawWindowHandle,
        bounds: Bounds,
        waker: Waker,
        chrome: &ChromeView,
        profile: Profile,
    ) -> Result<Self, EngineError> {
        #[cfg(not(windows))]
        let _ = chrome;
        #[cfg(windows)]
        let environment = match &profile.data_dir {
            None => Some(chrome.environment()),
            Some(dir) => crate::win::take_warm(dir),
        };
        let suspend_after = profile.suspend_after;
        let (script_tx, script_rx) = mpsc::channel();
        #[cfg(target_os = "macos")]
        let store = sealed_store(&profile);
        let shared = Rc::new(Shared {
            parent: Parent(parent),
            waker,
            ids: RefCell::default(),
            info: RefCell::default(),
            bounds: Cell::new(bounds),
            filter: RefCell::default(),
            adopted: RefCell::default(),
            popups: RefCell::default(),
            parsed: RefCell::default(),
            finished: RefCell::default(),
            css: RefCell::default(),
            shortcuts: RefCell::default(),
            fullscreen: RefCell::default(),
            closed_by_page: RefCell::default(),
            blocked: RefCell::default(),
            failed: RefCell::default(),
            popup_times: RefCell::default(),
            downloads: RefCell::default(),
            #[cfg(target_os = "macos")]
            download_paths: RefCell::default(),
            profile,
            #[cfg(windows)]
            environment: RefCell::new(environment),
            #[cfg(target_os = "macos")]
            store,
            #[cfg(target_os = "macos")]
            opener_config: RefCell::default(),
            #[cfg(target_os = "macos")]
            opened_by: RefCell::default(),
            #[cfg(target_os = "macos")]
            playing: RefCell::default(),
            #[cfg(target_os = "macos")]
            pending: RefCell::default(),
            #[cfg(target_os = "macos")]
            rules: RefCell::default(),
            #[cfg(target_os = "macos")]
            ruled: RefCell::default(),
        });
        Ok(Self {
            shared,
            visible: true,
            order: TabOrder::default(),
            webviews: HashMap::new(),
            next_script: 0,
            pending_scripts: HashMap::new(),
            script_tx,
            script_rx,
            events: Vec::new(),
            hidden_since: HashMap::new(),
            suspended: HashSet::new(),
            suspend_after,
            shown: None,
            revealing: None,
            reveal_when_ready: true,
        })
    }

    /// Turns on ad blocking. WebView2 asks about each request; on macOS WebKit blocks from
    /// the compiled rule list, which every tab gets once it's ready. Hiding ad boxes works
    /// the same on both.
    pub fn set_filter_hooks(&mut self, hooks: FilterHooks) {
        *self.shared.filter.borrow_mut() = Some(hooks);
    }

    /// Gives every tab the ad blocker's WebKit rule list once it has compiled, and starts
    /// loading a new one when the lists change.
    #[cfg(target_os = "macos")]
    fn apply_rules(&self) {
        load_rules(&self.shared);
        let rules = self.shared.rules.borrow();
        let RuleState::Ready(_, list) = &*rules else {
            return;
        };
        let mut ruled = self.shared.ruled.borrow_mut();
        for (tab, webview) in &self.webviews {
            if ruled.insert(*tab) {
                add_rules(webview, list);
            }
        }
    }

    /// Whether ad requests are being stopped: on macOS once WebKit has the compiled rule
    /// list; elsewhere whenever the ad blocker's own lists are ready.
    pub fn network_blocking_ready(&self) -> bool {
        #[cfg(target_os = "macos")]
        return matches!(*self.shared.rules.borrow(), RuleState::Ready(..));
        #[cfg(not(target_os = "macos"))]
        true
    }

    fn page_url(&self, tab: TabId) -> Option<String> {
        self.shared
            .info
            .borrow()
            .get(&tab)
            .and_then(|info| info.url.clone())
    }

    /// Hides the site's own ad boxes as soon as the page is parsed.
    fn hide_site_ads(&self, tab: TabId) {
        let Some(filter) = self.shared.filter.borrow().clone() else {
            return;
        };
        let (Some(url), Some(webview)) = (self.page_url(tab), self.webviews.get(&tab)) else {
            return;
        };
        if let Some(script) = (filter.site_script)(&url) {
            let _ = webview.evaluate_script(&script);
        }
    }

    /// Hides the boxes the generic rules mark as ads, from the classes and ids on the
    /// finished page.
    fn hide_generic_ads(&mut self, tab: TabId) {
        let Some(filter) = self.shared.filter.borrow().clone() else {
            return;
        };
        let Some(url) = self.page_url(tab) else {
            return;
        };
        let shared = Rc::downgrade(&self.shared);
        let collected = self.evaluate_script(
            tab,
            filter.collect_script,
            Box::new(move |result| {
                let Some(shared) = shared.upgrade() else {
                    return;
                };
                if let Ok(found) = result
                    && let Some(script) = (filter.generic_script)(&url, &found)
                {
                    shared.css.borrow_mut().push((tab, script));
                    shared.wake();
                }
            }),
        );
        if let Err(error) = collected {
            log::debug!("looking for ad boxes in {tab}: {error}");
        }
    }

    fn webview(&self, tab: TabId) -> Result<&WebView, EngineError> {
        self.webviews.get(&tab).ok_or(EngineError::NoSuchTab(tab))
    }

    /// Shows `tab` (if the engine is visible) and hides the rest. Hidden tabs tell
    /// WebView2 to keep their memory low, and are suspended later in [`Self::tidy`].
    fn show_only(&mut self, tab: Option<TabId>) {
        if let Some((waiting, _, _)) = self.revealing {
            if tab == Some(waiting) && self.visible {
                // Still drawing: whatever shows now stays until it's ready.
                return;
            }
            if tab != Some(waiting) {
                self.revealing = None;
            }
        }
        self.show_now(tab, true);
    }

    /// Shows `tab` at once, with keyboard focus if `focus`, and hides the rest.
    fn show_now(&mut self, tab: Option<TabId>, focus: bool) {
        let now = Instant::now();
        self.shown = if self.visible { tab } else { None };
        // Show the new tab first and hide the rest after, so no frame shows no tab at all.
        let mut views: Vec<_> = self.webviews.iter().collect();
        views.sort_by_key(|(id, _)| Some(**id) != tab);
        for (id, webview) in views {
            let show = self.visible && Some(*id) == tab;
            if let Err(error) = webview.set_visible(show) {
                log::warn!("set_visible({show}) on {id}: {error}");
            }
            #[cfg(windows)]
            crate::win::set_low_memory(webview, !show);
            if show {
                self.hidden_since.remove(id);
                self.suspended.remove(id);
                if focus {
                    let _ = webview.focus();
                }
            } else {
                self.hidden_since.entry(*id).or_insert(now);
            }
        }
    }

    /// Where the views go, in the window.
    pub fn bounds(&self) -> Bounds {
        self.shared.bounds.get()
    }

    /// The tab whose view is on screen, if any.
    pub fn shown_tab(&self) -> Option<TabId> {
        self.shown
    }

    /// Whether the engine's views are shown at all (the mode is on screen).
    pub fn is_visible(&self) -> bool {
        self.visible
    }

    /// True unless a new tab is still waiting for its page before it shows.
    pub fn revealed(&self) -> bool {
        self.revealing.is_none()
    }

    /// Whether new tabs wait, hidden, for their page to draw before they show. On by
    /// default; the self-test turns it off to measure the flash it prevents.
    pub fn set_reveal_when_ready(&mut self, on: bool) {
        self.reveal_when_ready = on;
    }

    /// Shows the waiting tab once its page has drawn something, or after [`REVEAL_WAIT`].
    fn reveal_if_ready(&mut self) {
        let Some((tab, since, focus)) = self.revealing else {
            return;
        };
        let ready = since.elapsed() >= REVEAL_WAIT
            || self.shared.info.borrow().get(&tab).is_none_or(|info| {
                info.crashed.is_some()
                    || matches!(
                        info.load,
                        Some(LoadState::HeadParsed | LoadState::Complete | LoadState::Stopped)
                    )
            });
        if !ready {
            return;
        }
        self.revealing = None;
        log::debug!("tab {tab} shows after {} ms", since.elapsed().as_millis());
        if self.order.active() == Some(tab) {
            self.show_now(Some(tab), focus);
        }
    }

    /// Repaints every tab's background in the current theme (see [`crate::set_dark_theme`]).
    pub fn apply_theme(&self) {
        let colour = crate::page_background();
        for webview in self.webviews.values() {
            let _ = webview.set_background_color(colour);
        }
    }

    /// How many tabs are suspended now.
    pub fn suspended_count(&self) -> usize {
        self.suspended.len()
    }

    /// Suspends tabs that have been hidden for a while and aren't playing sound. Call
    /// now and then (the browser does every 30 seconds). Returns how many were suspended.
    pub fn tidy(&mut self) -> usize {
        let Some(after) = self.suspend_after else {
            return 0;
        };
        let now = Instant::now();
        let due: Vec<TabId> = self
            .hidden_since
            .iter()
            .filter(|(tab, since)| {
                now.duration_since(**since) >= after && !self.suspended.contains(tab)
            })
            .map(|(tab, _)| *tab)
            .collect();
        let mut count = 0;
        for tab in due {
            let Some(webview) = self.webviews.get(&tab) else {
                continue;
            };
            if self.suspend(webview, tab) {
                count += 1;
                self.suspended.insert(tab);
            }
        }
        count
    }

    /// Suspends one hidden tab unless it's playing sound. Returns whether it asked.
    #[cfg(windows)]
    fn suspend(&self, webview: &WebView, tab: TabId) -> bool {
        if crate::win::playing_audio(webview) == Some(true) {
            return false;
        }
        crate::win::suspend(webview, tab);
        true
    }

    /// WebKit has no suspend call; macOS already slows down hidden views by itself.
    #[cfg(not(windows))]
    fn suspend(&self, _webview: &WebView, _tab: TabId) -> bool {
        false
    }

    /// Takes a view made for a page's new window into the tab list and shows it.
    fn adopt(&mut self, tab: TabId, webview: WebView) {
        let _ = webview.set_bounds(rect(self.shared.bounds.get()));
        self.webviews.insert(tab, webview);
        self.order.push_and_activate(tab);
        self.show_only(Some(tab));
        self.events.push(EngineEvent::TabOpenedByPage(tab));
    }
}

impl Engine for SystemEngine {
    fn open_tab(&mut self, url: &Url) -> Result<TabId, EngineError> {
        let tab = self.shared.allocate(url.as_str());
        let wait = self.reveal_when_ready;
        let webview = match build_tab(&self.shared, tab, Some(url), self.visible && !wait) {
            Ok(webview) => webview,
            Err(error) => {
                self.shared.info.borrow_mut().remove(&tab);
                return Err(error);
            }
        };
        self.webviews.insert(tab, webview);
        #[cfg(target_os = "macos")]
        self.shared.pending.borrow_mut().insert(tab);
        self.order.push_and_activate(tab);
        if wait {
            // Made hidden: it shows once its page has drawn (see `reveal_if_ready`).
            self.revealing = Some((tab, Instant::now(), false));
            self.hidden_since.entry(tab).or_insert_with(Instant::now);
        } else {
            self.show_only(Some(tab));
        }
        Ok(tab)
    }

    fn close_tab(&mut self, tab: TabId) -> Result<(), EngineError> {
        let _call = crate::hang::EngineCall::enter("close_tab");
        // Dropping the wry WebView closes its WebView2 controller; WebView2 then frees the
        // renderer process if no other tab uses it.
        let webview = self
            .webviews
            .remove(&tab)
            .ok_or(EngineError::NoSuchTab(tab))?;
        if self.revealing.is_some_and(|(waiting, _, _)| waiting == tab) {
            self.revealing = None;
        }
        if self.shown == Some(tab) {
            self.shown = None;
        }
        // The next tab shows before this one goes, so the window never shows bare for a
        // frame between them.
        if let Some(next) = self.order.remove(tab) {
            self.show_only(Some(next));
        }
        drop(webview);
        self.shared.info.borrow_mut().remove(&tab);
        #[cfg(target_os = "macos")]
        {
            self.shared.opened_by.borrow_mut().remove(&tab);
            self.shared.playing.borrow_mut().remove(&tab);
            self.shared.pending.borrow_mut().remove(&tab);
            self.shared.ruled.borrow_mut().remove(&tab);
        }
        self.hidden_since.remove(&tab);
        self.suspended.remove(&tab);
        Ok(())
    }

    fn navigate(&mut self, tab: TabId, url: &Url) -> Result<(), EngineError> {
        self.webview(tab)?.load_url(url.as_str()).map_err(backend)?;
        #[cfg(target_os = "macos")]
        self.shared.pending.borrow_mut().insert(tab);
        Ok(())
    }

    fn reload(&mut self, tab: TabId) -> Result<(), EngineError> {
        if let Some(info) = self.shared.info.borrow_mut().get_mut(&tab) {
            info.crashed = None;
        }
        self.webview(tab)?.reload().map_err(backend)
    }

    fn go_back(&mut self, tab: TabId) -> Result<(), EngineError> {
        self.webview(tab)?.go_back().map_err(backend)
    }

    fn go_forward(&mut self, tab: TabId) -> Result<(), EngineError> {
        self.webview(tab)?.go_forward().map_err(backend)
    }

    fn focus(&mut self) {
        let active = self.order.active();
        if let Some((tab, _, focus)) = self.revealing.as_mut()
            && Some(*tab) == active
        {
            *focus = true;
            return;
        }
        if let Some(webview) = self.order.active().and_then(|tab| self.webviews.get(&tab)) {
            let _ = webview.focus();
        }
    }

    fn take_events(&mut self) -> Vec<EngineEvent> {
        std::mem::take(&mut self.events)
    }

    fn activate(&mut self, tab: TabId) -> Result<(), EngineError> {
        let _call = crate::hang::EngineCall::enter("activate");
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
        let _call = crate::hang::EngineCall::enter("tab_info");
        let mut info = self.shared.info.borrow().get(&tab).cloned()?;
        #[cfg(target_os = "macos")]
        let pending = self.shared.pending.borrow().contains(&tab);
        #[cfg(not(target_os = "macos"))]
        let pending = false;
        if let Some(webview) = self.webviews.get(&tab) {
            if let Ok(url) = webview.url()
                && !url.is_empty()
                && !pending
            {
                info.url = Some(url);
            }
            info.can_go_back = webview.can_go_back().unwrap_or(false);
            info.can_go_forward = webview.can_go_forward().unwrap_or(false);
        }
        Some(info)
    }

    fn set_bounds(&mut self, bounds: Bounds) {
        let _call = crate::hang::EngineCall::enter("set_bounds");
        self.shared.bounds.set(bounds);
        let rect = rect(bounds);
        for (id, webview) in &self.webviews {
            if let Err(error) = webview.set_bounds(rect) {
                log::warn!("set_bounds on {id}: {error}");
            }
        }
    }

    fn set_visible(&mut self, visible: bool) {
        let _call = crate::hang::EngineCall::enter("set_visible");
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
        let waker = self.shared.waker.clone();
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
        #[cfg(target_os = "macos")]
        {
            // The page script reports sound; a tab that plays any stays awake.
            let _ = webview;
            !self.shared.playing.borrow().contains(&tab)
        }
    }

    fn pump(&mut self) {
        crate::hang::note("pump");
        #[cfg(target_os = "macos")]
        self.apply_rules();
        self.reveal_if_ready();
        let adopted = std::mem::take(&mut *self.shared.adopted.borrow_mut());
        for (tab, webview) in adopted {
            self.adopt(tab, webview);
        }
        let popups = std::mem::take(&mut *self.shared.popups.borrow_mut());
        for url in popups {
            match Url::parse(&url) {
                Ok(url) => match self.open_tab(&url) {
                    Ok(tab) => self.events.push(EngineEvent::TabOpenedByPage(tab)),
                    Err(error) => log::warn!("opening {url} for a page: {error}"),
                },
                Err(error) => log::warn!("page asked to open `{url}`: {error}"),
            }
        }
        let downloads = std::mem::take(&mut *self.shared.downloads.borrow_mut());
        for (url, path, ok) in downloads {
            self.events
                .push(EngineEvent::DownloadFinished { url, path, ok });
        }
        let closed = std::mem::take(&mut *self.shared.closed_by_page.borrow_mut());
        for tab in closed {
            if self.close_tab(tab).is_ok() {
                self.events.push(EngineEvent::TabClosedByPage(tab));
            }
        }
        let shortcuts = std::mem::take(&mut *self.shared.shortcuts.borrow_mut());
        self.events
            .extend(shortcuts.into_iter().map(EngineEvent::Shortcut));
        let blocked = std::mem::take(&mut *self.shared.blocked.borrow_mut());
        for (tab, url, reason) in blocked {
            self.events
                .push(EngineEvent::NavigationBlocked { tab, url, reason });
        }
        let failed = std::mem::take(&mut *self.shared.failed.borrow_mut());
        for (tab, url) in failed {
            self.events.push(EngineEvent::LoadFailed { tab, url });
        }
        let fullscreen = std::mem::take(&mut *self.shared.fullscreen.borrow_mut());
        for (tab, on) in fullscreen {
            // Only the page on screen may take the whole window.
            if !on || Some(tab) == self.order.active() {
                self.events.push(EngineEvent::Fullscreen(on));
            }
        }

        let parsed = std::mem::take(&mut *self.shared.parsed.borrow_mut());
        for tab in parsed {
            self.hide_site_ads(tab);
        }
        let finished = std::mem::take(&mut *self.shared.finished.borrow_mut());
        for &tab in &finished {
            // WebKit reports no "parsed" step, so the site's rules wait for the finish.
            #[cfg(not(windows))]
            self.hide_site_ads(tab);
            self.hide_generic_ads(tab);
        }
        let css = std::mem::take(&mut *self.shared.css.borrow_mut());
        for (tab, script) in css {
            if let Some(webview) = self.webviews.get(&tab) {
                let _ = webview.evaluate_script(&script);
            }
        }
        for tab in finished {
            let shared = Rc::downgrade(&self.shared);
            let lookup = self.evaluate_script(
                tab,
                FAVICON_SCRIPT,
                Box::new(move |result| {
                    let Some(shared) = shared.upgrade() else {
                        return;
                    };
                    let icon = result.ok().as_deref().and_then(usable_icon_url);
                    if let Some(entry) = shared.info.borrow_mut().get_mut(&tab) {
                        entry.favicon = icon;
                    }
                }),
            );
            if let Err(error) = lookup {
                log::debug!("looking up the icon of {tab}: {error}");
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

fn backend(error: wry::Error) -> EngineError {
    EngineError::Backend(error.to_string())
}

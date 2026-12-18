//! WebView2-only extras that wry doesn't expose: browser shortcuts typed inside a page,
//! whether a page is playing sound, ad blocking, full screen, crashes, `window.close()`,
//! and keeping hidden tabs' memory and CPU low. These use the WebView2 COM API on the
//! controller wry gives us, so they live here rather than in `crates/platform`.

use std::cell::RefCell;
use std::rc::Rc;

use engine_api::Shortcut;
use engine_api::{LoadState, TabId};
use webview2_com::Microsoft::Web::WebView2::Win32::{
    COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN, COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN,
    COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW, COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL,
    COREWEBVIEW2_PHYSICAL_KEY_STATUS, COREWEBVIEW2_PROCESS_FAILED_KIND,
    COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED,
    COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED,
    COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_UNRESPONSIVE,
    COREWEBVIEW2_TRACKING_PREVENTION_LEVEL_BALANCED, COREWEBVIEW2_TRACKING_PREVENTION_LEVEL_BASIC,
    COREWEBVIEW2_TRACKING_PREVENTION_LEVEL_STRICT, COREWEBVIEW2_WEB_ERROR_STATUS,
    COREWEBVIEW2_WEB_ERROR_STATUS_CONNECTION_ABORTED,
    COREWEBVIEW2_WEB_ERROR_STATUS_OPERATION_CANCELED, COREWEBVIEW2_WEB_RESOURCE_CONTEXT,
    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL, ICoreWebView2_2, ICoreWebView2_3, ICoreWebView2_8,
    ICoreWebView2_13, ICoreWebView2_19, ICoreWebView2Profile3, ICoreWebView2Profile7,
    ICoreWebView2Settings4,
};
use webview2_com::{
    AcceleratorKeyPressedEventHandler, ContainsFullScreenElementChangedEventHandler,
    DOMContentLoadedEventHandler, NavigationCompletedEventHandler, ProcessFailedEventHandler,
    ProfileAddBrowserExtensionCompletedHandler, TrySuspendCompletedHandler,
    WebResourceRequestedEventHandler, WindowCloseRequestedEventHandler, take_pwstr,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_CONTROL, VK_MENU, VK_SHIFT};
use windows::core::Interface;
use windows::core::{PWSTR, w};
use wry::{WebView, WebViewExtWindows};

use crate::imp::{Shared, Waker};
use crate::keys::shortcut_for_virtual_key;

fn held(key: windows::Win32::UI::Input::KeyboardAndMouse::VIRTUAL_KEY) -> bool {
    // SAFETY: GetKeyState only reads this thread's keyboard state.
    unsafe { GetKeyState(i32::from(key.0)) < 0 }
}

/// Catches browser shortcuts (Ctrl+T, Ctrl+L, Alt+Left...) before the page sees them and
/// queues them for the shell. A page can't fake these: they come from WebView2's own
/// keyboard handling, not from script.
pub(crate) fn watch_shortcuts(webview: &WebView, queue: ShortcutSink, waker: Waker) {
    let controller = webview.controller();
    let handler = AcceleratorKeyPressedEventHandler::create(Box::new(move |_, args| {
        let Some(args) = args else { return Ok(()) };
        let mut kind = Default::default();
        let mut vk = 0u32;
        let mut status = COREWEBVIEW2_PHYSICAL_KEY_STATUS::default();
        // SAFETY: `args` is a live event-args object for the duration of this callback,
        // and each out-pointer points at a local of the right type.
        unsafe {
            args.KeyEventKind(&mut kind)?;
            args.VirtualKey(&mut vk)?;
            args.PhysicalKeyStatus(&mut status)?;
        }
        if kind != COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN
            && kind != COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN
        {
            return Ok(());
        }
        let Some(shortcut) =
            shortcut_for_virtual_key(vk, held(VK_CONTROL), held(VK_MENU), held(VK_SHIFT))
        else {
            return Ok(());
        };
        // SAFETY: as above.
        unsafe { args.SetHandled(true)? };
        // Holding Ctrl+T or Ctrl+W would otherwise open or close a tab per key repeat.
        let repeat = status.WasKeyDown.as_bool();
        if repeat && matches!(shortcut, Shortcut::NewTab | Shortcut::CloseTab) {
            return Ok(());
        }
        (queue.0)(shortcut);
        waker();
        Ok(())
    }));
    let mut token = 0i64;
    // SAFETY: `controller` is wry's live controller for this webview; WebView2 keeps the
    // handler alive until the controller closes.
    if let Err(error) = unsafe { controller.add_AcceleratorKeyPressed(&handler, &mut token) } {
        log::warn!("can't watch shortcuts in a WebView2 page: {error}");
    }
}

/// True when the page in `webview` is playing sound. `None` when WebView2 is too old to
/// say (before 1.0.1072).
pub(crate) fn playing_audio(webview: &WebView) -> Option<bool> {
    let controller = webview.controller();
    // SAFETY: plain COM calls on wry's live controller and the webview it owns.
    unsafe {
        let core = controller.CoreWebView2().ok()?;
        let core8: ICoreWebView2_8 = core.cast().ok()?;
        let mut playing = windows::core::BOOL::default();
        core8.IsDocumentPlayingAudio(&mut playing).ok()?;
        Some(playing.as_bool())
    }
}

/// WebView2's name for a kind of request, in the words the filter lists use.
fn context_name(context: COREWEBVIEW2_WEB_RESOURCE_CONTEXT) -> &'static str {
    use webview2_com::Microsoft::Web::WebView2::Win32 as wv;
    let names = [
        (wv::COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT, "document"),
        (
            wv::COREWEBVIEW2_WEB_RESOURCE_CONTEXT_STYLESHEET,
            "stylesheet",
        ),
        (wv::COREWEBVIEW2_WEB_RESOURCE_CONTEXT_IMAGE, "image"),
        (wv::COREWEBVIEW2_WEB_RESOURCE_CONTEXT_MEDIA, "media"),
        (wv::COREWEBVIEW2_WEB_RESOURCE_CONTEXT_FONT, "font"),
        (wv::COREWEBVIEW2_WEB_RESOURCE_CONTEXT_SCRIPT, "script"),
        (
            wv::COREWEBVIEW2_WEB_RESOURCE_CONTEXT_XML_HTTP_REQUEST,
            "xmlhttprequest",
        ),
        (
            wv::COREWEBVIEW2_WEB_RESOURCE_CONTEXT_FETCH,
            "xmlhttprequest",
        ),
        (
            wv::COREWEBVIEW2_WEB_RESOURCE_CONTEXT_EVENT_SOURCE,
            "xmlhttprequest",
        ),
        (wv::COREWEBVIEW2_WEB_RESOURCE_CONTEXT_WEBSOCKET, "websocket"),
        (wv::COREWEBVIEW2_WEB_RESOURCE_CONTEXT_PING, "ping"),
        (wv::COREWEBVIEW2_WEB_RESOURCE_CONTEXT_TEXT_TRACK, "media"),
    ];
    names
        .iter()
        .find(|(value, _)| *value == context)
        .map_or("other", |(_, name)| name)
}

/// Stops the requests the ad blocker says to block, before WebView2 fetches them. Pages
/// themselves always load: only what a page asks for is checked.
pub(crate) fn block_requests(webview: &WebView, block: engine_api::BlockCheck) {
    let controller = webview.controller();
    // SAFETY: plain COM calls on wry's live controller and the webview it owns.
    let core = match unsafe { controller.CoreWebView2() } {
        Ok(core) => core,
        Err(error) => {
            log::warn!("can't block ads in a WebView2 page: {error}");
            return;
        }
    };
    let handler = WebResourceRequestedEventHandler::create(Box::new(move |sender, args| {
        let (Some(sender), Some(args)) = (sender, args) else {
            return Ok(());
        };
        let mut context = COREWEBVIEW2_WEB_RESOURCE_CONTEXT::default();
        let mut uri = PWSTR::null();
        let mut source = PWSTR::null();
        // SAFETY: `args` and `sender` are live for this callback; each out-pointer points
        // at a local of the right type, and take_pwstr frees the strings WebView2 made.
        let (url, page) = unsafe {
            args.ResourceContext(&mut context)?;
            args.Request()?.Uri(&mut uri)?;
            sender.Source(&mut source)?;
            (take_pwstr(uri), take_pwstr(source))
        };
        // Global Privacy Control: ask every site not to sell or share the person's data.
        // SAFETY: as above.
        if let Err(error) = unsafe { args.Request()?.Headers()?.SetHeader(w!("Sec-GPC"), w!("1")) }
        {
            log::debug!("adding Sec-GPC to {url}: {error}");
        }
        let kind = context_name(context);
        if kind == "document" || !block(&url, &page, kind) {
            return Ok(());
        }
        log::debug!("Blocked {kind} {url}");
        // SAFETY: as above; the environment makes a plain empty response.
        unsafe {
            let environment = sender.cast::<ICoreWebView2_2>()?.Environment()?;
            let response =
                environment.CreateWebResourceResponse(None, 403, w!("Blocked"), w!(""))?;
            args.SetResponse(&response)?;
        }
        Ok(())
    }));
    let mut token = 0i64;
    // SAFETY: `core` is the live webview; WebView2 keeps the handler alive with it.
    let added = unsafe {
        core.AddWebResourceRequestedFilter(w!("*"), COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL)
            .and_then(|()| core.add_WebResourceRequested(&handler, &mut token))
    };
    if let Err(error) = added {
        log::warn!("can't block ads in a WebView2 page: {error}");
    }
}

/// Hooks up everything a tab needs beyond what wry does: shortcuts, ad blocking, the
/// "page parsed" step, full screen, crashes and `window.close()`.
pub(crate) fn attach(webview: &WebView, tab: TabId, shared: &Rc<Shared>) {
    let waker = shared.waker.clone();
    watch_shortcuts(webview, shared_queue(shared, |s| &s.shortcuts), waker);
    if let Some(filter) = shared.filter.borrow().as_ref() {
        block_requests(webview, filter.block.clone());
    }
    let controller = webview.controller();
    // SAFETY: plain COM call on wry's live controller.
    let core = match unsafe { controller.CoreWebView2() } {
        Ok(core) => core,
        Err(error) => {
            log::warn!("can't watch a WebView2 page's events: {error}");
            return;
        }
    };
    let mut token = 0i64;

    if !shared.profile.autofill {
        // SAFETY: plain COM calls on the live webview's settings object.
        let result = unsafe {
            core.Settings()
                .and_then(|settings| settings.cast::<ICoreWebView2Settings4>())
                .and_then(|settings| {
                    settings.SetIsPasswordAutosaveEnabled(false)?;
                    settings.SetIsGeneralAutofillEnabled(false)
                })
        };
        if let Err(error) = result {
            log::warn!("can't turn off password saving in a WebView2 page: {error}");
        }
    }

    let weak = Rc::downgrade(shared);
    let parsed = DOMContentLoadedEventHandler::create(Box::new(move |_, _| {
        if let Some(shared) = weak.upgrade() {
            if let Some(info) = shared.info.borrow_mut().get_mut(&tab) {
                info.load = Some(LoadState::HeadParsed);
            }
            shared.parsed.borrow_mut().push(tab);
            shared.wake();
        }
        Ok(())
    }));
    // SAFETY: `core` is live; WebView2 keeps each handler alive with the webview.
    if let Err(error) = unsafe {
        core.cast::<ICoreWebView2_2>()
            .and_then(|core2| core2.add_DOMContentLoaded(&parsed, &mut token))
    } {
        log::debug!("no DOMContentLoaded in this WebView2: {error}");
    }

    let weak = Rc::downgrade(shared);
    let fullscreen =
        ContainsFullScreenElementChangedEventHandler::create(Box::new(move |sender, _| {
            let (Some(sender), Some(shared)) = (sender, weak.upgrade()) else {
                return Ok(());
            };
            let mut on = windows::core::BOOL::default();
            // SAFETY: `sender` is the live webview for this callback.
            unsafe { sender.ContainsFullScreenElement(&mut on)? };
            shared.fullscreen.borrow_mut().push((tab, on.as_bool()));
            shared.wake();
            Ok(())
        }));
    // SAFETY: as above.
    let watched = unsafe { core.add_ContainsFullScreenElementChanged(&fullscreen, &mut token) };
    if let Err(error) = watched {
        log::warn!("can't watch full screen in a WebView2 page: {error}");
    }

    let weak = Rc::downgrade(shared);
    let failed = ProcessFailedEventHandler::create(Box::new(move |_, args| {
        let (Some(args), Some(shared)) = (args, weak.upgrade()) else {
            return Ok(());
        };
        let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND::default();
        // SAFETY: `args` is live for this callback.
        unsafe { args.ProcessFailedKind(&mut kind)? };
        let reason = match kind {
            COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED => {
                engine_api::PAGE_PROCESS_STOPPED
            }
            COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_UNRESPONSIVE => {
                "the page stopped responding"
            }
            COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED => {
                engine_api::BROWSER_PROCESS_STOPPED
            }
            // A GPU or utility process: WebView2 restarts those itself.
            _ => {
                log::warn!("a WebView2 helper process failed ({kind:?}); it restarts itself");
                return Ok(());
            }
        };
        log::error!("tab {tab}: {reason}");
        if let Some(info) = shared.info.borrow_mut().get_mut(&tab) {
            info.crashed = Some(reason.to_owned());
            info.load = None;
        }
        shared.wake();
        Ok(())
    }));
    // SAFETY: as above.
    if let Err(error) = unsafe { core.add_ProcessFailed(&failed, &mut token) } {
        log::warn!("can't watch crashes in a WebView2 page: {error}");
    }

    let weak = Rc::downgrade(shared);
    let completed = NavigationCompletedEventHandler::create(Box::new(move |sender, args| {
        let (Some(sender), Some(args), Some(shared)) = (sender, args, weak.upgrade()) else {
            return Ok(());
        };
        let mut success = windows::core::BOOL::default();
        let mut status = COREWEBVIEW2_WEB_ERROR_STATUS::default();
        let mut source = PWSTR::null();
        // SAFETY: `args` and `sender` are live for this callback; take_pwstr frees the
        // string WebView2 made.
        let url = unsafe {
            args.IsSuccess(&mut success)?;
            args.WebErrorStatus(&mut status)?;
            sender.Source(&mut source)?;
            take_pwstr(source)
        };
        // A navigation we cancelled ourselves (the traffic check) isn't a failure, and
        // neither is one that turned into a download (WebView2 reports it aborted).
        let ignored = [
            COREWEBVIEW2_WEB_ERROR_STATUS_OPERATION_CANCELED,
            COREWEBVIEW2_WEB_ERROR_STATUS_CONNECTION_ABORTED,
        ];
        if !success.as_bool() && !ignored.contains(&status) {
            log::info!("tab {tab}: {url} didn't load (WebView2 error {})", status.0);
            shared.failed.borrow_mut().push((tab, url));
            shared.wake();
        }
        Ok(())
    }));
    // SAFETY: as above.
    if let Err(error) = unsafe { core.add_NavigationCompleted(&completed, &mut token) } {
        log::warn!("can't watch failed loads in a WebView2 page: {error}");
    }

    if let Some(tracking) = shared.profile.tracking {
        set_tracking(&core, tracking);
    }

    let weak = Rc::downgrade(shared);
    let close = WindowCloseRequestedEventHandler::create(Box::new(move |_, _| {
        if let Some(shared) = weak.upgrade() {
            shared.closed_by_page.borrow_mut().push(tab);
            shared.wake();
        }
        Ok(())
    }));
    // SAFETY: as above.
    if let Err(error) = unsafe { core.add_WindowCloseRequested(&close, &mut token) } {
        log::warn!("can't watch window.close() in a WebView2 page: {error}");
    }
}

/// Sets Edge's tracking prevention for the profile `core` uses (every page of that
/// profile; WebView2 remembers it in the profile's folder).
fn set_tracking(
    core: &webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2,
    tracking: crate::Tracking,
) {
    let level = match tracking {
        crate::Tracking::Basic => COREWEBVIEW2_TRACKING_PREVENTION_LEVEL_BASIC,
        crate::Tracking::Balanced => COREWEBVIEW2_TRACKING_PREVENTION_LEVEL_BALANCED,
        crate::Tracking::Strict => COREWEBVIEW2_TRACKING_PREVENTION_LEVEL_STRICT,
    };
    // SAFETY: plain COM calls on the live webview and its profile.
    let result = unsafe {
        core.cast::<ICoreWebView2_13>()
            .and_then(|core| core.Profile())
            .and_then(|profile| profile.cast::<ICoreWebView2Profile3>())
            .and_then(|profile| profile.SetPreferredTrackingPreventionLevel(level))
    };
    if let Err(error) = result {
        log::warn!("can't set tracking prevention in a WebView2 page: {error}");
    }
}

/// The shortcut queue, as `watch_shortcuts` takes it.
fn shared_queue(shared: &Rc<Shared>, pick: fn(&Shared) -> &RefCell<Vec<Shortcut>>) -> ShortcutSink {
    let weak = Rc::downgrade(shared);
    ShortcutSink(Rc::new(move |shortcut| {
        if let Some(shared) = weak.upgrade() {
            pick(&shared).borrow_mut().push(shortcut);
        }
    }))
}

/// Where `watch_shortcuts` puts the shortcuts it catches.
#[derive(Clone)]
pub(crate) struct ShortcutSink(Rc<dyn Fn(Shortcut)>);

/// Asks WebView2 to keep a hidden tab's memory low (it trims caches and gives memory back
/// to Windows), or to return to normal when the tab shows again. Needs WebView2 1.0.2210
/// or newer; does nothing on older runtimes.
pub(crate) fn set_low_memory(webview: &WebView, low: bool) {
    let level = if low {
        COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW
    } else {
        COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL
    };
    // SAFETY: plain COM calls on wry's live controller and the webview it owns.
    let result = unsafe {
        webview
            .controller()
            .CoreWebView2()
            .and_then(|core| core.cast::<ICoreWebView2_19>())
            .and_then(|core| core.SetMemoryUsageTargetLevel(level))
    };
    if let Err(error) = result {
        log::debug!("memory target on a WebView2 page: {error}");
    }
}

/// Suspends a hidden tab: its scripts and timers stop and WebView2 frees most of its
/// memory. Showing the tab again resumes it.
pub(crate) fn suspend(webview: &WebView, tab: TabId) {
    let handler = TrySuspendCompletedHandler::create(Box::new(move |result, suspended| {
        match result {
            Ok(()) if suspended => log::info!("tab {tab} was hidden a while; suspended it"),
            Ok(()) => log::debug!("tab {tab} couldn't be suspended now"),
            Err(error) => log::debug!("suspending tab {tab}: {error}"),
        }
        Ok(())
    }));
    // SAFETY: plain COM calls on wry's live controller and the webview it owns.
    let result = unsafe {
        webview
            .controller()
            .CoreWebView2()
            .and_then(|core| core.cast::<ICoreWebView2_3>())
            .and_then(|core| core.TrySuspend(&handler))
    };
    if let Err(error) = result {
        log::debug!("suspending tab {tab}: {error}");
    }
}

/// Adds each unpacked extension folder in `dir` to the profile `webview` uses. A failure
/// (an older WebView2 runtime, a broken extension) is logged and the browser carries on.
pub(crate) fn load_extensions(webview: &WebView, dir: &std::path::Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let folders: Vec<_> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect();
    if folders.is_empty() {
        return;
    }
    // SAFETY: plain COM calls on wry's live controller and the webview it owns.
    let profile = unsafe {
        webview
            .controller()
            .CoreWebView2()
            .and_then(|core| core.cast::<ICoreWebView2_13>())
            .and_then(|core| core.Profile())
            .and_then(|profile| profile.cast::<ICoreWebView2Profile7>())
    };
    let profile = match profile {
        Ok(profile) => profile,
        Err(error) => {
            log::warn!("this WebView2 runtime can't load extensions: {error}");
            return;
        }
    };
    for folder in folders {
        let name = folder.display().to_string();
        let path = windows::core::HSTRING::from(folder.as_path());
        let handler = ProfileAddBrowserExtensionCompletedHandler::create(Box::new(
            move |result, _extension| {
                match result {
                    Ok(()) => log::info!("loaded extension {name}"),
                    Err(error) => log::warn!("couldn't load extension {name}: {error}"),
                }
                Ok(())
            },
        ));
        // SAFETY: `profile` is live; WebView2 keeps the handler until it completes.
        if let Err(error) = unsafe { profile.AddBrowserExtension(&path, &handler) } {
            log::warn!("couldn't load extension {}: {error}", folder.display());
        }
    }
}

type Environment = webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Environment;

thread_local! {
    /// Sealed profiles whose WebView2 browser was started ahead of being needed, by
    /// folder, with where its start reports.
    static WARM: RefCell<Vec<(std::path::PathBuf, std::sync::mpsc::Receiver<Option<Environment>>)>> =
        const { RefCell::new(Vec::new()) };
    /// A hidden view in each browser started ahead: Edge starts the browser itself only
    /// for a first view. Closed once the mode's own first tab is up.
    static SPARE: RefCell<Vec<(std::path::PathBuf, webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Controller)>> =
        const { RefCell::new(Vec::new()) };
}

/// Starts a sealed profile's WebView2 browser in `dir` without waiting for it, so the mode
/// that uses the folder opens at once. Starting it takes most of a second on its own, and
/// would hold the window still for that long.
pub fn prewarm(
    dir: &std::path::Path,
    smartscreen: bool,
    quiet_network: bool,
    in_private: bool,
    parent: isize,
) {
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        CreateCoreWebView2EnvironmentWithOptions, ICoreWebView2EnvironmentOptions,
    };
    use webview2_com::{
        CoreWebView2EnvironmentOptions, CreateCoreWebView2ControllerCompletedHandler,
        CreateCoreWebView2EnvironmentCompletedHandler,
    };
    if WARM.with_borrow(|warm| warm.iter().any(|(folder, _)| folder == dir)) {
        return;
    }
    let options = CoreWebView2EnvironmentOptions::default();
    // SAFETY: the options object is ours alone until it is handed over below.
    unsafe {
        options.set_additional_browser_arguments(crate::profile::browser_args(
            smartscreen,
            quiet_network,
        ));
        options.set_are_browser_extensions_enabled(false);
    }
    let options = ICoreWebView2EnvironmentOptions::from(options);
    let (tx, rx) = std::sync::mpsc::channel();
    let started = std::time::Instant::now();
    let folder_for_view = dir.to_owned();
    let handler = CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(
        move |result, environment| {
            if let Err(error) = &result {
                log::warn!("starting a sealed browser ahead: {error}");
            }
            let environment = result.ok().and(environment);
            if let Some(environment) = &environment {
                // The hidden view that makes Edge start the browser now.
                let folder = folder_for_view;
                let view = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(
                    move |result, controller| {
                        match (result, controller) {
                            (Ok(()), Some(controller)) => {
                                // SAFETY: plain COM call on the interface thread.
                                let _ = unsafe { controller.SetIsVisible(false) };
                                log::info!(
                                    "a sealed WebView2 browser was up ahead, after {} ms",
                                    started.elapsed().as_millis()
                                );
                                SPARE.with_borrow_mut(|spare| spare.push((folder, controller)));
                            }
                            (Err(error), _) => {
                                log::warn!("starting a sealed browser's view ahead: {error}")
                            }
                            _ => {}
                        }
                        Ok(())
                    },
                ));
                let window = windows::Win32::Foundation::HWND(parent as *mut std::ffi::c_void);
                // SAFETY: plain COM call on the interface thread; `parent` is the main
                // window, which outlives the browser.
                // The view is made the way the mode's tabs are (InPrivate or not), so the
                // profile they use is up too.
                let asked = unsafe {
                    match environment.cast::<webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Environment10>() {
                        Ok(environment) => environment
                            .CreateCoreWebView2ControllerOptions()
                            .and_then(|options| {
                                options.SetIsInPrivateModeEnabled(in_private)?;
                                environment.CreateCoreWebView2ControllerWithOptions(window, &options, &view)
                            }),
                        Err(_) => environment.CreateCoreWebView2Controller(window, &view),
                    }
                };
                if let Err(error) = asked {
                    log::warn!("starting a sealed browser's view ahead: {error}");
                }
            }
            let _ = tx.send(environment);
            Ok(())
        },
    ));
    let folder = windows::core::HSTRING::from(dir.as_os_str());
    // SAFETY: plain COM call on the interface thread; the handler keeps what it needs.
    let asked = unsafe {
        CreateCoreWebView2EnvironmentWithOptions(
            windows::core::PCWSTR::null(),
            &folder,
            &options,
            &handler,
        )
    };
    match asked {
        Ok(()) => WARM.with_borrow_mut(|warm| warm.push((dir.to_owned(), rx))),
        Err(error) => log::warn!("starting a sealed browser ahead: {error}"),
    }
}

/// The browser started ahead in `dir`, waiting for it if it isn't up yet (as starting it
/// afresh would), so the folder never gets two starts with different settings.
pub(crate) fn take_warm(dir: &std::path::Path) -> Option<Environment> {
    let rx = WARM.with_borrow_mut(|warm| {
        let index = warm.iter().position(|(folder, _)| folder == dir)?;
        Some(warm.remove(index).1)
    })?;
    let environment = match rx.try_recv() {
        Ok(environment) => environment,
        Err(_) => {
            log::info!("waiting for the browser started ahead");
            webview2_com::wait_with_pump(rx).ok().flatten()
        }
    };
    log::info!(
        "browser started ahead: {}",
        if environment.is_some() {
            "used"
        } else {
            "failed, starting afresh"
        }
    );
    environment
}

/// Closes the hidden view kept in the browser started ahead in `dir`: the mode's own tab
/// now keeps that browser going.
pub(crate) fn release_spare(dir: &std::path::Path) {
    SPARE.with_borrow_mut(|spare| {
        spare.retain(|(folder, controller)| {
            if folder != dir {
                return true;
            }
            // SAFETY: plain COM call on the interface thread.
            let _ = unsafe { controller.Close() };
            false
        })
    });
}

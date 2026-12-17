//! WebView2-only extras that wry doesn't expose: browser shortcuts typed inside a page, and
//! whether a page is playing sound. These use the WebView2 COM API on the controller wry
//! gives us, so they live here rather than in `crates/platform`.

use std::cell::RefCell;
use std::rc::Rc;

use engine_api::Shortcut;
use webview2_com::Microsoft::Web::WebView2::Win32::{
    COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN, COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN,
    COREWEBVIEW2_PHYSICAL_KEY_STATUS, COREWEBVIEW2_WEB_RESOURCE_CONTEXT,
    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL, ICoreWebView2_2, ICoreWebView2_8,
};
use webview2_com::{
    AcceleratorKeyPressedEventHandler, WebResourceRequestedEventHandler, take_pwstr,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_CONTROL, VK_MENU, VK_SHIFT};
use windows::core::Interface;
use windows::core::{PWSTR, w};
use wry::{WebView, WebViewExtWindows};

use crate::imp::Waker;
use crate::keys::shortcut_for_virtual_key;

fn held(key: windows::Win32::UI::Input::KeyboardAndMouse::VIRTUAL_KEY) -> bool {
    // SAFETY: GetKeyState only reads this thread's keyboard state.
    unsafe { GetKeyState(i32::from(key.0)) < 0 }
}

/// Catches browser shortcuts (Ctrl+T, Ctrl+L, Alt+Left...) before the page sees them and
/// queues them for the shell. A page can't fake these: they come from WebView2's own
/// keyboard handling, not from script.
pub(crate) fn watch_shortcuts(webview: &WebView, queue: Rc<RefCell<Vec<Shortcut>>>, waker: Waker) {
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
        queue.borrow_mut().push(shortcut);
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

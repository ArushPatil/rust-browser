//! A webview for the browser's own interface (tab strip and toolbar).
//!
//! The interface is a small HTML page drawn by the system webview. It talks to the shell
//! through `window.ipc.postMessage` (shell receives a string) and the shell answers by
//! running script in it. It never navigates anywhere: the page is built in.

use engine_api::{Bounds, EngineError};
use raw_window_handle::RawWindowHandle;
use wry::{NewWindowResponse, WebContext, WebView, WebViewBuilder};

use crate::imp::{Parent, rect};

/// Called on the UI thread with each message the interface page posts.
pub type MessageHandler = Box<dyn Fn(String)>;

/// The browser interface's webview.
pub struct ChromeView {
    webview: WebView,
    /// Where WebView2 keeps cookies, logins and its cache. Held for the view's lifetime.
    _context: WebContext,
}

/// Where WebView2 keeps the browser's profile: `%LOCALAPPDATA%\Oxide\WebView2`
/// on Windows. (WKWebView on macOS uses the system's own store.)
fn profile_dir() -> Option<std::path::PathBuf> {
    let dir = platform::data_dir()?.join("WebView2");
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir)
}

/// Unpacked extensions for Everyday and Focus, one folder each:
/// `%LOCALAPPDATA%\Oxide\Extensions`.
#[cfg(windows)]
fn extensions_dir() -> Option<std::path::PathBuf> {
    let dir = platform::data_dir()?.join("Extensions");
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir)
}

impl ChromeView {
    /// Creates the interface view showing `html`.
    ///
    /// # Safety
    ///
    /// `parent` must be a valid window handle (an `HWND` on Windows, an `NSView` on macOS)
    /// that stays alive for as long as this view exists.
    pub unsafe fn new(
        parent: RawWindowHandle,
        bounds: Bounds,
        html: &str,
        on_message: MessageHandler,
    ) -> Result<Self, EngineError> {
        let parent = Parent(parent);
        let mut context = WebContext::new(profile_dir());
        let builder = WebViewBuilder::new_with_web_context(&mut context);
        // This view starts Everyday's WebView2 browser, which Everyday and Focus tabs
        // share: SmartScreen on, extensions allowed.
        #[cfg(windows)]
        let builder = {
            use wry::WebViewBuilderExtWindows;
            builder
                .with_additional_browser_args(crate::profile::browser_args(true, false))
                .with_browser_extensions_enabled(true)
        };
        let webview = builder
            .with_html(html)
            .with_bounds(rect(bounds))
            .with_background_color(crate::chrome_background())
            .with_ipc_handler(move |request| on_message(request.into_body()))
            // The interface page has no links; refuse anything that would replace it.
            .with_navigation_handler(|url| {
                let blocked = ["http:", "https:", "file:", "ftp:"]
                    .iter()
                    .any(|scheme| url.starts_with(scheme));
                if blocked {
                    log::warn!("interface tried to navigate to {url}");
                }
                !blocked
            })
            .with_new_window_req_handler(|_url, _features| NewWindowResponse::Deny)
            .with_devtools(cfg!(debug_assertions))
            .build_as_child(&parent)
            .map_err(|error| EngineError::Backend(error.to_string()))?;
        #[cfg(windows)]
        if let Some(dir) = extensions_dir() {
            crate::win::load_extensions(&webview, &dir);
        }
        Ok(Self {
            webview,
            _context: context,
        })
    }

    /// The WebView2 environment this view started. Every tab uses it too, so the whole
    /// browser runs in one WebView2 browser process with one profile.
    #[cfg(windows)]
    pub(crate) fn environment(
        &self,
    ) -> webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Environment {
        use wry::WebViewExtWindows;
        self.webview.environment()
    }

    /// Shows or hides the interface (hidden while a page is full screen).
    pub fn set_visible(&self, visible: bool) {
        let _ = self.webview.set_visible(visible);
    }

    /// Moves or resizes the view, in physical pixels of the parent's client area.
    pub fn set_bounds(&self, bounds: Bounds) {
        if let Err(error) = self.webview.set_bounds(rect(bounds)) {
            log::warn!("interface set_bounds: {error}");
        }
    }

    /// Repaints the interface's background in the current theme.
    pub fn apply_theme(&self) {
        let _ = self
            .webview
            .set_background_color(crate::chrome_background());
    }

    /// Asks WebView2 to keep the interface's memory low while the window is minimized or
    /// covered, and to go back to normal when it shows.
    pub fn set_low_memory(&self, low: bool) {
        #[cfg(windows)]
        crate::win::set_low_memory(&self.webview, low);
        #[cfg(not(windows))]
        let _ = low;
    }

    /// Puts the interface above the tabs' views, for the suggestion list that hangs over
    /// the top of the page.
    pub fn raise(&self) {
        #[cfg(windows)]
        {
            use windows::Win32::UI::WindowsAndMessaging::{
                HWND_TOP, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetWindowPos,
            };
            use wry::WebViewExtWindows;
            // SAFETY: the view's own window, alive as long as the view.
            let result = unsafe {
                SetWindowPos(
                    self.webview.hwnd(),
                    Some(HWND_TOP),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                )
            };
            if let Err(error) = result {
                log::debug!("raising the interface: {error}");
            }
        }
    }

    /// Cuts the view down to the toolbar plus one rounded card hanging below it (the
    /// suggestion list), so the page stays visible around the card, as Safari's list
    /// floats over the page. `None` gives the whole rectangle back. Physical pixels,
    /// relative to the view.
    pub fn set_shape(&self, shape: Option<crate::Shape>) {
        #[cfg(windows)]
        {
            use windows::Win32::Graphics::Gdi::{
                CombineRgn, CreateRectRgn, CreateRoundRectRgn, DeleteObject, HRGN, RGN_OR,
                SetWindowRgn,
            };
            use wry::WebViewExtWindows;
            let hwnd = self.webview.hwnd();
            // SAFETY: plain GDI region calls on the view's own window. On success the
            // system owns the region passed to SetWindowRgn; the card region is freed.
            unsafe {
                let region = match shape {
                    None => HRGN::default(),
                    Some(shape) => {
                        let bar = CreateRectRgn(0, 0, shape.width as i32, shape.bar as i32);
                        let card = shape.card;
                        let round = CreateRoundRectRgn(
                            card.x,
                            card.y,
                            card.x + card.width as i32 + 1,
                            card.y + card.height as i32 + 1,
                            shape.radius as i32 * 2,
                            shape.radius as i32 * 2,
                        );
                        CombineRgn(Some(bar), Some(bar), Some(round), RGN_OR);
                        let _ = DeleteObject(round.into());
                        bar
                    }
                };
                if SetWindowRgn(hwnd, Some(region), true) == 0 && !region.is_invalid() {
                    let _ = DeleteObject(region.into());
                }
            }
        }
        #[cfg(not(windows))]
        let _ = shape;
    }

    /// Runs `script` in the interface page.
    pub fn run_script(&self, script: &str) {
        if let Err(error) = self.webview.evaluate_script(script) {
            log::warn!("interface script: {error}");
        }
    }

    /// Gives the interface keyboard focus.
    pub fn focus(&self) {
        let _ = self.webview.focus();
    }
}

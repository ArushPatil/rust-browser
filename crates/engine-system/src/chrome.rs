//! A webview for the browser's own interface (tab strip and toolbar).
//!
//! The interface is a small HTML page drawn by the system webview. It talks to the shell
//! through `window.ipc.postMessage` (shell receives a string) and the shell answers by
//! running script in it. It never navigates anywhere: the page is built in.

use engine_api::{Bounds, EngineError};
use raw_window_handle::RawWindowHandle;
use wry::dpi::{PhysicalPosition, PhysicalSize};
use wry::{NewWindowResponse, Rect, WebView, WebViewBuilder};

use crate::imp::Parent;

/// Called on the UI thread with each message the interface page posts.
pub type MessageHandler = Box<dyn Fn(String)>;

/// The browser interface's webview.
pub struct ChromeView {
    webview: WebView,
}

fn rect(bounds: Bounds) -> Rect {
    Rect {
        position: PhysicalPosition::new(bounds.x, bounds.y).into(),
        size: PhysicalSize::new(bounds.width.max(1), bounds.height.max(1)).into(),
    }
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
        let webview = WebViewBuilder::new()
            .with_html(html)
            .with_bounds(rect(bounds))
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
        Ok(Self { webview })
    }

    /// Moves or resizes the view, in physical pixels of the parent's client area.
    pub fn set_bounds(&self, bounds: Bounds) {
        if let Err(error) = self.webview.set_bounds(rect(bounds)) {
            log::warn!("interface set_bounds: {error}");
        }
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

//! The system webview behind the [`engine_api::Engine`] trait: WebView2 on Windows and
//! WKWebView on macOS, both through `wry`. Also [`ChromeView`], the webview that draws the
//! browser's own interface.
//!
//! Each tab is its own native child view of the shell's window. Tabs share one WebView2
//! browser process (and its GPU and network processes); each site gets renderer processes
//! of its own. The views draw and take OS input themselves, so `paint` and `handle_input`
//! do nothing here.
//!
//! On other platforms (Linux) the types exist but creating them fails, because wry would
//! pull in GTK. That keeps the shell compiling everywhere.

#[cfg(any(windows, target_os = "macos"))]
mod chrome;
#[cfg(any(windows, target_os = "macos"))]
mod hang;
#[cfg(any(windows, target_os = "macos"))]
mod imp;
mod keys;
mod profile;
#[cfg(not(any(windows, target_os = "macos")))]
mod stub;
#[cfg(windows)]
mod win;

#[cfg(any(windows, target_os = "macos"))]
pub use chrome::*;
#[cfg(any(windows, target_os = "macos"))]
pub use hang::{HANG_LIMIT, hangs_ended, last_engine_step};
#[cfg(any(windows, target_os = "macos"))]
pub use imp::*;
pub use profile::{PRIVACY_SCRIPT, Profile, Tracking, default_suspend_after};
#[cfg(not(any(windows, target_os = "macos")))]
pub use stub::*;

/// The interface view's outline while the suggestion list shows: the toolbar band
/// across the whole width, and the list's card below it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shape {
    pub width: u32,
    pub bar: u32,
    pub card: engine_api::Bounds,
    pub radius: u32,
}

/// True where this crate provides a working [`SystemEngine`].
pub const SUPPORTED: bool = cfg!(any(windows, target_os = "macos"));

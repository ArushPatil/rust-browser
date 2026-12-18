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
mod mac;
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
pub use profile::{PRIVACY_SCRIPT, Profile, Tracking, default_suspend_after, set_ads_blocked};
#[cfg(not(any(windows, target_os = "macos")))]
pub use stub::*;
#[cfg(windows)]
pub use win::prewarm;

/// Starts a sealed profile's browser ahead of time (Windows; WebKit needs no start).
#[cfg(not(windows))]
pub fn prewarm(
    _dir: &std::path::Path,
    _smartscreen: bool,
    _quiet_network: bool,
    _in_private: bool,
    _parent: isize,
) {
}

/// The interface view's outline while the suggestion list shows: the toolbar band
/// across the whole width, and the list's card below it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shape {
    pub width: u32,
    pub bar: u32,
    pub card: engine_api::Bounds,
    pub radius: u32,
}

static DARK: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Sets whether Windows shows apps dark. Views paint their background in the matching
/// colour until their page draws, so a new tab never flashes white in dark mode.
pub fn set_dark_theme(dark: bool) {
    DARK.store(dark, std::sync::atomic::Ordering::Relaxed);
}

/// Whether views paint the dark background.
pub fn dark_theme() -> bool {
    DARK.load(std::sync::atomic::Ordering::Relaxed)
}

/// What a tab paints before its page draws: the new-tab page's own background.
pub fn page_background() -> (u8, u8, u8, u8) {
    if dark_theme() {
        (12, 14, 17, 255)
    } else {
        (245, 245, 247, 255)
    }
}

/// What the interface paints before its page draws: the toolbar's colour.
pub fn chrome_background() -> (u8, u8, u8, u8) {
    if dark_theme() {
        (35, 35, 38, 255)
    } else {
        (238, 238, 241, 255)
    }
}

/// True where this crate provides a working [`SystemEngine`].
pub const SUPPORTED: bool = cfg!(any(windows, target_os = "macos"));

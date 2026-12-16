//! The system webview behind the [`engine_api::Engine`] trait: WebView2 on Windows and
//! WKWebView on macOS, both through `wry`.
//!
//! Each tab is its own native child view of the shell's window. Tabs share one WebView2
//! browser process (and its GPU and network processes); each site gets renderer processes
//! of its own. The views draw and take OS input themselves, so `paint` and `handle_input`
//! do nothing here.
//!
//! On other platforms (Linux) the crate is empty, because wry would pull in GTK.

#[cfg(any(windows, target_os = "macos"))]
mod imp;

#[cfg(any(windows, target_os = "macos"))]
pub use imp::*;

/// True where this crate provides [`SystemEngine`].
pub const SUPPORTED: bool = cfg!(any(windows, target_os = "macos"));

//! How one engine keeps its pages' data, and what it lets WebView2 do.

use std::path::PathBuf;
use std::time::Duration;

use engine_api::NavigationCheck;

/// The settings one [`SystemEngine`](crate::SystemEngine) runs with. The browser makes one
/// engine per mode: Everyday shares the interface's WebView2 browser and storage, while
/// Bank and Private each get a sealed engine of their own.
#[derive(Clone, Default)]
pub struct Profile {
    /// A folder for an engine of its own: its own WebView2 browser process and storage,
    /// sealed off from every other engine. `None` shares the interface's (Everyday).
    pub data_dir: Option<PathBuf>,
    /// Keep cookies, site storage and history in memory only, so nothing about the pages
    /// is written to disk and all of it is gone when the engine closes.
    pub in_private: bool,
    /// Let WebView2 offer to save passwords and fill in forms.
    pub autofill: bool,
    /// Microsoft SmartScreen site checks (each new site's address goes to Microsoft).
    /// Only changes an engine with its own `data_dir`; the shared one keeps it on.
    pub smartscreen: bool,
    /// Turn off WebView2's background requests that pages don't need (only for an
    /// engine with its own `data_dir`).
    pub quiet_network: bool,
    /// How long a tab stays hidden before WebView2 suspends it; `None` never.
    pub suspend_after: Option<Duration>,
    /// Checks each page address before a tab goes there.
    pub navigation_check: Option<NavigationCheck>,
    /// Edge's own tracker blocking for this engine's pages; `None` leaves WebView2's
    /// default (balanced).
    pub tracking: Option<Tracking>,
}

/// How hard Edge's tracking prevention blocks trackers, as in Edge's settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Tracking {
    /// Only trackers known to be harmful (cryptomining, fingerprinting).
    Basic,
    /// Also trackers from sites you haven't visited. Edge's default.
    Balanced,
    /// Most trackers across sites. A few sites may lose embedded content.
    #[default]
    Strict,
}

/// The script every frame gets: a page opens windows (`window.open`) freely straight after
/// a click or key press, and one other only, so a page can't open a flood of them.
/// Links opened in new tabs aren't touched.
#[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
pub const POPUP_SCRIPT: &str = "(()=>{try{const ua=navigator.userActivation;if(!ua)return;let free=1;const open=window.open;window.open=function(){if(!ua.isActive){if(free<1)return null;free--;}return open.apply(this,arguments);};}catch(e){}})();";

/// The script every page gets: tells sites, as the `Sec-GPC` header does, that the
/// person doesn't want their data sold or shared (Global Privacy Control).
pub const PRIVACY_SCRIPT: &str = "try{Object.defineProperty(Navigator.prototype,'globalPrivacyControl',{get(){return true},configurable:true});}catch(e){}";

/// Takes YouTube's video ads out of its pages and hides its ad boxes. Runs in every frame
/// but does nothing off YouTube.
#[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
pub const YOUTUBE_SCRIPT: &str = include_str!("youtube.js");

static ADS_ALLOWED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Settings turned ad blocking off (`false`) or on: tabs opened from now on follow it.
pub fn set_ads_blocked(blocked: bool) {
    ADS_ALLOWED.store(!blocked, std::sync::atomic::Ordering::Relaxed);
}

/// Whether to block YouTube's ads: on unless `RUST_BROWSER_ADBLOCK=0` or Settings turns ad
/// blocking off.
#[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
pub fn youtube_ads_blocked() -> bool {
    !ADS_ALLOWED.load(std::sync::atomic::Ordering::Relaxed)
        && !std::env::var("RUST_BROWSER_ADBLOCK").is_ok_and(|value| value == "0")
}

/// How long hidden tabs wait before they're suspended, unless a mode says otherwise:
/// `RUST_BROWSER_SUSPEND_SECONDS`, 30 by default, 0 for never. A suspended tab resumes
/// at once when shown, so this costs nothing to wait on.
pub fn default_suspend_after() -> Option<Duration> {
    let seconds = std::env::var("RUST_BROWSER_SUSPEND_SECONDS")
        .ok()
        .and_then(|text| text.trim().parse::<f64>().ok())
        .unwrap_or(30.0);
    (seconds > 0.0).then(|| Duration::from_secs_f64(seconds))
}

/// The WebView2 browser arguments for a new environment. Edge's mini menu and PDF pop-up
/// stay off as wry has them; domain reliability reports and link-audit pings are always
/// off; SmartScreen and background requests follow the profile.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn browser_args(smartscreen: bool, quiet_network: bool) -> String {
    let mut features = String::from("msWebOOUI,msPdfOOUI");
    if !smartscreen {
        features.push_str(",msSmartScreenProtection");
    }
    let mut args = format!("--disable-features={features} --disable-domain-reliability --no-pings");
    if quiet_network {
        args.push_str(" --disable-background-networking");
    }
    args
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_args_follow_the_profile() {
        let everyday = browser_args(true, false);
        assert!(!everyday.contains("SmartScreen"));
        assert!(everyday.contains("--no-pings"));
        let bank = browser_args(false, true);
        assert!(bank.contains("msSmartScreenProtection"));
        assert!(bank.contains("--disable-background-networking"));
    }
}

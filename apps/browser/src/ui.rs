//! The interface page (tab strip and toolbar): what it sends us and what we send it.

use serde::{Deserialize, Serialize};

use crate::modes::Mode;

/// The interface page, built into the binary.
pub const HTML: &str = include_str!("ui/chrome.html");

/// Height of the tab strip plus toolbar, in logical pixels. Must match `chrome.html`.
pub const HEIGHT: f64 = 84.0;

/// The interface's height while only one tab is open: one bar, no tab strip, as Safari
/// does. The strip appears with the second tab.
pub const COMPACT_HEIGHT: f64 = 52.0;

/// The pages over the browser: History, Bookmarks, Downloads, Settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Panel {
    History,
    Bookmarks,
    Downloads,
    Settings,
}

/// What a page over the browser shows, sent with `window.ui.panel(...)`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PanelView {
    pub panel: Panel,
    pub query: String,
    /// Bank and Private keep no history, bookmarks or downloads: the page says so.
    pub keeps_nothing: bool,
    pub history: Vec<PanelRow>,
    pub bookmarks: Vec<PanelRow>,
    pub downloads: Vec<DownloadRow>,
    pub settings: SettingsView,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PanelRow {
    pub url: String,
    pub title: String,
    /// The site, as people say it (`github.com`).
    pub site: String,
    /// When it was last visited, in seconds since 1970 (0 for bookmarks).
    pub when: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadRow {
    pub name: String,
    pub site: String,
    pub when: u64,
    pub ok: bool,
    /// The file is still where it was saved.
    pub exists: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsView {
    pub search_engine: crate::address::SearchEngine,
    /// An organisation's policy picked the search engine; it can't be changed here.
    pub search_engine_locked: bool,
    pub suggestions: bool,
    pub restore_tabs: bool,
    pub block_ads: bool,
    pub focus_lockdown: bool,
    pub version: &'static str,
    pub data_folder: String,
}

/// What the interface page asks the browser to do.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum Command {
    /// The page loaded and wants the current state.
    Ready,
    /// The interface has redrawn its bar in one row (`compact`) or two.
    BarsDrawn {
        compact: bool,
    },
    /// Load what was typed in the address bar.
    Navigate {
        text: String,
    },
    NewTab,
    /// Open the tab closed last in this mode again (Ctrl+Shift+T).
    ReopenTab,
    /// Close a tab, or the active one when `id` is missing.
    CloseTab {
        id: Option<u64>,
    },
    Activate {
        id: u64,
    },
    /// Activate the tab at a position, counting from 0; 8 or more means the last tab.
    ActivateIndex {
        index: usize,
    },
    NextTab,
    PrevTab,
    Back,
    Forward,
    Reload,
    /// Give keyboard focus back to the page (Escape in the address bar).
    FocusPage,
    /// Put keyboard focus in the address bar (Ctrl+L from a page).
    FocusAddress,
    ZoomIn,
    ZoomOut,
    ZoomReset,
    /// Switch to another mode, opening it if it isn't open.
    SwitchMode {
        mode: Mode,
    },
    /// The pointer reached a mode on the switch: start its engine if it isn't open.
    Warm {
        mode: Mode,
    },
    /// Open an address a mode wouldn't open in Everyday instead.
    OpenInEveryday {
        url: String,
    },
    /// Open an address the traffic check warned about, in the tab that tried it.
    OpenAnyway {
        url: String,
    },
    /// Hide the notice under the toolbar.
    DismissNotice,
    /// Stop blocking distracting sites in Focus before the time is up.
    EndFocus,
    /// Start a new Focus session: `minutes` long, or pomodoro rounds; with neither, the
    /// plan used last.
    StartFocus {
        #[serde(default)]
        minutes: Option<u32>,
        #[serde(default)]
        pomodoro: bool,
        /// Lock the window in until the session ends (after the warning was confirmed).
        #[serde(default)]
        lockdown: bool,
    },
    /// Lock the window in for the rest of the Focus session already running.
    LockIn,
    /// Show the History, Bookmarks, Downloads or Settings page.
    OpenPanel {
        panel: Panel,
    },
    /// The page's search box (History) holds `text`.
    PanelSearch {
        text: String,
    },
    /// The page was closed.
    ClosePanel,
    /// Open `url` from a page (History, Bookmarks) in a new tab.
    OpenFromPanel {
        url: String,
    },
    RemoveHistory {
        url: String,
    },
    /// Forget the pages visited in the last `hours` (all of them for none).
    ClearHistory {
        #[serde(default)]
        hours: Option<u64>,
    },
    RemoveBookmark {
        url: String,
    },
    /// Show a downloaded file in its folder, or open it.
    RevealDownload {
        index: usize,
    },
    OpenDownload {
        index: usize,
    },
    RemoveDownload {
        index: usize,
    },
    ClearDownloads,
    /// A setting on the Settings page changed.
    ChangeSetting {
        name: String,
        value: serde_json::Value,
    },
    /// Bookmark the page showing, or remove its bookmark.
    ToggleBookmark,
    /// A sheet over the whole window opened (`on`) or closed: the interface view covers
    /// the page while it shows.
    Overlay {
        on: bool,
    },
    /// Someone is typing in the address bar: send suggestions for `text`.
    Suggest {
        text: String,
    },
    /// The suggestion list under the toolbar is `height` logical pixels tall (0 when it
    /// closes), so the interface view grows over the top of the page to show it.
    SuggestHeight {
        height: u32,
        /// The list's card, `[x, y, width, height]` in logical pixels of the interface,
        /// so the view can be cut to the toolbar plus the card.
        #[serde(default)]
        card: Option<[u32; 4]>,
    },
    /// The window buttons in the tab strip.
    WindowClose,
    WindowMinimize,
    /// Maximize the window, or restore it if it is maximized.
    WindowMaximize,
    /// The mouse went down on empty tab strip: move the window with it.
    WindowDrag,
    /// The mouse went down on the window's top edge: resize from it. `edge` is `n`,
    /// `nw` or `ne`.
    WindowResize {
        edge: String,
    },
    /// A measurement the self-test asked the interface for (how the mode switch moved).
    Probe {
        text: String,
    },
}

impl Command {
    /// The command for a browser shortcut, whichever engine or window saw the key.
    pub fn for_shortcut(shortcut: engine_api::Shortcut) -> Self {
        use engine_api::Shortcut as S;
        match shortcut {
            S::NewTab => Self::NewTab,
            S::ReopenTab => Self::ReopenTab,
            S::CloseTab => Self::CloseTab { id: None },
            S::Reload => Self::Reload,
            S::FocusAddress => Self::FocusAddress,
            S::NextTab => Self::NextTab,
            S::PrevTab => Self::PrevTab,
            S::Back => Self::Back,
            S::Forward => Self::Forward,
            S::TabAt(index) => Self::ActivateIndex {
                index: usize::from(index),
            },
            S::ZoomIn => Self::ZoomIn,
            S::ZoomOut => Self::ZoomOut,
            S::ZoomReset => Self::ZoomReset,
            S::PrivateMode => Self::SwitchMode {
                mode: Mode::Private,
            },
            S::Bookmark => Self::ToggleBookmark,
            S::History => Self::OpenPanel {
                panel: Panel::History,
            },
            S::Downloads => Self::OpenPanel {
                panel: Panel::Downloads,
            },
            S::Bookmarks => Self::OpenPanel {
                panel: Panel::Bookmarks,
            },
            S::Settings => Self::OpenPanel {
                panel: Panel::Settings,
            },
        }
    }

    /// Whether the command would leave Focus lockdown, or the window, so it is refused
    /// while lockdown runs.
    pub fn leaves_lockdown(&self) -> bool {
        matches!(
            self,
            Self::SwitchMode { .. }
                | Self::EndFocus
                | Self::StartFocus { .. }
                | Self::OpenInEveryday { .. }
                | Self::WindowClose
                | Self::WindowMinimize
                | Self::WindowMaximize
                | Self::WindowDrag
                | Self::WindowResize { .. }
        )
    }

    pub fn parse(message: &str) -> Option<Self> {
        match serde_json::from_str(message) {
            Ok(command) => Some(command),
            Err(error) => {
                log::warn!("interface sent something unexpected ({error}): {message}");
                None
            }
        }
    }
}

/// Focus lockdown as the toolbar shows it.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LockView {
    /// Letters of the way out typed right so far, of `length`.
    pub progress: usize,
    pub length: usize,
    /// How to leave, while someone mashing keys is being shown it.
    pub way: Option<&'static str>,
    /// The password prompt is up.
    pub verifying: bool,
    /// Seconds left before unlocking, where the system has no password prompt to show.
    pub wait: Option<u64>,
}

/// One tab in the tab strip.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TabView {
    pub id: u64,
    pub title: String,
    pub loading: bool,
    pub active: bool,
    pub crashed: bool,
    /// The site's icon as an image URL, when the engine found one.
    pub favicon: Option<String>,
    /// Closed to save memory; it reopens when someone picks it.
    pub asleep: bool,
    /// In Focus mode, tabs on the same site share a colour (0 to 5); `None` for none.
    pub group: Option<u8>,
}

/// A message in the toolbar, such as a site a mode wouldn't open.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Notice {
    pub text: String,
    /// The address that was stopped.
    pub url: Option<String>,
    /// What the notice's button does with `url`, if it has one.
    pub action: Option<NoticeAction>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NoticeAction {
    OpenInEveryday,
    OpenAnyway,
}

/// Everything the interface shows. Sent whole whenever any of it changes.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct State {
    pub tabs: Vec<TabView>,
    /// What the address bar shows when nobody is typing in it.
    pub address: String,
    pub can_go_back: bool,
    pub can_go_forward: bool,
    pub loading: bool,
    /// The active tab's id, so the interface can tell when the tab changes.
    pub active_id: u64,
    /// The active tab's zoom in percent; 100 hides the zoom button.
    pub zoom: u32,
    /// The mode showing.
    pub mode: Mode,
    /// Modes with tabs open, for the dots on the mode switch.
    pub open_modes: Vec<Mode>,
    pub notice: Option<Notice>,
    /// Minutes left in the Focus session, shown in Focus mode.
    pub focus_minutes: Option<u32>,
    /// A pomodoro break: nothing is blocked until it ends.
    pub focus_break: bool,
    /// The pomodoro round, while pomodoro runs.
    pub focus_round: Option<u32>,
    /// The plan the next session runs with, for the Focus menu's ticks.
    pub focus_plan: Option<crate::focus::Plan>,
    /// Focus lockdown, while it runs.
    pub lockdown: Option<LockView>,
    /// How to leave lockdown early, for the warning before it starts.
    pub lock_sequence: &'static str,
    /// Settings say Focus sessions lock in by default.
    pub focus_lockdown: bool,
    /// Whether the page showing is bookmarked; `None` hides the star (no web page, or a
    /// mode that keeps nothing).
    pub bookmarked: Option<bool>,
    /// The window has no Windows title bar, so the tab strip shows the window buttons.
    pub frameless: bool,
    pub maximized: bool,
    /// The window has keyboard focus (the window buttons grey out when it hasn't).
    pub window_active: bool,
    /// One tab open: the interface shows one bar and no tab strip.
    pub compact: bool,
}

impl State {
    /// A script that hands this state to the interface page.
    pub fn script(&self) -> String {
        let json = serde_json::to_string(self).unwrap_or_else(|_| "null".to_owned());
        format!("window.ui && window.ui.update({json});")
    }
}

/// The page a new tab opens on in Everyday: a search box. A `data:` URL so it needs no
/// files.
#[cfg(test)]
pub fn new_tab_url() -> engine_api::Url {
    new_tab_url_for(Mode::Everyday)
}

/// The page a new tab opens on in a mode: a search box, or in Bank mode a few bank links.
#[cfg(test)]
pub fn new_tab_url_for(mode: Mode) -> engine_api::Url {
    new_tab_url_with(mode, &[])
}

/// Escapes text for HTML.
fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

/// Tiles for the first bookmarks, for the new tab page.
fn bookmark_tiles(bookmarks: &[crate::bookmarks::Bookmark]) -> String {
    if bookmarks.is_empty() {
        return String::new();
    }
    let mut html = String::from("<nav class=\"in d2\">");
    for mark in bookmarks.iter().take(8) {
        let host = engine_api::Url::parse(&mark.url)
            .ok()
            .and_then(|url| {
                url.host_str()
                    .map(|h| h.trim_start_matches("www.").to_owned())
            })
            .unwrap_or_default();
        let letter = host
            .chars()
            .next()
            .map(|c| c.to_uppercase().to_string())
            .unwrap_or_else(|| "?".to_owned());
        html.push_str(&format!(
            "<a class=\"lift\" href=\"{}\" title=\"{}\"><i class=\"glass\">{}</i><span>{}</span></a>",
            escape(&mark.url),
            escape(&mark.title),
            escape(&letter),
            escape(&mark.title),
        ));
    }
    html.push_str("</nav>");
    html
}

/// The new tab page, with bookmark tiles where the mode keeps bookmarks.
pub fn new_tab_url_with(mode: Mode, bookmarks: &[crate::bookmarks::Bookmark]) -> engine_api::Url {
    let engine = crate::address::search_engine();
    let search = NEW_TAB_HTML
        .replace("https://www.google.com/search", engine.search_url())
        .replace("Search Google", &format!("Search {}", engine.name()))
        .replace("<!--tiles-->", &bookmark_tiles(bookmarks));
    let html = match mode {
        Mode::Everyday => search,
        Mode::Focus => search.replace(
            "<h1>Oxide</h1>",
            "<h1>Focus</h1><p class=\"sub\">Distracting sites are blocked while the timer runs.</p>",
        ),
        Mode::Private => search.replace(
            "<h1>Oxide</h1>",
            "<h1>Private</h1><p class=\"sub\">Nothing from Private mode is kept after you close it.</p>",
        ),
        Mode::Bank => BANK_TAB_HTML.to_owned(),
    };
    data_url(&html)
}

/// A page saying why the browser stopped a site, for a tab that had nothing else to show.
pub fn stopped_page_url(reason: &str, has_action: bool) -> engine_api::Url {
    let hint = if has_action {
        "<p class=hint>The button beside the address bar lets you go on if you're sure.</p>"
    } else {
        ""
    };
    let html = STOPPED_HTML
        .replace("{reason}", &escape(reason))
        .replace("{hint}", hint);
    data_url(&html)
}

/// Percent-encodes a page into a `data:` URL.
fn data_url(html: &str) -> engine_api::Url {
    let mut url = String::from("data:text/html;charset=utf-8,");
    for byte in html.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.~".contains(&byte) {
            url.push(byte as char);
        } else {
            url.push_str(&format!("%{byte:02X}"));
        }
    }
    // A data: URL is always valid once encoded like this.
    engine_api::Url::parse(&url).expect("internal page URL")
}

const STOPPED_HTML: &str = r##"<!doctype html><html><head><meta charset="utf-8"><meta name="color-scheme" content="light dark"><meta name="rust-browser-new-tab"><title>Page stopped</title><style>
:root{color-scheme:light dark;--bg:#f5f5f7;--fg:#1d1d1f;--muted:#6e6e73;--glass:rgba(255,255,255,.72);--glass-hover:rgba(255,255,255,.9);--edge:rgba(0,0,0,.08);--accent:#0a7fb8;--glow:rgba(255,159,10,.12);--shadow:0 1px 2px rgba(0,0,0,.04),0 10px 30px rgba(0,0,0,.07);--spec:inset 0 1px 0 rgba(255,255,255,.75)}
@media (prefers-color-scheme:dark){:root{--bg:#0c0e11;--fg:#f5f5f7;--muted:#98989d;--glass:rgba(48,50,56,.55);--glass-hover:rgba(64,66,74,.7);--edge:rgba(255,255,255,.09);--accent:#5ccfe0;--glow:rgba(255,159,10,.08);--shadow:0 1px 2px rgba(0,0,0,.3),0 12px 34px rgba(0,0,0,.45);--spec:inset 0 1px 0 rgba(255,255,255,.10)}}
html,body{height:100%;margin:0;color:var(--fg);font:15px/1.45 -apple-system,BlinkMacSystemFont,"SF Pro Text","Segoe UI Variable Text","Segoe UI",system-ui,sans-serif;-webkit-font-smoothing:antialiased}
body{background:radial-gradient(900px 520px at 50% -8%,var(--glow),transparent 70%),var(--bg)}
h1{font:600 34px/1.12 -apple-system,BlinkMacSystemFont,"SF Pro Display","Segoe UI Variable Display","Segoe UI",system-ui,sans-serif;letter-spacing:-.022em;margin:0}
.glass{background:var(--glass);-webkit-backdrop-filter:blur(28px) saturate(180%);backdrop-filter:blur(28px) saturate(180%);border:.5px solid var(--edge);box-shadow:var(--spec),var(--shadow)}
.round{border-radius:18px}
@supports (corner-shape:squircle){.round{border-radius:30px;corner-shape:squircle}}
@keyframes rise{from{opacity:0;transform:translateY(12px) scale(.985)}to{opacity:1;transform:none}}@media (prefers-reduced-motion:no-preference){.lift{transition:transform .66s linear(0, 0.02923, 0.1013, 0.1999, 0.3123, 0.4284, 0.5411, 0.6404, 0.7339, 0.8143, 0.8812, 0.9351, 0.9767, 1.008, 1.028, 1.042, 1.05, 1.053, 1.052, 1.049, 1.044, 1.038, 1.032, 1.026, 1.021, 1.015, 1.011, 1.007, 1.004, 1.002, 1, 0.9988, 0.9979, 0.9974, 0.9976, 0.9982, 1),background .2s ease}.lift:hover{transform:translateY(-2px)}.lift:active{transform:scale(.96);transition-duration:.08s}.in{animation:rise .44s linear(0, 0.02484, 0.07904, 0.1516, 0.2341, 0.3203, 0.4121, 0.4934, 0.5688, 0.6373, 0.6984, 0.7521, 0.8019, 0.8412, 0.8744, 0.9021, 0.9249, 0.9435, 0.9596, 0.9713, 0.9805, 0.9876, 0.9929, 0.9972, 0.9999, 1.002, 1.003, 1.004, 1.004, 1.003, 1.002, 1) both}.d1{animation-delay:.04s}.d2{animation-delay:.08s}}@media (prefers-reduced-motion:reduce){.in{animation:fade .16s ease-out both}}@keyframes fade{from{opacity:0}}
main{max-width:540px;margin:0 auto;padding:18vh 24px 0}
.card{padding:34px 34px 26px}
svg{width:44px;height:44px;fill:none;stroke:#e07a00;stroke-width:1.8;stroke-linejoin:round;stroke-linecap:round}
h1{font-size:26px;margin:16px 0 10px}
p{margin:0 0 12px}
.hint{color:var(--muted);font-size:14px}
</style></head><body><main><div class="card glass round in"><svg viewBox="0 0 24 24"><path d="M12 3 2.5 20h19z"/><path d="M12 10v4.5M12 17.5v.01"/></svg><h1>Oxide stopped this page</h1><p>{reason}</p>{hint}</div></main></body></html>"##;

/// True for the new tab page, whose address the address bar leaves empty.
pub fn is_new_tab(url: &str) -> bool {
    url.starts_with("data:text/html;charset=utf-8,") && url.contains("rust-browser-new-tab")
}

const NEW_TAB_HTML: &str = r##"<!doctype html><html><head><meta charset="utf-8"><meta name="color-scheme" content="light dark"><meta name="rust-browser-new-tab"><title>New tab</title><style>
:root{color-scheme:light dark;--bg:#f5f5f7;--fg:#1d1d1f;--muted:#6e6e73;--glass:rgba(255,255,255,.72);--glass-hover:rgba(255,255,255,.9);--edge:rgba(0,0,0,.08);--accent:#0a7fb8;--glow:rgba(64,196,206,.16);--shadow:0 1px 2px rgba(0,0,0,.04),0 10px 30px rgba(0,0,0,.07);--spec:inset 0 1px 0 rgba(255,255,255,.75)}
@media (prefers-color-scheme:dark){:root{--bg:#0c0e11;--fg:#f5f5f7;--muted:#98989d;--glass:rgba(48,50,56,.55);--glass-hover:rgba(64,66,74,.7);--edge:rgba(255,255,255,.09);--accent:#5ccfe0;--glow:rgba(64,196,206,.10);--shadow:0 1px 2px rgba(0,0,0,.3),0 12px 34px rgba(0,0,0,.45);--spec:inset 0 1px 0 rgba(255,255,255,.10)}}
html,body{height:100%;margin:0;color:var(--fg);font:15px/1.45 -apple-system,BlinkMacSystemFont,"SF Pro Text","Segoe UI Variable Text","Segoe UI",system-ui,sans-serif;-webkit-font-smoothing:antialiased}
body{background:radial-gradient(900px 520px at 50% -8%,var(--glow),transparent 70%),var(--bg)}
h1{font:600 34px/1.12 -apple-system,BlinkMacSystemFont,"SF Pro Display","Segoe UI Variable Display","Segoe UI",system-ui,sans-serif;letter-spacing:-.022em;margin:0}
.glass{background:var(--glass);-webkit-backdrop-filter:blur(28px) saturate(180%);backdrop-filter:blur(28px) saturate(180%);border:.5px solid var(--edge);box-shadow:var(--spec),var(--shadow)}
.round{border-radius:18px}
@supports (corner-shape:squircle){.round{border-radius:30px;corner-shape:squircle}}
@keyframes rise{from{opacity:0;transform:translateY(12px) scale(.985)}to{opacity:1;transform:none}}@media (prefers-reduced-motion:no-preference){.lift{transition:transform .66s linear(0, 0.02923, 0.1013, 0.1999, 0.3123, 0.4284, 0.5411, 0.6404, 0.7339, 0.8143, 0.8812, 0.9351, 0.9767, 1.008, 1.028, 1.042, 1.05, 1.053, 1.052, 1.049, 1.044, 1.038, 1.032, 1.026, 1.021, 1.015, 1.011, 1.007, 1.004, 1.002, 1, 0.9988, 0.9979, 0.9974, 0.9976, 0.9982, 1),background .2s ease}.lift:hover{transform:translateY(-2px)}.lift:active{transform:scale(.96);transition-duration:.08s}.in{animation:rise .44s linear(0, 0.02484, 0.07904, 0.1516, 0.2341, 0.3203, 0.4121, 0.4934, 0.5688, 0.6373, 0.6984, 0.7521, 0.8019, 0.8412, 0.8744, 0.9021, 0.9249, 0.9435, 0.9596, 0.9713, 0.9805, 0.9876, 0.9929, 0.9972, 0.9999, 1.002, 1.003, 1.004, 1.004, 1.003, 1.002, 1) both}.d1{animation-delay:.04s}.d2{animation-delay:.08s}}@media (prefers-reduced-motion:reduce){.in{animation:fade .16s ease-out both}}@keyframes fade{from{opacity:0}}
main{display:flex;flex-direction:column;align-items:center;padding:15vh 24px 40px}
header{display:flex;flex-direction:column;align-items:center;text-align:center;margin-bottom:36px}
.logo{width:76px;height:76px;margin-bottom:18px;filter:drop-shadow(0 8px 20px rgba(13,84,132,.28))}
.sub{color:var(--muted);font-size:15px;margin:10px 0 0;max-width:440px}
form{width:min(620px,100%);position:relative}
form svg{position:absolute;left:20px;top:50%;transform:translateY(-50%);width:18px;height:18px;fill:none;stroke:var(--muted);stroke-width:2;stroke-linecap:round}
input{width:100%;box-sizing:border-box;height:56px;padding:0 24px 0 52px;font:inherit;font-size:16px;color:inherit;outline:none;transition:box-shadow .2s ease,background .2s ease}
input::placeholder{color:var(--muted)}
input:focus{background:var(--glass-hover);box-shadow:var(--shadow),0 0 0 4px color-mix(in srgb,var(--accent) 22%,transparent)}
nav{display:grid;grid-template-columns:repeat(4,104px);gap:10px;margin-top:44px}
nav a{display:flex;flex-direction:column;align-items:center;gap:9px;padding:12px 4px;color:inherit;text-decoration:none;font-size:12.5px}
nav i{width:56px;height:56px;display:grid;place-items:center;font-style:normal;font-weight:600;font-size:21px;color:var(--accent);border-radius:16px}
@supports (corner-shape:squircle){nav i{border-radius:26px;corner-shape:squircle}}
nav a:hover i{background:var(--glass-hover)}
nav span{max-width:92px;white-space:nowrap;overflow:hidden;text-overflow:ellipsis;color:var(--muted)}
</style></head><body><main><header class="in"><svg class="logo" viewBox="0 0 1024 1024" aria-hidden="true"><defs><clipPath id="oc"><path d="M924 500 924 627 923 667 922 696 920 720 918 740 916 758 913 773 909 787 905 800 901 812 896 823 891 833 884 842 878 851 871 859 863 866 854 872 845 879 835 884 824 889 812 893 799 897 785 901 770 904 752 906 732 908 708 910 679 911 639 912 512 912 385 912 345 911 316 910 292 908 272 906 254 904 239 901 225 897 212 893 200 889 189 884 179 879 170 872 161 866 153 859 146 851 140 842 133 833 128 823 123 812 119 800 115 787 111 773 108 758 106 740 104 720 102 696 101 667 100 627 100 500 100 373 101 333 102 304 104 280 106 260 108 242 111 227 115 213 119 200 123 188 128 177 133 167 140 158 146 149 153 141 161 134 170 128 179 121 189 116 200 111 212 107 225 103 239 99 254 96 272 94 292 92 316 90 345 89 385 88 512 88 639 88 679 89 708 90 732 92 752 94 770 96 785 99 799 103 812 107 824 111 835 116 845 121 854 128 863 134 871 141 878 149 884 158 891 167 896 177 901 188 905 200 909 213 913 227 916 242 918 260 920 280 922 304 923 333 924 373Z"/></clipPath><linearGradient id="og" x1=".2" y1="0" x2=".32" y2="1"><stop offset="0" stop-color="#6ee2de"/><stop offset=".45" stop-color="#26a6ba"/><stop offset="1" stop-color="#0a5684"/></linearGradient><radialGradient id="ol" cx=".3" cy=".08" r=".85"><stop offset="0" stop-color="#fff" stop-opacity=".27"/><stop offset="1" stop-color="#fff" stop-opacity="0"/></radialGradient><radialGradient id="od" cx=".8" cy="1.05" r=".7"><stop offset="0" stop-color="#03284f" stop-opacity=".35"/><stop offset="1" stop-color="#03284f" stop-opacity="0"/></radialGradient><linearGradient id="ow" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#fff"/><stop offset=".55" stop-color="#f0fcfc"/><stop offset="1" stop-color="#c4ecf2"/></linearGradient><radialGradient id="os" cx=".32" cy=".3" r=".6"><stop offset="0" stop-color="#fff"/><stop offset="1" stop-color="#fff" stop-opacity="0"/></radialGradient><linearGradient id="or" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#fff" stop-opacity=".6"/><stop offset=".5" stop-color="#a0e6eb" stop-opacity=".2"/><stop offset="1" stop-color="#0a466e" stop-opacity=".4"/></linearGradient><filter id="of" x="-20%" y="-20%" width="140%" height="150%"><feDropShadow dx="0" dy="18" stdDeviation="24" flood-color="#02264a" flood-opacity=".42"/></filter></defs><g clip-path="url(#oc)"><rect width="1024" height="1024" fill="url(#og)"/><rect width="1024" height="1024" fill="url(#ol)"/><rect width="1024" height="1024" fill="url(#od)"/><g filter="url(#of)"><path d="M753 383 760 394 766 407 771 419 776 431 780 444 784 457 787 470 789 484 791 497 792 511 792 524 792 537 791 551 789 564 787 578 784 591 781 604 777 617 772 629 767 642 761 654 754 666 747 677 739 688 731 699 723 709 714 719 704 729 694 738 684 746 673 754 661 762 650 769 638 775 626 781 613 786 601 791 588 795 575 798 562 801 548 803 535 804 521 805 508 805 494 804 481 803 468 801 454 799 441 796 428 792 415 788 403 783 391 777 379 771 367 764 356 757 345 749 334 741 324 732 314 723 305 713 296 703 288 692 280 681 273 670 266 658 260 646 254 634 249 622 245 609 241 596 238 583 236 569 234 556 233 543 232 529 232 516 233 502 234 489 236 475 239 462 242 449 246 436 251 424 256 411 262 399 268 387 275 376 283 364 291 353 299 343 308 333 318 323 328 314 338 306 349 298 360 290 371 283 383 276 395 270 408 265 420 260 433 256 446 253 459 250 473 248 486 246 500 245 513 245 526 245 540 246 553 248 567 250 580 253 593 257 606 261 618 266 630 271 643 277 654 284 642 286 631 290 620 295 610 302 601 310 593 319 587 329 582 340 578 352 576 364 576 376 577 388 577 388 567 383 557 380 547 377 537 375 526 374 515 373 505 373 494 374 484 376 473 378 463 381 453 385 444 389 434 394 425 400 417 407 409 413 401 421 394 429 388 437 382 446 377 456 372 465 368 475 365 485 363 496 361 506 360 517 360 527 361 538 362 549 364 559 367 569 370 579 374 589 379 599 384 608 391 616 397 625 405 632 412 640 421 646 429 653 438 658 448 663 458 667 468 670 478 673 488 675 499 676 510 677 520 677 531 676 541 674 552 672 562 669 572 665 581 660 591 655 600 649 608 643 616 636 624 628 630 620 637 612 643 603 648 593 652 584 656 574 659 564 661 553 663 543 664 532 664 522 663 511 662 500 660 490 657 480 654 470 649 460 661 461 673 461 685 459 697 455 708 450 718 444 727 436 735 427 742 417 747 406 751 395 753 383Z" fill="url(#ow)"/><circle cx="665" cy="372" r="61" fill="url(#ow)"/></g><circle cx="665" cy="372" r="61" fill="url(#os)"/><path d="M924 500 924 627 923 667 922 696 920 720 918 740 916 758 913 773 909 787 905 800 901 812 896 823 891 833 884 842 878 851 871 859 863 866 854 872 845 879 835 884 824 889 812 893 799 897 785 901 770 904 752 906 732 908 708 910 679 911 639 912 512 912 385 912 345 911 316 910 292 908 272 906 254 904 239 901 225 897 212 893 200 889 189 884 179 879 170 872 161 866 153 859 146 851 140 842 133 833 128 823 123 812 119 800 115 787 111 773 108 758 106 740 104 720 102 696 101 667 100 627 100 500 100 373 101 333 102 304 104 280 106 260 108 242 111 227 115 213 119 200 123 188 128 177 133 167 140 158 146 149 153 141 161 134 170 128 179 121 189 116 200 111 212 107 225 103 239 99 254 96 272 94 292 92 316 90 345 89 385 88 512 88 639 88 679 89 708 90 732 92 752 94 770 96 785 99 799 103 812 107 824 111 835 116 845 121 854 128 863 134 871 141 878 149 884 158 891 167 896 177 901 188 905 200 909 213 913 227 916 242 918 260 920 280 922 304 923 333 924 373Z" fill="none" stroke="url(#or)" stroke-width="7"/></g></svg><h1>Oxide</h1></header><form class="in d1" action="https://www.google.com/search" method="get"><svg viewBox="0 0 20 20"><circle cx="8.5" cy="8.5" r="5.5"/><path d="M13 13l4 4"/></svg><input class="glass round" name="q" placeholder="Search Google" autocomplete="off" autofocus></form><!--tiles--></main></body></html>"##;

const BANK_TAB_HTML: &str = r##"<!doctype html><html><head><meta charset="utf-8"><meta name="color-scheme" content="light dark"><meta name="rust-browser-new-tab"><title>Bank mode</title><style>
:root{color-scheme:light dark;--bg:#f5f5f7;--fg:#1d1d1f;--muted:#6e6e73;--glass:rgba(255,255,255,.72);--glass-hover:rgba(255,255,255,.9);--edge:rgba(0,0,0,.08);--accent:#1a7f37;--glow:rgba(52,199,89,.14);--shadow:0 1px 2px rgba(0,0,0,.04),0 10px 30px rgba(0,0,0,.07);--spec:inset 0 1px 0 rgba(255,255,255,.75)}
@media (prefers-color-scheme:dark){:root{--bg:#0c0e11;--fg:#f5f5f7;--muted:#98989d;--glass:rgba(48,50,56,.55);--glass-hover:rgba(64,66,74,.7);--edge:rgba(255,255,255,.09);--accent:#4cd471;--glow:rgba(52,199,89,.09);--shadow:0 1px 2px rgba(0,0,0,.3),0 12px 34px rgba(0,0,0,.45);--spec:inset 0 1px 0 rgba(255,255,255,.10)}}
html,body{height:100%;margin:0;color:var(--fg);font:15px/1.45 -apple-system,BlinkMacSystemFont,"SF Pro Text","Segoe UI Variable Text","Segoe UI",system-ui,sans-serif;-webkit-font-smoothing:antialiased}
body{background:radial-gradient(900px 520px at 50% -8%,var(--glow),transparent 70%),var(--bg)}
h1{font:600 34px/1.12 -apple-system,BlinkMacSystemFont,"SF Pro Display","Segoe UI Variable Display","Segoe UI",system-ui,sans-serif;letter-spacing:-.022em;margin:0}
.glass{background:var(--glass);-webkit-backdrop-filter:blur(28px) saturate(180%);backdrop-filter:blur(28px) saturate(180%);border:.5px solid var(--edge);box-shadow:var(--spec),var(--shadow)}
.round{border-radius:18px}
@supports (corner-shape:squircle){.round{border-radius:30px;corner-shape:squircle}}
@keyframes rise{from{opacity:0;transform:translateY(12px) scale(.985)}to{opacity:1;transform:none}}@media (prefers-reduced-motion:no-preference){.lift{transition:transform .66s linear(0, 0.02923, 0.1013, 0.1999, 0.3123, 0.4284, 0.5411, 0.6404, 0.7339, 0.8143, 0.8812, 0.9351, 0.9767, 1.008, 1.028, 1.042, 1.05, 1.053, 1.052, 1.049, 1.044, 1.038, 1.032, 1.026, 1.021, 1.015, 1.011, 1.007, 1.004, 1.002, 1, 0.9988, 0.9979, 0.9974, 0.9976, 0.9982, 1),background .2s ease}.lift:hover{transform:translateY(-2px)}.lift:active{transform:scale(.96);transition-duration:.08s}.in{animation:rise .44s linear(0, 0.02484, 0.07904, 0.1516, 0.2341, 0.3203, 0.4121, 0.4934, 0.5688, 0.6373, 0.6984, 0.7521, 0.8019, 0.8412, 0.8744, 0.9021, 0.9249, 0.9435, 0.9596, 0.9713, 0.9805, 0.9876, 0.9929, 0.9972, 0.9999, 1.002, 1.003, 1.004, 1.004, 1.003, 1.002, 1) both}.d1{animation-delay:.04s}.d2{animation-delay:.08s}}@media (prefers-reduced-motion:reduce){.in{animation:fade .16s ease-out both}}@keyframes fade{from{opacity:0}}
main{display:flex;flex-direction:column;align-items:center;padding:16vh 24px 40px;text-align:center}
.shield{width:64px;height:64px;margin-bottom:20px;color:var(--accent)}
.sub{color:var(--muted);font-size:15px;margin:12px 0 36px;max-width:500px}
nav{display:flex;flex-wrap:wrap;gap:12px;justify-content:center;max-width:640px}
nav a{padding:12px 20px;color:inherit;text-decoration:none;font-weight:500;border-radius:14px}
@supports (corner-shape:squircle){nav a{border-radius:24px;corner-shape:squircle}}
nav a:hover{background:var(--glass-hover)}
</style></head><body><main class="in"><svg class="shield" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linejoin="round" stroke-linecap="round"><path d="M12 2.8 4.5 5.6v5.6c0 4.6 3.1 8.6 7.5 10 4.4-1.4 7.5-5.4 7.5-10V5.6z"/><path d="m8.8 12.2 2.3 2.3 4.3-4.6"/></svg><h1>Bank mode</h1><p class="sub">This window is sealed off from your other tabs. It only opens banks and payment sites, keeps nothing on disk, and clears what you copy after 30 seconds.</p><nav><a class="glass lift" href="https://www.kotak.com/">Kotak</a><a class="glass lift" href="https://www.hdfcbank.com/">HDFC Bank</a><a class="glass lift" href="https://www.icicibank.com/">ICICI Bank</a><a class="glass lift" href="https://www.onlinesbi.sbi/">SBI</a><a class="glass lift" href="https://www.axisbank.com/">Axis Bank</a></nav></main></body></html>"##;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_parse() {
        assert_eq!(
            Command::parse(r#"{"cmd":"navigate","text":"rust"}"#),
            Some(Command::Navigate {
                text: "rust".into()
            })
        );
        assert_eq!(
            Command::parse(r#"{"cmd":"close_tab"}"#),
            Some(Command::CloseTab { id: None })
        );
        assert_eq!(
            Command::parse(r#"{"cmd":"close_tab","id":3}"#),
            Some(Command::CloseTab { id: Some(3) })
        );
        assert_eq!(Command::parse(r#"{"cmd":"format_disk"}"#), None);
        assert_eq!(Command::parse("not json"), None);
    }

    #[test]
    fn the_new_tab_page_is_recognised() {
        let url = new_tab_url();
        assert!(is_new_tab(url.as_str()));
        assert!(!is_new_tab("https://example.com/"));
        assert!(!url.as_str().contains(' '));
        for mode in Mode::ALL {
            assert!(is_new_tab(new_tab_url_for(mode).as_str()));
        }
        // The mode's line sits under its heading, inside the header, so the search box keeps
        // its distance from it.
        for (mode, heading) in [(Mode::Focus, "Focus"), (Mode::Private, "Private")] {
            let page = new_tab_url_for(mode);
            let page = page.as_str();
            let header = format!("%3Ch1%3E{heading}%3C%2Fh1%3E%3Cp%20class%3D%22sub%22%3E");
            assert!(page.contains(&header), "{mode:?}");
            assert!(
                page.contains("%3C%2Fp%3E%3C%2Fheader%3E%3Cform"),
                "{mode:?}"
            );
        }
        let stopped = stopped_page_url("<b>fake</b> site", true);
        assert!(is_new_tab(stopped.as_str()));
        assert!(!stopped.as_str().contains("<b>"));
    }

    #[test]
    fn state_script_escapes_titles() {
        let state = State {
            tabs: vec![TabView {
                id: 1,
                title: "</script><b>\"hi\"".into(),
                loading: false,
                active: true,
                crashed: false,
                favicon: None,
                asleep: false,
                group: None,
            }],
            address: String::new(),
            can_go_back: false,
            can_go_forward: false,
            loading: false,
            active_id: 1,
            zoom: 100,
            mode: Mode::Bank,
            open_modes: vec![Mode::Everyday, Mode::Bank],
            notice: None,
            focus_minutes: None,
            focus_break: false,
            focus_round: None,
            focus_plan: None,
            lockdown: None,
            lock_sequence: "",
            focus_lockdown: false,
            bookmarked: None,
            frameless: true,
            maximized: false,
            compact: true,
            window_active: true,
        };
        let script = state.script();
        assert!(script.starts_with("window.ui && window.ui.update({"));
        assert!(script.contains(r#"\"hi\""#));
        assert!(script.contains("canGoBack"));
        assert!(script.contains("activeId"));
        assert!(script.contains(r#""mode":"bank""#));
    }

    #[test]
    fn zoom_and_focus_commands_parse() {
        assert_eq!(
            Command::parse(r#"{"cmd":"zoom_in"}"#),
            Some(Command::ZoomIn)
        );
        assert_eq!(
            Command::parse(r#"{"cmd":"zoom_reset"}"#),
            Some(Command::ZoomReset)
        );
        assert_eq!(
            Command::parse(r#"{"cmd":"focus_address"}"#),
            Some(Command::FocusAddress)
        );
        assert_eq!(
            Command::parse(r#"{"cmd":"open_anyway","url":"https://a.com/"}"#),
            Some(Command::OpenAnyway {
                url: "https://a.com/".into()
            })
        );
        assert_eq!(
            Command::parse(r#"{"cmd":"switch_mode","mode":"focus"}"#),
            Some(Command::SwitchMode { mode: Mode::Focus })
        );
        assert_eq!(
            Command::for_shortcut(engine_api::Shortcut::PrivateMode),
            Command::SwitchMode {
                mode: Mode::Private
            }
        );
        assert_eq!(
            Command::for_shortcut(engine_api::Shortcut::TabAt(8)),
            Command::ActivateIndex { index: 8 }
        );
    }
}

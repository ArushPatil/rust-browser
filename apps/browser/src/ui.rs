//! The interface page (tab strip and toolbar): what it sends us and what we send it.

use serde::{Deserialize, Serialize};

use crate::modes::Mode;

/// The interface page, built into the binary.
pub const HTML: &str = include_str!("ui/chrome.html");

/// Height of the tab strip plus toolbar, in logical pixels. Must match `chrome.html`.
pub const HEIGHT: f64 = 84.0;

/// What the interface page asks the browser to do.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum Command {
    /// The page loaded and wants the current state.
    Ready,
    /// Load what was typed in the address bar.
    Navigate {
        text: String,
    },
    NewTab,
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
    /// Start a new Focus session.
    StartFocus,
    /// Bookmark the page showing, or remove its bookmark.
    ToggleBookmark,
}

impl Command {
    /// The command for a browser shortcut, whichever engine or window saw the key.
    pub fn for_shortcut(shortcut: engine_api::Shortcut) -> Self {
        use engine_api::Shortcut as S;
        match shortcut {
            S::NewTab => Self::NewTab,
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
        }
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
    /// Whether the page showing is bookmarked; `None` hides the star (no web page, or a
    /// mode that keeps nothing).
    pub bookmarked: Option<bool>,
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
    let mut html = String::from("<nav>");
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
            "<a href=\"{}\" title=\"{}\"><i>{}</i><span>{}</span></a>",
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
            "<h1>Ruster</h1>",
            "<h1>Focus</h1><p>Distracting sites are blocked while the timer runs.</p>",
        ),
        Mode::Private => search.replace(
            "<h1>Ruster</h1>",
            "<h1>Private</h1><p>Nothing from Private mode is kept after you close it.</p>",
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

const STOPPED_HTML: &str = r#"<!doctype html><html><head><meta charset="utf-8"><meta name="color-scheme" content="light dark"><meta name="rust-browser-new-tab"><title>Page stopped</title><style>
:root{color-scheme:light dark;--bg:#f6f7f9;--fg:#1f2328;--muted:#656d76;--warn:#b35900}
@media (prefers-color-scheme:dark){:root{--bg:#1b1c20;--fg:#e6e7ea;--muted:#9aa0a8;--warn:#f0a050}}
html,body{height:100%;margin:0;background:var(--bg);color:var(--fg);font:16px "Segoe UI Variable Text","Segoe UI",system-ui,sans-serif}
main{max-width:560px;margin:0 auto;padding:20vh 24px 0}
svg{width:44px;height:44px;fill:none;stroke:var(--warn);stroke-width:1.8;stroke-linejoin:round;stroke-linecap:round}
h1{font-size:24px;font-weight:600;margin:18px 0 10px}
p{line-height:1.55;margin:0 0 10px}
.hint{color:var(--muted);font-size:14px}
</style></head><body><main><svg viewBox="0 0 24 24"><path d="M12 3 2.5 20h19z"/><path d="M12 10v4.5M12 17.5v.01"/></svg><h1>Ruster stopped this page</h1><p>{reason}</p>{hint}</main></body></html>"#;

/// True for the new tab page, whose address the address bar leaves empty.
pub fn is_new_tab(url: &str) -> bool {
    url.starts_with("data:text/html;charset=utf-8,") && url.contains("rust-browser-new-tab")
}

const NEW_TAB_HTML: &str = r##"<!doctype html><html><head><meta charset="utf-8"><meta name="color-scheme" content="light dark"><meta name="rust-browser-new-tab"><title>New tab</title><style>
:root{color-scheme:light dark;--bg:#f6f7f9;--fg:#1f2328;--muted:#656d76;--box:#fff;--line:#d8dde3;--accent:#0b6bcb;--tile:#eef1f4}
@media (prefers-color-scheme:dark){:root{--bg:#1b1c20;--fg:#e6e7ea;--muted:#9aa0a8;--box:#26272c;--line:#3a3c43;--accent:#5aa2ff;--tile:#2b2d33}}
html,body{height:100%;margin:0;background:var(--bg);color:var(--fg);font:16px "Segoe UI Variable Text","Segoe UI",system-ui,sans-serif}
main{display:flex;flex-direction:column;align-items:center;padding-top:18vh;min-height:70%}
.logo{width:64px;height:64px;margin-bottom:12px}
h1{font-weight:600;font-size:30px;margin:0 0 26px;letter-spacing:-.4px}
form{width:min(600px,88%);position:relative}
form svg{position:absolute;left:18px;top:50%;transform:translateY(-50%);width:18px;height:18px;fill:none;stroke:var(--muted);stroke-width:2;stroke-linecap:round}
input{width:100%;box-sizing:border-box;padding:15px 22px 15px 48px;font:inherit;color:inherit;background:var(--box);border:1px solid var(--line);border-radius:26px;outline:none;box-shadow:0 1px 3px rgba(0,0,0,.06)}
input:focus{border-color:var(--accent);box-shadow:0 0 0 3px color-mix(in srgb,var(--accent) 20%,transparent)}
p{color:var(--muted);font-size:13px;margin:14px 0 0}
nav{display:grid;grid-template-columns:repeat(4,96px);gap:14px;margin-top:38px}
nav a{display:flex;flex-direction:column;align-items:center;gap:8px;padding:12px 4px;border-radius:12px;color:inherit;text-decoration:none;font-size:12.5px}
nav a:hover{background:var(--tile)}
nav i{width:44px;height:44px;border-radius:50%;display:grid;place-items:center;background:var(--tile);font-style:normal;font-weight:600;font-size:18px;color:var(--accent)}
nav a:hover i{background:var(--box)}
nav span{max-width:88px;white-space:nowrap;overflow:hidden;text-overflow:ellipsis}
</style></head><body><main><svg class="logo" viewBox="0 0 1024 1024" aria-hidden="true"><defs><linearGradient id="rg" x1="0" y1="0" x2=".55" y2="1"><stop offset="0" stop-color="#f7803e"/><stop offset="1" stop-color="#a82812"/></linearGradient><mask id="rh"><rect width="1024" height="1024" fill="#fff"/><rect x="514" y="354" width="156" height="106" rx="53" fill="#000"/><rect x="514" y="354" width="40" height="106" fill="#000"/></mask></defs><rect x="64" y="64" width="896" height="896" rx="220" fill="url(#rg)"/><g fill="#fff" mask="url(#rh)"><rect x="402" y="242" width="112" height="540"/><rect x="402" y="242" width="380" height="330" rx="165"/><rect x="402" y="242" width="200" height="112"/><rect x="402" y="460" width="200" height="112"/><path d="M552 471h132l158 311H710z"/></g><g fill="#fff" fill-opacity=".75"><rect x="246" y="312" width="110" height="48" rx="24"/><rect x="186" y="457" width="170" height="48" rx="24"/><rect x="246" y="602" width="110" height="48" rx="24"/></g></svg><h1>Ruster</h1><form action="https://www.google.com/search" method="get"><svg viewBox="0 0 20 20"><circle cx="8.5" cy="8.5" r="5.5"/><path d="M13 13l4 4"/></svg><input name="q" placeholder="Search Google" autocomplete="off"></form><!--tiles--></main></body></html>"##;

const BANK_TAB_HTML: &str = r#"<!doctype html><html><head><meta charset="utf-8"><meta name="color-scheme" content="light dark"><meta name="rust-browser-new-tab"><title>Bank mode</title><style>
:root{color-scheme:light dark;--bg:#f3f8f4;--fg:#1f2328;--box:#fff;--line:#cfe0d3;--accent:#1a7f37}
@media (prefers-color-scheme:dark){:root{--bg:#18201a;--fg:#e6e7ea;--box:#222b24;--line:#33463a;--accent:#4cc26b}}
html,body{height:100%;margin:0;background:var(--bg);color:var(--fg);font:16px system-ui,"Segoe UI",sans-serif}
main{display:flex;flex-direction:column;align-items:center;justify-content:center;height:80%;text-align:center}
h1{font-weight:600;font-size:28px;margin:0 0 10px}
p{opacity:.7;font-size:14px;margin:0 0 22px;max-width:520px;line-height:1.5}
nav{display:flex;flex-wrap:wrap;gap:10px;justify-content:center;max-width:620px}
a{padding:10px 16px;border-radius:20px;background:var(--box);border:1px solid var(--line);color:inherit;text-decoration:none}
a:hover{border-color:var(--accent)}
</style></head><body><main><h1>Bank mode</h1><p>This window is sealed off from your other tabs. It only opens banks and payment sites, keeps nothing on disk, and clears what you copy after 30 seconds.</p><nav><a href="https://www.kotak.com/">Kotak</a><a href="https://www.hdfcbank.com/">HDFC Bank</a><a href="https://www.icicibank.com/">ICICI Bank</a><a href="https://www.onlinesbi.sbi/">SBI</a><a href="https://www.axisbank.com/">Axis Bank</a></nav></main></body></html>"#;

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
            bookmarked: None,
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

//! The interface page (tab strip and toolbar): what it sends us and what we send it.

use serde::{Deserialize, Serialize};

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
    /// Move the active tab to the other engine.
    SwitchEngine,
    /// Give keyboard focus back to the page (Escape in the address bar).
    FocusPage,
    /// Put keyboard focus in the address bar (Ctrl+L from a page).
    FocusAddress,
    ZoomIn,
    ZoomOut,
    ZoomReset,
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
    pub engine: &'static str,
    pub active: bool,
    pub crashed: bool,
    /// The site's icon as an image URL, when the engine found one.
    pub favicon: Option<String>,
    /// Closed to save memory; it reopens when someone picks it.
    pub asleep: bool,
    /// Why the tab is in its engine, for the tooltip on its engine dot.
    pub reason: String,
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
    /// "servo" or "system".
    pub engine: &'static str,
    /// What the system webview is called on this OS, for the engine button.
    pub system_name: &'static str,
    /// Why the active tab is in its engine, for the engine button's tooltip.
    pub engine_reason: String,
    /// The active tab's id, so the interface can tell when the tab changes.
    pub active_id: u64,
    /// The active tab's zoom in percent; 100 hides the zoom button.
    pub zoom: u32,
}

impl State {
    /// A script that hands this state to the interface page.
    pub fn script(&self) -> String {
        let json = serde_json::to_string(self).unwrap_or_else(|_| "null".to_owned());
        format!("window.ui && window.ui.update({json});")
    }
}

/// What the system webview is called where we run.
pub const SYSTEM_NAME: &str = if cfg!(windows) { "Edge" } else { "WebKit" };

/// The page a new tab opens on: a search box. A `data:` URL so it needs no files.
pub fn new_tab_url() -> engine_api::Url {
    let mut url = String::from("data:text/html;charset=utf-8,");
    for byte in NEW_TAB_HTML.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.~".contains(&byte) {
            url.push(byte as char);
        } else {
            url.push_str(&format!("%{byte:02X}"));
        }
    }
    // A data: URL is always valid once encoded like this.
    engine_api::Url::parse(&url).expect("new tab page URL")
}

/// True for the new tab page, whose address the address bar leaves empty.
pub fn is_new_tab(url: &str) -> bool {
    url.starts_with("data:text/html;charset=utf-8,") && url.contains("rust-browser-new-tab")
}

const NEW_TAB_HTML: &str = r#"<!doctype html><html><head><meta charset="utf-8"><meta name="color-scheme" content="light dark"><meta name="rust-browser-new-tab"><title>New tab</title><style>
:root{color-scheme:light dark;--bg:#f7f8fa;--fg:#1f2328;--box:#fff;--line:#d0d7de;--accent:#0b6bcb}
@media (prefers-color-scheme:dark){:root{--bg:#1b1c20;--fg:#e6e7ea;--box:#26272c;--line:#3a3c43;--accent:#5aa2ff}}
html,body{height:100%;margin:0;background:var(--bg);color:var(--fg);font:16px system-ui,"Segoe UI",sans-serif}
main{display:flex;flex-direction:column;align-items:center;justify-content:center;height:80%}
h1{font-weight:600;font-size:28px;margin:0 0 24px;letter-spacing:-.3px}
form{width:min(560px,86%)}
input{width:100%;box-sizing:border-box;padding:14px 20px;font:inherit;color:inherit;background:var(--box);border:1px solid var(--line);border-radius:24px;outline:none}
input:focus{border-color:var(--accent)}
p{opacity:.6;font-size:13px;margin-top:14px}
</style></head><body><main><h1>Rust Browser</h1><form action="https://duckduckgo.com/html/" method="get"><input name="q" placeholder="Search DuckDuckGo" autocomplete="off"></form><p>Pages open in Servo. Sites that need it open in the system engine.</p></main></body></html>"#;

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
    }

    #[test]
    fn state_script_escapes_titles() {
        let state = State {
            tabs: vec![TabView {
                id: 1,
                title: "</script><b>\"hi\"".into(),
                loading: false,
                engine: "servo",
                active: true,
                crashed: false,
                favicon: None,
                asleep: false,
                reason: String::new(),
            }],
            address: String::new(),
            can_go_back: false,
            can_go_forward: false,
            loading: false,
            engine: "servo",
            system_name: SYSTEM_NAME,
            engine_reason: String::new(),
            active_id: 1,
            zoom: 100,
        };
        let script = state.script();
        assert!(script.starts_with("window.ui && window.ui.update({"));
        assert!(script.contains(r#"\"hi\""#));
        assert!(script.contains("canGoBack"));
        assert!(script.contains("activeId"));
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
            Command::for_shortcut(engine_api::Shortcut::TabAt(8)),
            Command::ActivateIndex { index: 8 }
        );
    }
}

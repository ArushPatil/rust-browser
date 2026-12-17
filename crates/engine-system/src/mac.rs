//! macOS page shortcuts and data stores. Plain data, so it builds and is tested on every
//! platform; only the macOS code calls it.
#![cfg_attr(not(target_os = "macos"), allow(dead_code))]

use engine_api::Shortcut;
use std::path::Path;

/// First word of every report from a page, so other messages are never read as ours.
const TAG: &str = "oxide";

/// Runs in every page's top frame on macOS, where wry gives us no other way to hear
/// from a page:
/// - a Command-key press the browser owns is reported and kept from the page, because
///   WKWebView gives the window no key events while a page has focus;
/// - whether the page plays sound, so tabs that do are never put to sleep;
/// - `window.close()` in a window a page opened (a sign-in pop-up), which WebKit would
///   otherwise ignore.
pub(crate) const PAGE_SCRIPT: &str = r#"(() => {
  const post = (kind, value) => { try { window.ipc.postMessage("oxide\n" + kind + "\n" + value); } catch (_) {} };
  addEventListener("keydown", (e) => {
    if (!e.isTrusted || !e.metaKey || e.ctrlKey) return;
    const k = e.key.length === 1 ? e.key.toLowerCase() : e.key;
    if (!/^([twlrd0-9=+\-_\[\]{}]|Tab|PageUp|PageDown)$/.test(k) && !(k === "n" && e.shiftKey)) return;
    e.preventDefault();
    e.stopImmediatePropagation();
    post("key", e.key + "\n" + (e.shiftKey ? "1" : "0") + (e.altKey ? "1" : "0"));
  }, true);
  let sound = false;
  const media = () => {
    const on = [...document.querySelectorAll("video, audio")].some((m) => !m.paused && !m.ended && !m.muted && m.volume > 0);
    if (on !== sound) { sound = on; post("sound", on ? "1" : "0"); }
  };
  for (const type of ["play", "playing", "pause", "ended", "volumechange", "emptied"]) {
    document.addEventListener(type, media, true);
  }
  if (window.opener) {
    window.close = () => post("close", location.href);
  }
})();"#;

/// What a page reported through [`PAGE_SCRIPT`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PageMessage {
    /// A browser shortcut was pressed in the page.
    Key(Shortcut),
    /// The page started (true) or stopped (false) playing sound.
    Sound(bool),
    /// A page-opened window asked to close.
    Close,
}

/// Reads a page's report (see [`PAGE_SCRIPT`]). Command counts as Ctrl, as everywhere on
/// the Mac. Anything else a page sends is ignored.
pub(crate) fn page_message(body: &str) -> Option<PageMessage> {
    let mut parts = body.split('\n');
    if parts.next()? != TAG {
        return None;
    }
    match parts.next()? {
        "key" => {
            let key = parts.next()?;
            let flags = parts.next()?.as_bytes();
            if parts.next().is_some() || flags.len() != 2 || key.is_empty() || key.len() > 12 {
                return None;
            }
            Shortcut::for_key(key, true, flags[1] == b'1', flags[0] == b'1').map(PageMessage::Key)
        }
        "sound" => match (parts.next()?, parts.next()) {
            ("1", None) => Some(PageMessage::Sound(true)),
            ("0", None) => Some(PageMessage::Sound(false)),
            _ => None,
        },
        "close" => Some(PageMessage::Close),
        _ => None,
    }
}

/// A stable 16-byte WebKit data-store id for a profile folder, so a sealed profile gets
/// the same cookies and storage each run and never shares them with another profile.
pub(crate) fn store_id(dir: &Path) -> [u8; 16] {
    // Two FNV-1a passes with different seeds; this only has to be stable and spread out.
    let bytes = dir.to_string_lossy();
    let mut out = [0u8; 16];
    for (half, seed) in [0xcbf2_9ce4_8422_2325u64, 0x6c62_272e_07bb_0142]
        .iter()
        .enumerate()
    {
        let mut hash = *seed;
        for byte in bytes.as_bytes() {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        out[half * 8..half * 8 + 8].copy_from_slice(&hash.to_le_bytes());
    }
    // Mark it as a version-4 UUID so WebKit takes it as a normal identifier.
    out[6] = (out[6] & 0x0f) | 0x40;
    out[8] = (out[8] & 0x3f) | 0x80;
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_reports_are_read() {
        let key = |k: &str, flags: &str| page_message(&format!("oxide\nkey\n{k}\n{flags}"));
        assert_eq!(key("t", "00"), Some(PageMessage::Key(Shortcut::NewTab)));
        assert_eq!(key("W", "00"), Some(PageMessage::Key(Shortcut::CloseTab)));
        assert_eq!(key("[", "00"), Some(PageMessage::Key(Shortcut::Back)));
        assert_eq!(key("]", "00"), Some(PageMessage::Key(Shortcut::Forward)));
        assert_eq!(key("{", "10"), Some(PageMessage::Key(Shortcut::PrevTab)));
        assert_eq!(key("}", "10"), Some(PageMessage::Key(Shortcut::NextTab)));
        assert_eq!(
            key("n", "10"),
            Some(PageMessage::Key(Shortcut::PrivateMode))
        );
        assert_eq!(key("3", "00"), Some(PageMessage::Key(Shortcut::TabAt(2))));
        assert_eq!(key("t", "0"), None);
        assert_eq!(key("q", "00"), None);
        assert_eq!(
            page_message("oxide\nsound\n1"),
            Some(PageMessage::Sound(true))
        );
        assert_eq!(
            page_message("oxide\nsound\n0"),
            Some(PageMessage::Sound(false))
        );
        assert_eq!(page_message("oxide\nsound\n2"), None);
        assert_eq!(
            page_message("oxide\nclose\nhttps://a.test/"),
            Some(PageMessage::Close)
        );
        assert_eq!(page_message("hello"), None);
        assert_eq!(page_message("other\nclose\nx"), None);
    }

    #[test]
    fn store_ids_are_stable_and_distinct() {
        let a = store_id(Path::new("/Users/x/Library/Oxide/bank"));
        assert_eq!(a, store_id(Path::new("/Users/x/Library/Oxide/bank")));
        assert_ne!(a, store_id(Path::new("/Users/x/Library/Oxide/focus")));
        assert_eq!(a[6] >> 4, 4);
    }
}

//! macOS page shortcuts and data stores. Plain data, so it builds and is tested on every
//! platform; only the macOS code calls it.
#![cfg_attr(not(target_os = "macos"), allow(dead_code))]

use engine_api::Shortcut;
use std::path::Path;

/// First word of a key report from a page, so other messages are never read as keys.
const KEY_TAG: &str = "oxide-key";

/// Runs in every page's top frame on macOS. A Command-key press the browser owns is
/// reported to the browser and kept from the page; everything else is left alone.
pub(crate) const KEY_SCRIPT: &str = r#"(() => {
  const ours = /^([a-z0-9=+\-_\[\]{}]|Tab|PageUp|PageDown)$/i;
  addEventListener("keydown", (e) => {
    if (!e.isTrusted || !e.metaKey || e.ctrlKey || !ours.test(e.key)) return;
    const k = e.key.length === 1 ? e.key.toLowerCase() : e.key;
    if (!/^([twlrd0-9=+\-_\[\]{}]|Tab|PageUp|PageDown)$/.test(k) && !(k === "n" && e.shiftKey)) return;
    e.preventDefault();
    e.stopImmediatePropagation();
    try { window.ipc.postMessage("oxide-key\n" + e.key + "\n" + (e.shiftKey ? "1" : "0") + (e.altKey ? "1" : "0")); } catch (_) {}
  }, true);
})();"#;

/// Reads a page's key report (see [`KEY_SCRIPT`]) as a browser shortcut. Command counts
/// as Ctrl, as everywhere on the Mac.
pub(crate) fn shortcut_from_page(body: &str) -> Option<Shortcut> {
    let mut parts = body.split('\n');
    if parts.next()? != KEY_TAG {
        return None;
    }
    let key = parts.next()?;
    let flags = parts.next()?.as_bytes();
    if parts.next().is_some() || flags.len() != 2 || key.is_empty() || key.len() > 12 {
        return None;
    }
    Shortcut::for_key(key, true, flags[1] == b'1', flags[0] == b'1')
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
    fn page_key_reports_map_to_shortcuts() {
        assert_eq!(
            shortcut_from_page("oxide-key\nt\n00"),
            Some(Shortcut::NewTab)
        );
        assert_eq!(
            shortcut_from_page("oxide-key\nW\n00"),
            Some(Shortcut::CloseTab)
        );
        assert_eq!(shortcut_from_page("oxide-key\n[\n00"), Some(Shortcut::Back));
        assert_eq!(
            shortcut_from_page("oxide-key\n]\n00"),
            Some(Shortcut::Forward)
        );
        assert_eq!(
            shortcut_from_page("oxide-key\n{\n10"),
            Some(Shortcut::PrevTab)
        );
        assert_eq!(
            shortcut_from_page("oxide-key\n}\n10"),
            Some(Shortcut::NextTab)
        );
        assert_eq!(
            shortcut_from_page("oxide-key\nn\n10"),
            Some(Shortcut::PrivateMode)
        );
        assert_eq!(
            shortcut_from_page("oxide-key\n3\n00"),
            Some(Shortcut::TabAt(2))
        );
        assert_eq!(shortcut_from_page("hello"), None);
        assert_eq!(shortcut_from_page("oxide-key\nt\n0"), None);
        assert_eq!(shortcut_from_page("oxide-key\nt\n00\nx"), None);
        assert_eq!(shortcut_from_page("other\nt\n00"), None);
    }

    #[test]
    fn store_ids_are_stable_and_distinct() {
        let a = store_id(Path::new("/Users/x/Library/Oxide/bank"));
        assert_eq!(a, store_id(Path::new("/Users/x/Library/Oxide/bank")));
        assert_ne!(a, store_id(Path::new("/Users/x/Library/Oxide/focus")));
        assert_eq!(a[6] >> 4, 4);
    }
}

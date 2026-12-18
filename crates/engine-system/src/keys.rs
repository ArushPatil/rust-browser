//! Windows virtual-key codes to browser shortcuts. Plain data, so it builds and is tested
//! on every platform; only the Windows code calls it.

use engine_api::Shortcut;

/// The browser shortcut for a key press in a WebView2 page, if any. `vk` is the Windows
/// virtual-key code; the flags say which modifiers were held.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn shortcut_for_virtual_key(
    vk: u32,
    ctrl: bool,
    alt: bool,
    shift: bool,
) -> Option<Shortcut> {
    let letter;
    let key = match vk {
        0x41..=0x5A => {
            // 'A'..'Z': virtual-key codes are the upper-case ASCII letters.
            letter = char::from(vk as u8).to_ascii_lowercase().to_string();
            letter.as_str()
        }
        0x30..=0x39 | 0x60..=0x69 => {
            // Top-row and numpad digits.
            let digit = if vk >= 0x60 { vk - 0x60 } else { vk - 0x30 };
            letter = digit.to_string();
            letter.as_str()
        }
        0x09 => "Tab",
        0x21 => "PageUp",
        0x22 => "PageDown",
        0x25 => "ArrowLeft",
        0x27 => "ArrowRight",
        0x74 => "F5",
        0xA6 => "BrowserBack",
        0xA7 => "BrowserForward",
        0xBB => "=", // VK_OEM_PLUS, the =/+ key
        0xBD | 0x6D => "-",
        0x6B => "+",
        0xBC => ",", // VK_OEM_COMMA
        _ => return None,
    };
    Shortcut::for_key(key, ctrl, alt, shift)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letters_digits_and_named_keys_map() {
        assert_eq!(
            shortcut_for_virtual_key(0x54, true, false, false),
            Some(Shortcut::NewTab)
        );
        assert_eq!(
            shortcut_for_virtual_key(0x4C, true, false, false),
            Some(Shortcut::FocusAddress)
        );
        assert_eq!(shortcut_for_virtual_key(0x54, false, false, false), None);
        assert_eq!(
            shortcut_for_virtual_key(0x33, true, false, false),
            Some(Shortcut::TabAt(2))
        );
        assert_eq!(
            shortcut_for_virtual_key(0x60, true, false, false),
            Some(Shortcut::ZoomReset)
        );
        assert_eq!(
            shortcut_for_virtual_key(0x25, false, true, false),
            Some(Shortcut::Back)
        );
        assert_eq!(
            shortcut_for_virtual_key(0x74, false, false, false),
            Some(Shortcut::Reload)
        );
        assert_eq!(
            shortcut_for_virtual_key(0xBB, true, false, false),
            Some(Shortcut::ZoomIn)
        );
        // Ctrl+C must reach the page.
        assert_eq!(shortcut_for_virtual_key(0x43, true, false, false), None);
    }
}

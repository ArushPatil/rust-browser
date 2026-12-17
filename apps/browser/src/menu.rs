//! Native right-click menus and dropdowns for Servo pages. Servo says what a page wants
//! shown ([`PageMenu`]); this draws it with the OS's own menu (muda) at the mouse pointer
//! and reports the choice. Windows and macOS only; elsewhere nothing is shown.

use engine_servo::MenuEntry;
use winit::window::Window;

/// What the person picked.
// Only Windows and macOS show menus, so on Linux these go unused.
#[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
#[derive(Debug, PartialEq, Eq)]
pub enum Picked {
    /// The page's own item, by its index among the menu's items.
    Page(usize),
    /// One of the browser's extra items, by its index in `extras`.
    Extra(usize),
    Nothing,
}

/// Shows `entries`, then `extras` after a separator, at the mouse pointer over `window`.
/// Blocks until the menu closes.
#[cfg(any(windows, target_os = "macos"))]
pub fn show(window: &Window, entries: &[MenuEntry], extras: &[&str]) -> Picked {
    use muda::{CheckMenuItem, ContextMenu, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};

    let menu = Menu::new();
    let mut item = 0;
    for entry in entries {
        let added = match entry {
            MenuEntry::Item {
                label,
                enabled,
                checked,
            } => {
                let id = format!("page:{item}");
                item += 1;
                if *checked {
                    menu.append(&CheckMenuItem::with_id(id, label, *enabled, true, None))
                } else {
                    menu.append(&MenuItem::with_id(id, label, *enabled, None))
                }
            }
            MenuEntry::Heading(label) => menu.append(&MenuItem::new(label, false, None)),
            MenuEntry::Separator => menu.append(&PredefinedMenuItem::separator()),
        };
        if let Err(error) = added {
            log::warn!("building a page menu: {error}");
        }
    }
    if !extras.is_empty() {
        let _ = menu.append(&PredefinedMenuItem::separator());
        for (index, label) in extras.iter().enumerate() {
            let _ = menu.append(&MenuItem::with_id(
                format!("extra:{index}"),
                label,
                true,
                None,
            ));
        }
    }

    // Drop choices left over from an earlier menu.
    while MenuEvent::receiver().try_recv().is_ok() {}
    let Ok(handle) = window.window_handle() else {
        return Picked::Nothing;
    };
    // SAFETY: the handle comes from a live winit window that outlives this call; the menu
    // runs its own modal loop and returns before the window can close.
    let shown = unsafe {
        match handle.as_raw() {
            #[cfg(windows)]
            RawWindowHandle::Win32(handle) => {
                menu.show_context_menu_for_hwnd(handle.hwnd.get(), None)
            }
            #[cfg(target_os = "macos")]
            RawWindowHandle::AppKit(handle) => {
                menu.show_context_menu_for_nsview(handle.ns_view.as_ptr(), None)
            }
            _ => false,
        }
    };
    if !shown {
        return Picked::Nothing;
    }
    match MenuEvent::receiver().try_recv() {
        Ok(event) => parse(event.id.as_ref()),
        Err(_) => Picked::Nothing,
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn show(_window: &Window, _entries: &[MenuEntry], _extras: &[&str]) -> Picked {
    Picked::Nothing
}

/// Reads back the id an item was given in [`show`].
// Only Windows and macOS show menus, so on Linux these go unused.
#[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
fn parse(id: &str) -> Picked {
    let number = |text: &str| text.parse::<usize>().ok();
    if let Some(index) = id.strip_prefix("page:").and_then(number) {
        Picked::Page(index)
    } else if let Some(index) = id.strip_prefix("extra:").and_then(number) {
        Picked::Extra(index)
    } else {
        Picked::Nothing
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn item_ids_read_back() {
        assert_eq!(parse("page:3"), Picked::Page(3));
        assert_eq!(parse("extra:0"), Picked::Extra(0));
        assert_eq!(parse("page:x"), Picked::Nothing);
        assert_eq!(parse("other"), Picked::Nothing);
    }
}

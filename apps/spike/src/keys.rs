//! Turns winit keyboard events into the `keyboard_types` events Servo takes.
//! Covers what the spike needs (typing, Enter, arrows, editing keys), not every key.

use engine_api::keyboard_types::{
    Code, Key, KeyState, KeyboardEvent, Location, Modifiers, NamedKey,
};
use winit::event::{ElementState, KeyEvent};
use winit::keyboard::{Key as WinitKey, ModifiersState, NamedKey as WinitNamed};

pub fn modifiers(state: ModifiersState) -> Modifiers {
    let mut modifiers = Modifiers::empty();
    modifiers.set(Modifiers::SHIFT, state.shift_key());
    modifiers.set(Modifiers::CONTROL, state.control_key());
    modifiers.set(Modifiers::ALT, state.alt_key());
    modifiers.set(Modifiers::META, state.super_key());
    modifiers
}

fn named(key: WinitNamed) -> Option<Key> {
    let named = match key {
        WinitNamed::Space => return Some(Key::Character(" ".to_owned())),
        WinitNamed::Enter => NamedKey::Enter,
        WinitNamed::Tab => NamedKey::Tab,
        WinitNamed::Backspace => NamedKey::Backspace,
        WinitNamed::Delete => NamedKey::Delete,
        WinitNamed::Escape => NamedKey::Escape,
        WinitNamed::ArrowLeft => NamedKey::ArrowLeft,
        WinitNamed::ArrowRight => NamedKey::ArrowRight,
        WinitNamed::ArrowUp => NamedKey::ArrowUp,
        WinitNamed::ArrowDown => NamedKey::ArrowDown,
        WinitNamed::Home => NamedKey::Home,
        WinitNamed::End => NamedKey::End,
        WinitNamed::PageUp => NamedKey::PageUp,
        WinitNamed::PageDown => NamedKey::PageDown,
        WinitNamed::Shift => NamedKey::Shift,
        WinitNamed::Control => NamedKey::Control,
        WinitNamed::Alt => NamedKey::Alt,
        WinitNamed::Super => NamedKey::Meta,
        _ => return None,
    };
    Some(Key::Named(named))
}

/// Returns `None` for keys the spike doesn't forward.
pub fn to_keyboard_event(event: &KeyEvent, state: ModifiersState) -> Option<KeyboardEvent> {
    let key = match &event.logical_key {
        WinitKey::Character(text) => Key::Character(text.to_string()),
        WinitKey::Named(key) => named(*key)?,
        _ => return None,
    };
    Some(KeyboardEvent {
        state: match event.state {
            ElementState::Pressed => KeyState::Down,
            ElementState::Released => KeyState::Up,
        },
        key,
        code: Code::Unidentified,
        location: Location::Standard,
        modifiers: modifiers(state),
        repeat: event.repeat,
        is_composing: false,
    })
}

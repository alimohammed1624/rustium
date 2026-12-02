//! Translate GPUI input into CEF offscreen input events.

use cef::{ImplBrowserHost, KeyEvent, KeyEventType, MouseEvent};
use gpui::{Keystroke, Modifiers, MouseButton};

// cef_event_flags_t bits.
const SHIFT: u32 = 1 << 1;
const CONTROL: u32 = 1 << 2;
const ALT: u32 = 1 << 3;
const LEFT_BUTTON: u32 = 1 << 4;
const MIDDLE_BUTTON: u32 = 1 << 5;
const RIGHT_BUTTON: u32 = 1 << 6;
const COMMAND: u32 = 1 << 7;

pub fn modifiers(m: &Modifiers) -> u32 {
    let mut f = 0;
    if m.shift {
        f |= SHIFT;
    }
    if m.control {
        f |= CONTROL;
    }
    if m.alt {
        f |= ALT;
    }
    if m.platform {
        f |= COMMAND;
    }
    f
}

pub fn button_flag(button: Option<MouseButton>) -> u32 {
    match button {
        Some(MouseButton::Left) => LEFT_BUTTON,
        Some(MouseButton::Middle) => MIDDLE_BUTTON,
        Some(MouseButton::Right) => RIGHT_BUTTON,
        _ => 0,
    }
}

pub fn mouse_event(x: f32, y: f32, flags: u32) -> MouseEvent {
    MouseEvent {
        x: x.round() as i32,
        y: y.round() as i32,
        modifiers: flags,
    }
}

/// Windows virtual-key code for a GPUI key name (what Chromium's OSR path uses).
fn windows_key_code(key: &str) -> Option<i32> {
    Some(match key {
        "backspace" => 0x08,
        "tab" => 0x09,
        "enter" => 0x0D,
        "escape" => 0x1B,
        "space" => 0x20,
        "pageup" => 0x21,
        "pagedown" => 0x22,
        "end" => 0x23,
        "home" => 0x24,
        "left" => 0x25,
        "up" => 0x26,
        "right" => 0x27,
        "down" => 0x28,
        "insert" => 0x2D,
        "delete" => 0x2E,
        k if k.len() == 1 => {
            let c = k.chars().next()?;
            if c.is_ascii_alphanumeric() {
                c.to_ascii_uppercase() as i32
            } else {
                match c {
                    ';' => 0xBA,
                    '=' => 0xBB,
                    ',' => 0xBC,
                    '-' => 0xBD,
                    '.' => 0xBE,
                    '/' => 0xBF,
                    '`' => 0xC0,
                    '[' => 0xDB,
                    '\\' => 0xDC,
                    ']' => 0xDD,
                    '\'' => 0xDE,
                    _ => return None,
                }
            }
        }
        k if k.starts_with('f') && k.len() <= 3 => 0x6F + k[1..].parse::<i32>().ok()?,
        _ => return None,
    })
}

/// Send one GPUI keystroke to CEF as RAWKEYDOWN [+ CHAR] + KEYUP.
pub fn send_keystroke(host: &cef::BrowserHost, ks: &Keystroke) {
    let mods = modifiers(&ks.modifiers);
    let code = windows_key_code(&ks.key).unwrap_or(0);
    let base = KeyEvent {
        size: std::mem::size_of::<KeyEvent>(),
        modifiers: mods,
        windows_key_code: code,
        ..Default::default()
    };

    host.send_key_event(Some(&KeyEvent {
        type_: KeyEventType::RAWKEYDOWN,
        ..base.clone()
    }));

    // Text: whatever GPUI says this key types, unless a shortcut modifier is
    // held. Enter and Tab also need a CHAR event to act inside text fields.
    let text: Option<String> = match ks.key.as_str() {
        "enter" => Some("\r".into()),
        "tab" => Some("\t".into()),
        "space" => Some(" ".into()),
        _ if ks.modifiers.control || ks.modifiers.alt || ks.modifiers.platform => None,
        _ => ks.key_char.clone(),
    };
    if let Some(text) = text {
        for unit in text.encode_utf16() {
            host.send_key_event(Some(&KeyEvent {
                type_: KeyEventType::CHAR,
                character: unit,
                unmodified_character: unit,
                windows_key_code: unit as i32,
                ..base.clone()
            }));
        }
    }

    host.send_key_event(Some(&KeyEvent {
        type_: KeyEventType::KEYUP,
        ..base
    }));
}

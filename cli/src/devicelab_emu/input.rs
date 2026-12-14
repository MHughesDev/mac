//! Input: the parameters of `input_pointer`, `input_key` and `input_text` (the normative
//! `schemas/input.schema.json`, checked by hand here) and their translation to RFB events (X11 keysyms and pointer
//! button masks), which `server.rs` sends through the core's RFB client.

use serde_json::{Map, Value};

use super::wire::{as_int, PResult, ProtoError};

pub const BUTTON_LEFT: u8 = 1;
pub const BUTTON_MIDDLE: u8 = 2;
pub const BUTTON_RIGHT: u8 = 4;
pub const WHEEL_UP: u8 = 8;
pub const WHEEL_DOWN: u8 = 16;
pub const WHEEL_LEFT: u8 = 32;
pub const WHEEL_RIGHT: u8 = 64;

const KEY_SHIFT: u32 = 0xffe1;
const KEY_CONTROL: u32 = 0xffe3;
const KEY_ALT: u32 = 0xffe9;
/// The Command key of a Mac keyboard arrives as Super.
const KEY_META: u32 = 0xffeb;
const KEY_RETURN: u32 = 0xff0d;
const KEY_TAB: u32 = 0xff09;

/// The press of a key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Press {
    Press,
    Down,
    Up,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointerAction {
    Move,
    Down,
    Up,
    Click,
    DoubleClick,
    Scroll,
}

/// A checked `input_pointer`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pointer {
    pub action: PointerAction,
    pub x: u32,
    pub y: u32,
    pub button: u8,
    pub dx: i64,
    pub dy: i64,
    pub modifiers: Vec<u32>,
}

/// A checked `input_key`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Key {
    pub keysym: u32,
    pub press: Press,
    pub modifiers: Vec<u32>,
}

fn coord(p: &Map<String, Value>, key: &str) -> PResult<u32> {
    p.get(key)
        .and_then(as_int)
        .filter(|&n| (0..=i64::from(u32::MAX)).contains(&n))
        .map(|n| n as u32)
        .ok_or_else(|| ProtoError::bad_params(format!("{key} must be a whole number of 0 or more")))
}

/// `modifiers`: a list of `Control`, `Shift`, `Alt`, `Meta`, without repeats.
fn modifiers(p: &Map<String, Value>) -> PResult<Vec<u32>> {
    let Some(v) = p.get("modifiers") else {
        return Ok(vec![]);
    };
    let bad = || {
        ProtoError::bad_params(
            "modifiers must be a list of Control, Shift, Alt and Meta, each once",
        )
    };
    let list = v.as_array().ok_or_else(bad)?;
    let mut out = Vec::new();
    for m in list {
        let sym = match m.as_str() {
            Some("Control") => KEY_CONTROL,
            Some("Shift") => KEY_SHIFT,
            Some("Alt") => KEY_ALT,
            Some("Meta") => KEY_META,
            _ => return Err(bad()),
        };
        if out.contains(&sym) {
            return Err(bad());
        }
        out.push(sym);
    }
    Ok(out)
}

pub fn parse_pointer(p: &Map<String, Value>) -> PResult<Pointer> {
    let action = match p.get("action").and_then(Value::as_str) {
        Some("move") => PointerAction::Move,
        Some("down") => PointerAction::Down,
        Some("up") => PointerAction::Up,
        Some("click") => PointerAction::Click,
        Some("double_click") => PointerAction::DoubleClick,
        Some("scroll") => PointerAction::Scroll,
        _ => {
            return Err(ProtoError::bad_params(
                "action must be move, down, up, click, double_click or scroll",
            ))
        }
    };
    let (x, y) = (coord(p, "x")?, coord(p, "y")?);
    let button = match p.get("button") {
        None => BUTTON_LEFT,
        Some(b) => match b.as_str() {
            Some("left") => BUTTON_LEFT,
            Some("right") => BUTTON_RIGHT,
            Some("middle") => BUTTON_MIDDLE,
            _ => {
                return Err(ProtoError::bad_params(
                    "button must be left, right or middle",
                ))
            }
        },
    };
    let notches = |key: &str| -> PResult<i64> {
        match p.get(key) {
            None => Ok(0),
            Some(v) => as_int(v).filter(|n| n.abs() <= 1000).ok_or_else(|| {
                ProtoError::bad_params(format!("{key} must be a whole number of wheel notches"))
            }),
        }
    };
    Ok(Pointer {
        action,
        x,
        y,
        button,
        dx: notches("dx")?,
        dy: notches("dy")?,
        modifiers: modifiers(p)?,
    })
}

pub fn parse_press(p: &Map<String, Value>) -> PResult<Press> {
    match p.get("action") {
        None => Ok(Press::Press),
        Some(v) => match v.as_str() {
            Some("press") => Ok(Press::Press),
            Some("down") => Ok(Press::Down),
            Some("up") => Ok(Press::Up),
            _ => Err(ProtoError::bad_params("action must be press, down or up")),
        },
    }
}

/// The X11 keysym of a Unicode character: Latin-1 as itself, the rest in the Unicode range.
pub fn char_keysym(c: char) -> u32 {
    let cp = c as u32;
    match cp {
        0x20..=0x7e | 0xa0..=0xff => cp,
        0x08 => 0xff08,
        0x09 => KEY_TAB,
        0x0a | 0x0d => KEY_RETURN,
        0x1b => 0xff1b,
        0x7f => 0xffff,
        _ => 0x0100_0000 + cp,
    }
}

/// Whether typing `c` on a US keyboard needs Shift held.
pub fn needs_shift(c: char) -> bool {
    c.is_ascii_uppercase() || "~!@#$%^&*()_+{}|:\"<>?".contains(c)
}

/// The keysym of a W3C `KeyboardEvent.key` name, or of a single character.
pub fn key_keysym(key: &str) -> Option<u32> {
    let mut chars = key.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        return Some(char_keysym(c));
    }
    let named = match key {
        "Enter" => KEY_RETURN,
        "Tab" => KEY_TAB,
        "Backspace" => 0xff08,
        "Escape" => 0xff1b,
        "Delete" => 0xffff,
        "Insert" => 0xff63,
        "Home" => 0xff50,
        "End" => 0xff57,
        "PageUp" => 0xff55,
        "PageDown" => 0xff56,
        "ArrowLeft" => 0xff51,
        "ArrowUp" => 0xff52,
        "ArrowRight" => 0xff53,
        "ArrowDown" => 0xff54,
        "Shift" => KEY_SHIFT,
        "Control" => KEY_CONTROL,
        "Alt" => KEY_ALT,
        "Meta" | "Super" | "OS" => KEY_META,
        "AltGraph" => 0xfe03,
        "CapsLock" => 0xffe5,
        "NumLock" => 0xff7f,
        "ScrollLock" => 0xff14,
        "ContextMenu" => 0xff67,
        "PrintScreen" => 0xff61,
        "Pause" => 0xff13,
        "Clear" => 0xff0b,
        "Help" => 0xff6a,
        "Space" => 0x20,
        _ => {
            let n: u32 = key.strip_prefix('F')?.parse().ok()?;
            if !(1..=24).contains(&n) {
                return None;
            }
            0xffbd + n
        }
    };
    Some(named)
}

pub fn parse_key(p: &Map<String, Value>) -> PResult<Key> {
    let key = p
        .get("key")
        .and_then(Value::as_str)
        .filter(|k| (1..=32).contains(&k.chars().count()))
        .ok_or_else(|| {
            ProtoError::bad_params("key must be a W3C key value of 1 to 32 characters")
        })?;
    let keysym =
        key_keysym(key).ok_or_else(|| ProtoError::bad_params(format!("{key:?} is not a key")))?;
    Ok(Key {
        keysym,
        press: parse_press(p)?,
        modifiers: modifiers(p)?,
    })
}

pub fn parse_text(p: &Map<String, Value>) -> PResult<String> {
    p.get("text")
        .and_then(Value::as_str)
        .filter(|t| (1..=4096).contains(&t.chars().count()))
        .map(String::from)
        .ok_or_else(|| ProtoError::bad_params("text must be 1 to 4096 characters"))
}

pub fn shift_sym() -> u32 {
    KEY_SHIFT
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn obj(v: Value) -> Map<String, Value> {
        v.as_object().unwrap().clone()
    }

    #[test]
    fn keys_map_to_keysyms() {
        assert_eq!(key_keysym("a"), Some(0x61));
        assert_eq!(key_keysym("A"), Some(0x41));
        assert_eq!(key_keysym(" "), Some(0x20));
        assert_eq!(key_keysym("é"), Some(0xe9));
        assert_eq!(key_keysym("世"), Some(0x0100_0000 + 0x4e16));
        assert_eq!(key_keysym("Enter"), Some(0xff0d));
        assert_eq!(key_keysym("ArrowUp"), Some(0xff52));
        assert_eq!(key_keysym("F1"), Some(0xffbe));
        assert_eq!(key_keysym("F12"), Some(0xffc9));
        assert_eq!(key_keysym("Meta"), Some(0xffeb));
        for bad in ["NoSuchKey", "F0", "F25", "Fx", "enter"] {
            assert_eq!(key_keysym(bad), None, "{bad}");
        }
        assert!(needs_shift('A') && needs_shift('!') && !needs_shift('a') && !needs_shift('1'));
        assert_eq!(char_keysym('\n'), 0xff0d);
    }

    #[test]
    fn pointer_params_follow_the_schema() {
        let p = parse_pointer(&obj(
            json!({"action": "scroll", "x": 5, "y": 5, "dy": -3, "modifiers": ["Shift"]}),
        ))
        .unwrap();
        assert_eq!(
            (p.action, p.dy, p.modifiers.clone()),
            (PointerAction::Scroll, -3, vec![KEY_SHIFT])
        );
        assert_eq!(
            parse_pointer(&obj(
                json!({"action": "click", "x": 1, "y": 2, "button": "right"})
            ))
            .unwrap()
            .button,
            BUTTON_RIGHT
        );
        for bad in [
            json!({"action": "tap", "x": 1, "y": 2}),
            json!({"action": "click", "x": -1, "y": 2}),
            json!({"action": "click", "x": 1.5, "y": 2}),
            json!({"action": "click", "x": 1}),
            json!({"action": "click", "x": 1, "y": 2, "button": "back"}),
            json!({"action": "click", "x": 1, "y": 2, "modifiers": ["Shift", "Shift"]}),
            json!({"action": "click", "x": 1, "y": 2, "modifiers": ["Hyper"]}),
            json!({"action": "scroll", "x": 1, "y": 2, "dy": 1.5}),
        ] {
            assert_eq!(
                parse_pointer(&obj(bad.clone())).unwrap_err().code,
                "bad_params",
                "{bad}"
            );
        }
    }

    #[test]
    fn key_and_text_params() {
        let k = parse_key(&obj(
            json!({"key": "a", "action": "down", "modifiers": ["Meta"]}),
        ))
        .unwrap();
        assert_eq!(
            (k.keysym, k.press, k.modifiers),
            (0x61, Press::Down, vec![KEY_META])
        );
        assert_eq!(
            parse_key(&obj(json!({"key": "Enter"}))).unwrap().press,
            Press::Press
        );
        for bad in [
            json!({"key": "NoSuchKey"}),
            json!({"key": ""}),
            json!({"key": 5}),
            json!({}),
            json!({"key": "a", "action": "tap"}),
        ] {
            assert_eq!(
                parse_key(&obj(bad.clone())).unwrap_err().code,
                "bad_params",
                "{bad}"
            );
        }
        assert_eq!(
            parse_text(&obj(json!({"text": "Grüße, 世界"}))).unwrap(),
            "Grüße, 世界"
        );
        for bad in [
            json!({"text": ""}),
            json!({"text": "x".repeat(4097)}),
            json!({"text": 3}),
            json!({}),
        ] {
            assert!(parse_text(&obj(bad)).is_err());
        }
        assert!(parse_text(&obj(json!({"text": "x".repeat(4096)}))).is_ok());
    }
}

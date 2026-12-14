//! Keys for the Virtualization framework: X11 keysyms (what `devicelab-emu/1` input is turned into) to the macOS
//! virtual key codes that `vz-helper` hands to the guest's USB keyboard, on a US layout.
//!
//! The guest sees key codes, not characters, so a character with no key on a US keyboard (an accent, a symbol outside
//! ASCII) has no key: [`for_keysym`] says `None`. Typed text sends such a character as a [`CHARS_ONLY`] stroke, which
//! the helper posts as characters (best effort); a single key press with no key is refused.

/// The key code that means "no key, only these characters" in a helper `keys` stroke.
pub const CHARS_ONLY: u16 = 0xFFFF;

/// What to press for one key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stroke {
    /// The macOS virtual key code (`kVK_ANSI_A` is 0).
    pub keycode: u16,
    /// Whether Shift must be held with it.
    pub shift: bool,
    /// The character it produces, for the helper's event (empty for a key with no character).
    pub chars: String,
}

pub const KEY_SHIFT: u16 = 56;
pub const KEY_CONTROL: u16 = 59;
pub const KEY_OPTION: u16 = 58;
pub const KEY_COMMAND: u16 = 55;

/// The key code of a modifier keysym (Shift, Control, Alt as Option, Meta/Super as Command).
pub fn modifier_keycode(sym: u32) -> Option<u16> {
    Some(match sym {
        0xffe1 | 0xffe2 => KEY_SHIFT,
        0xffe3 | 0xffe4 => KEY_CONTROL,
        0xffe9 | 0xffea => KEY_OPTION,
        0xffeb | 0xffec => KEY_COMMAND,
        _ => return None,
    })
}

/// The key code of an unshifted printable US-layout character.
fn base_key(c: char) -> Option<u16> {
    Some(match c {
        'a' => 0,
        's' => 1,
        'd' => 2,
        'f' => 3,
        'h' => 4,
        'g' => 5,
        'z' => 6,
        'x' => 7,
        'c' => 8,
        'v' => 9,
        'b' => 11,
        'q' => 12,
        'w' => 13,
        'e' => 14,
        'r' => 15,
        'y' => 16,
        't' => 17,
        '1' => 18,
        '2' => 19,
        '3' => 20,
        '4' => 21,
        '6' => 22,
        '5' => 23,
        '=' => 24,
        '9' => 25,
        '7' => 26,
        '-' => 27,
        '8' => 28,
        '0' => 29,
        ']' => 30,
        'o' => 31,
        'u' => 32,
        '[' => 33,
        'i' => 34,
        'p' => 35,
        'l' => 37,
        'j' => 38,
        '\'' => 39,
        'k' => 40,
        ';' => 41,
        '\\' => 42,
        ',' => 43,
        '/' => 44,
        'n' => 45,
        'm' => 46,
        '.' => 47,
        ' ' => 49,
        '`' => 50,
        _ => return None,
    })
}

/// The unshifted character on the same key as the shifted `c`.
fn unshifted(c: char) -> Option<char> {
    Some(match c {
        '!' => '1',
        '@' => '2',
        '#' => '3',
        '$' => '4',
        '%' => '5',
        '^' => '6',
        '&' => '7',
        '*' => '8',
        '(' => '9',
        ')' => '0',
        '_' => '-',
        '+' => '=',
        '{' => '[',
        '}' => ']',
        '|' => '\\',
        ':' => ';',
        '"' => '\'',
        '<' => ',',
        '>' => '.',
        '?' => '/',
        '~' => '`',
        c if c.is_ascii_uppercase() => c.to_ascii_lowercase(),
        _ => return None,
    })
}

/// The stroke that types `c` on a US keyboard.
pub fn for_char(c: char) -> Option<Stroke> {
    let mut chars = String::new();
    chars.push(c);
    match c {
        '\n' | '\r' => {
            return Some(Stroke {
                keycode: 36,
                shift: false,
                chars: "\r".into(),
            })
        }
        '\t' => {
            return Some(Stroke {
                keycode: 48,
                shift: false,
                chars,
            })
        }
        _ => {}
    }
    if let Some(keycode) = base_key(c) {
        return Some(Stroke {
            keycode,
            shift: false,
            chars,
        });
    }
    let base = unshifted(c)?;
    Some(Stroke {
        keycode: base_key(base)?,
        shift: true,
        chars,
    })
}

/// The stroke for an X11 keysym: a printable Latin-1 character as itself, or one of the named keys.
pub fn for_keysym(sym: u32) -> Option<Stroke> {
    let named = |keycode: u16| {
        Some(Stroke {
            keycode,
            shift: false,
            chars: String::new(),
        })
    };
    match sym {
        0x20..=0x7e => for_char(char::from_u32(sym)?),
        0xff0d | 0xff8d => for_char('\n'),
        0xff09 => for_char('\t'),
        0xff08 => named(51),
        0xff1b => named(53),
        0xffff => named(117),
        0xff63 => named(114),
        0xff50 => named(115),
        0xff57 => named(119),
        0xff55 => named(116),
        0xff56 => named(121),
        0xff51 => named(123),
        0xff52 => named(126),
        0xff53 => named(124),
        0xff54 => named(125),
        0xffe5 => named(57),
        0xffbe..=0xffc9 => {
            named([122, 120, 99, 118, 96, 97, 98, 100, 101, 109, 103, 111][(sym - 0xffbe) as usize])
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letters_digits_and_shifted_symbols() {
        assert_eq!(for_char('a').unwrap().keycode, 0);
        assert_eq!(
            for_char('A').unwrap(),
            Stroke {
                keycode: 0,
                shift: true,
                chars: "A".into()
            }
        );
        assert_eq!(for_char('1').unwrap().keycode, 18);
        let bang = for_char('!').unwrap();
        assert_eq!((bang.keycode, bang.shift), (18, true));
        assert_eq!(for_char('\n').unwrap().keycode, 36);
        assert_eq!(for_char(' ').unwrap().keycode, 49);
        assert!(for_char('é').is_none() && for_char('世').is_none());
    }

    #[test]
    fn every_printable_ascii_character_has_a_stroke() {
        for c in (0x20u8..0x7f).map(char::from) {
            assert!(for_char(c).is_some(), "{c:?}");
        }
    }

    #[test]
    fn named_keys_and_modifiers() {
        assert_eq!(for_keysym(0xff0d).unwrap().keycode, 36);
        assert_eq!(for_keysym(0xff52).unwrap().keycode, 126);
        assert_eq!(for_keysym(0xffbe).unwrap().keycode, 122); // F1
        assert_eq!(for_keysym(0xffc9).unwrap().keycode, 111); // F12
        assert_eq!(for_keysym(0x61).unwrap().keycode, 0);
        assert_eq!(for_keysym(0x0100_4e16), None);
        assert_eq!(modifier_keycode(0xffeb), Some(KEY_COMMAND));
        assert_eq!(modifier_keycode(0xffe9), Some(KEY_OPTION));
        assert_eq!(modifier_keycode(0x61), None);
    }
}

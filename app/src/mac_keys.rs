//! macOS virtual key codes for the keys a remote control sends (see
//! `remote_macos`). The letters and digits are the ANSI layout's, which
//! is what a shortcut names: Control+C is the C key, wherever that key
//! sits.

#![cfg_attr(not(target_os = "macos"), allow(dead_code))]

use swarm_core::remote::keys;

/// The virtual key code for `key`, if it has one. A character that types
/// goes as text instead (see `Injector::text`).
pub fn keycode(key: char) -> Option<u16> {
    if let Some(n) = fkey(key) {
        return Some(n);
    }
    Some(match key {
        keys::RETURN => 0x24,
        keys::TAB => 0x30,
        keys::SPACE => 0x31,
        keys::BACKSPACE => 0x33,
        keys::ESCAPE => 0x35,
        keys::META => 0x37,
        keys::META_R => 0x36,
        keys::SHIFT => 0x38,
        keys::SHIFT_R => 0x3C,
        keys::ALT | keys::ALT_GR => 0x3A,
        keys::CONTROL => 0x3B,
        keys::CONTROL_R => 0x3E,
        keys::CAPS_LOCK => 0x39,
        keys::DELETE => 0x75,
        keys::LEFT => 0x7B,
        keys::RIGHT => 0x7C,
        keys::DOWN => 0x7D,
        keys::UP => 0x7E,
        keys::HOME => 0x73,
        keys::END => 0x77,
        keys::PAGE_UP => 0x74,
        keys::PAGE_DOWN => 0x79,
        'a' => 0x00,
        'b' => 0x0B,
        'c' => 0x08,
        'd' => 0x02,
        'e' => 0x0E,
        'f' => 0x03,
        'g' => 0x05,
        'h' => 0x04,
        'i' => 0x22,
        'j' => 0x26,
        'k' => 0x28,
        'l' => 0x25,
        'm' => 0x2E,
        'n' => 0x2D,
        'o' => 0x1F,
        'p' => 0x23,
        'q' => 0x0C,
        'r' => 0x0F,
        's' => 0x01,
        't' => 0x11,
        'u' => 0x20,
        'v' => 0x09,
        'w' => 0x0D,
        'x' => 0x07,
        'y' => 0x10,
        'z' => 0x06,
        '0' => 0x1D,
        '1' => 0x12,
        '2' => 0x13,
        '3' => 0x14,
        '4' => 0x15,
        '5' => 0x17,
        '6' => 0x16,
        '7' => 0x1A,
        '8' => 0x1C,
        '9' => 0x19,
        other => return if other.is_ascii_uppercase() { keycode(other.to_ascii_lowercase()) } else { None },
    })
}

/// F1 is `keys::F1`; the codes are not in order.
fn fkey(key: char) -> Option<u16> {
    let n = (key as u32).checked_sub(keys::F1 as u32)?;
    if n > 11 {
        return None;
    }
    const F: [u16; 12] = [0x7A, 0x78, 0x63, 0x76, 0x60, 0x61, 0x62, 0x64, 0x65, 0x6D, 0x67, 0x6F];
    Some(F[n as usize])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letters_digits_and_arrows_have_the_ansi_codes() {
        assert_eq!(keycode('c'), Some(0x08));
        assert_eq!(keycode('C'), Some(0x08), "a shortcut names the key, not the shifted character");
        assert_eq!(keycode('5'), Some(0x17));
        assert_eq!(keycode(keys::LEFT), Some(0x7B));
        assert_eq!(keycode(keys::F1), Some(0x7A));
        assert_eq!(keycode(keys::RETURN), Some(0x24));
        assert_eq!(keycode('£'), None);
    }
}

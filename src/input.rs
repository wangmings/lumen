//! Translate winit key events into the byte sequences a VT understands.

use winit::event::KeyEvent;
use winit::keyboard::ModifiersState;
use winit::keyboard::{Key, NamedKey};

pub fn encode(event: &KeyEvent, mods: ModifiersState, app_cursor: bool) -> Option<Vec<u8>> {
    // Command chords are handled by the app; never leak them into the shell.
    if mods.super_key() {
        return None;
    }

    let mods_ctrl = mods.control_key();
    let mods_alt = mods.alt_key();
    let mods_shift = mods.shift_key();

    let mut out: Vec<u8> = Vec::with_capacity(8);

    match &event.logical_key {
        Key::Named(named) => {
            let seq: &[u8] = match named {
                NamedKey::Enter => b"\r",
                NamedKey::Backspace => b"\x7f",
                NamedKey::Tab if mods_shift => b"\x1b[Z",
                NamedKey::Tab => b"\t",
                NamedKey::Escape => b"\x1b",
                NamedKey::Space => b" ",
                NamedKey::ArrowUp => {
                    if app_cursor {
                        b"\x1bOA"
                    } else {
                        b"\x1b[A"
                    }
                }
                NamedKey::ArrowDown => {
                    if app_cursor {
                        b"\x1bOB"
                    } else {
                        b"\x1b[B"
                    }
                }
                NamedKey::ArrowRight => {
                    if app_cursor {
                        b"\x1bOC"
                    } else {
                        b"\x1b[C"
                    }
                }
                NamedKey::ArrowLeft => {
                    if app_cursor {
                        b"\x1bOD"
                    } else {
                        b"\x1b[D"
                    }
                }
                NamedKey::Home => {
                    if app_cursor {
                        b"\x1bOH"
                    } else {
                        b"\x1b[H"
                    }
                }
                NamedKey::End => {
                    if app_cursor {
                        b"\x1bOF"
                    } else {
                        b"\x1b[F"
                    }
                }
                NamedKey::PageUp => b"\x1b[5~",
                NamedKey::PageDown => b"\x1b[6~",
                NamedKey::Insert => b"\x1b[2~",
                NamedKey::Delete => b"\x1b[3~",
                NamedKey::F1 => b"\x1bOP",
                NamedKey::F2 => b"\x1bOQ",
                NamedKey::F3 => b"\x1bOR",
                NamedKey::F4 => b"\x1bOS",
                NamedKey::F5 => b"\x1b[15~",
                NamedKey::F6 => b"\x1b[17~",
                NamedKey::F7 => b"\x1b[18~",
                NamedKey::F8 => b"\x1b[19~",
                NamedKey::F9 => b"\x1b[20~",
                NamedKey::F10 => b"\x1b[21~",
                NamedKey::F11 => b"\x1b[23~",
                NamedKey::F12 => b"\x1b[24~",
                _ => return None,
            };
            if mods_alt && seq.len() == 1 {
                out.push(0x1b);
            }
            out.extend_from_slice(seq);
            Some(out)
        }
        Key::Character(text) => {
            if mods_ctrl {
                // Ctrl+<letter> → C0 control code.
                let lower = text.to_lowercase();
                if lower.len() == 1 {
                    let b = lower.as_bytes()[0];
                    if b.is_ascii_alphabetic() {
                        if mods_alt {
                            out.push(0x1b);
                        }
                        out.push(b & 0x1f);
                        return Some(out);
                    }
                    match b {
                        b'[' => out.push(0x1b),
                        b'\\' => out.push(0x1c),
                        b']' => out.push(0x1d),
                        b'^' => out.push(0x1e),
                        b'_' => out.push(0x1f),
                        b'@' => out.push(0x00),
                        _ => return None,
                    }
                    return Some(out);
                }
                return None;
            }
            if let Some(ch) = text.chars().next() {
                if ch.is_control() {
                    return None;
                }
                if mods_alt {
                    out.push(0x1b);
                }
                let mut buf = [0u8; 4];
                out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                return Some(out);
            }
            None
        }
        _ => None,
    }
}

pub fn paste_payload(text: &str, bracketed: bool) -> Vec<u8> {
    if bracketed {
        let mut v = Vec::with_capacity(text.len() + 12);
        v.extend_from_slice(b"\x1b[200~");
        v.extend_from_slice(text.as_bytes());
        v.extend_from_slice(b"\x1b[201~");
        v
    } else {
        text.replace('\n', "\r").into_bytes()
    }
}

//! Background mode for pixel commands: planned events to window messages
//! posted to the bound target's own windows. Pure, so it is tested on any OS.
//!
//! Posting messages leaves the user's pointer and keyboard alone and reaches
//! only the target, like `pid-events` on macOS. It cannot hold a modifier for
//! another app (the target reads Ctrl, Alt and Shift from the real keyboard
//! state), so key combos with modifiers are refused here and need drive mode.

use freefall_client_core::lines::Button;
use freefall_client_core::plan::PlannedEvent;

use crate::keys::{self, Vk};

pub const WM_KEYDOWN: u32 = 0x0100;
pub const WM_KEYUP: u32 = 0x0101;
pub const WM_CHAR: u32 = 0x0102;
pub const WM_MOUSEMOVE: u32 = 0x0200;
pub const WM_LBUTTONDOWN: u32 = 0x0201;
pub const WM_LBUTTONUP: u32 = 0x0202;
pub const WM_LBUTTONDBLCLK: u32 = 0x0203;
pub const WM_RBUTTONDOWN: u32 = 0x0204;
pub const WM_RBUTTONUP: u32 = 0x0205;
pub const WM_RBUTTONDBLCLK: u32 = 0x0206;
pub const WM_MBUTTONDOWN: u32 = 0x0207;
pub const WM_MBUTTONUP: u32 = 0x0208;
pub const WM_MBUTTONDBLCLK: u32 = 0x0209;
pub const WM_MOUSEWHEEL: u32 = 0x020A;
pub const WM_MOUSEHWHEEL: u32 = 0x020E;
pub const MK_LBUTTON: usize = 0x0001;
pub const MK_RBUTTON: usize = 0x0002;
pub const MK_MBUTTON: usize = 0x0010;

/// Virtual keys the target would read from the real keyboard state.
const MODIFIERS: [u16; 11] = [0x10, 0x11, 0x12, 0x5B, 0x5C, 0xA0, 0xA1, 0xA2, 0xA3, 0xA4, 0xA5];

#[derive(Debug, Clone, PartialEq)]
pub enum WinMsg {
    /// Mouse message to the window under `(x, y)` (global pixels); lParam is
    /// that point in the window's client coordinates.
    Mouse { msg: u32, keys: usize, x: f64, y: f64 },
    /// Wheel message to the window under `(x, y)`; lParam is the screen point.
    Wheel { msg: u32, delta: i16, keys: usize, x: f64, y: f64 },
    /// Key message to the target's focused window.
    Key { msg: u32, vk: u16, extended: bool },
    /// One UTF-16 unit to the target's focused window.
    Char { unit: u16 },
    Sleep { ms: u64 },
}

/// lParam of WM_KEYDOWN / WM_KEYUP: repeat 1, scan code, extended bit, and
/// for key up the previous-state and transition bits.
pub fn key_lparam(scan: u32, extended: bool, up: bool) -> isize {
    let mut l: u32 = 1 | ((scan & 0xFF) << 16);
    if extended {
        l |= 1 << 24;
    }
    if up {
        l |= (1 << 30) | (1 << 31);
    }
    l as i32 as isize
}

/// MAKELPARAM for signed 16-bit coordinates.
pub fn point_lparam(x: i32, y: i32) -> isize {
    (((y as u16 as u32) << 16) | (x as u16 as u32)) as i32 as isize
}

fn button_msgs(b: Button) -> (u32, u32, u32, usize) {
    match b {
        Button::Left => (WM_LBUTTONDOWN, WM_LBUTTONUP, WM_LBUTTONDBLCLK, MK_LBUTTON),
        Button::Right => (WM_RBUTTONDOWN, WM_RBUTTONUP, WM_RBUTTONDBLCLK, MK_RBUTTON),
        Button::Middle => (WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MBUTTONDBLCLK, MK_MBUTTON),
    }
}

/// Planned events to window messages. The pointer position is tracked from
/// the events (the user's real pointer is never read or moved). A second
/// press of the same button at the same point becomes a double-click message,
/// as Windows itself would send.
pub fn messages(events: &[PlannedEvent]) -> Result<Vec<WinMsg>, String> {
    let mut out = Vec::new();
    let mut at: Option<(f64, f64)> = None;
    let mut held: usize = 0;
    let mut last_up: Option<(Button, (f64, f64))> = None;
    let point = |at: Option<(f64, f64)>| at.ok_or("bad_command: pointer event before any position".to_string());
    for e in events {
        match e {
            PlannedEvent::MouseMove { x, y } => {
                if at != Some((*x, *y)) {
                    last_up = None;
                }
                at = Some((*x, *y));
                out.push(WinMsg::Mouse { msg: WM_MOUSEMOVE, keys: held, x: *x, y: *y });
            }
            PlannedEvent::MouseDown { button } => {
                let (x, y) = point(at)?;
                let (down, _, dbl, mk) = button_msgs(*button);
                held |= mk;
                let msg = if last_up.is_some_and(|(b, p)| b == *button && p == (x, y)) { dbl } else { down };
                last_up = None;
                out.push(WinMsg::Mouse { msg, keys: held, x, y });
            }
            PlannedEvent::MouseUp { button } => {
                let (x, y) = point(at)?;
                let (_, up, _, mk) = button_msgs(*button);
                held &= !mk;
                last_up = Some((*button, (x, y)));
                out.push(WinMsg::Mouse { msg: up, keys: held, x, y });
            }
            PlannedEvent::Scroll { dx, dy } => {
                let (x, y) = point(at)?;
                for (msg, lines) in [(WM_MOUSEWHEEL, *dy), (WM_MOUSEHWHEEL, -*dx)] {
                    if lines == 0 {
                        continue;
                    }
                    let delta = lines
                        .checked_mul(keys::WHEEL_DELTA)
                        .filter(|d| (-32768..=32767).contains(d))
                        .ok_or("scroll distance exceeds the Windows wheel range")?;
                    out.push(WinMsg::Wheel { msg, delta: delta as i16, keys: held, x, y });
                }
            }
            PlannedEvent::KeyDown { key } | PlannedEvent::KeyUp { key } => {
                let up = matches!(e, PlannedEvent::KeyUp { .. });
                match keys::virtual_key(key)? {
                    Vk::Code(vk) if MODIFIERS.contains(&vk) => {
                        return Err(format!(
                            "bad_command: background mode cannot hold {key} for another app on Windows; use the element, or drive mode"
                        ));
                    }
                    Vk::Code(vk) => out.push(WinMsg::Key {
                        msg: if up { WM_KEYUP } else { WM_KEYDOWN },
                        vk,
                        extended: keys::is_extended(key),
                    }),
                    // Punctuation: the character itself, independent of the layout.
                    Vk::NeedsLayout(c) if !up => {
                        let mut buf = [0u16; 2];
                        out.extend(c.encode_utf16(&mut buf).iter().map(|u| WinMsg::Char { unit: *u }));
                    }
                    Vk::NeedsLayout(_) => {}
                }
            }
            PlannedEvent::Unicode { text } => out.extend(keys::utf16_units(text).into_iter().map(|unit| WinMsg::Char { unit })),
            PlannedEvent::Sleep { ms } => out.push(WinMsg::Sleep { ms: *ms }),
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use PlannedEvent::*;

    #[test]
    fn a_click_and_a_double_click() {
        let m = messages(&[
            MouseMove { x: 10.0, y: 20.0 },
            MouseDown { button: Button::Left },
            MouseUp { button: Button::Left },
            MouseDown { button: Button::Left },
            MouseUp { button: Button::Left },
        ])
        .unwrap();
        let msgs: Vec<u32> = m.iter().map(|w| match w { WinMsg::Mouse { msg, .. } => *msg, _ => 0 }).collect();
        assert_eq!(msgs, [WM_MOUSEMOVE, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_LBUTTONDBLCLK, WM_LBUTTONUP]);
        assert_eq!(m[1], WinMsg::Mouse { msg: WM_LBUTTONDOWN, keys: MK_LBUTTON, x: 10.0, y: 20.0 });
        assert_eq!(m[2], WinMsg::Mouse { msg: WM_LBUTTONUP, keys: 0, x: 10.0, y: 20.0 });
    }

    #[test]
    fn drags_hold_the_button_and_scrolls_map_to_wheel_deltas() {
        let m = messages(&[
            MouseMove { x: 1.0, y: 1.0 },
            MouseDown { button: Button::Left },
            MouseMove { x: 50.0, y: 1.0 },
            MouseUp { button: Button::Left },
            Scroll { dx: 1, dy: -2 },
        ])
        .unwrap();
        assert_eq!(m[2], WinMsg::Mouse { msg: WM_MOUSEMOVE, keys: MK_LBUTTON, x: 50.0, y: 1.0 });
        assert_eq!(m[4], WinMsg::Wheel { msg: WM_MOUSEWHEEL, delta: -240, keys: 0, x: 50.0, y: 1.0 });
        assert_eq!(m[5], WinMsg::Wheel { msg: WM_MOUSEHWHEEL, delta: -120, keys: 0, x: 50.0, y: 1.0 });
        assert!(messages(&[MouseMove { x: 0.0, y: 0.0 }, Scroll { dx: 0, dy: 300 }]).is_err());
        assert!(messages(&[MouseDown { button: Button::Left }]).is_err(), "no position yet");
    }

    #[test]
    fn keys_text_and_refused_modifiers() {
        let m = messages(&[KeyDown { key: "return".into() }, KeyUp { key: "return".into() }, Unicode { text: "hé".into() }]).unwrap();
        assert_eq!(m, vec![
            WinMsg::Key { msg: WM_KEYDOWN, vk: 0x0D, extended: false },
            WinMsg::Key { msg: WM_KEYUP, vk: 0x0D, extended: false },
            WinMsg::Char { unit: 'h' as u16 },
            WinMsg::Char { unit: 0xE9 },
        ]);
        assert_eq!(messages(&[KeyDown { key: ";".into() }, KeyUp { key: ";".into() }]).unwrap(), vec![WinMsg::Char { unit: ';' as u16 }]);
        assert!(messages(&[KeyDown { key: "ctrl".into() }]).is_err());
        assert!(messages(&[KeyDown { key: "cmd".into() }]).is_err());
    }

    #[test]
    fn lparams() {
        assert_eq!(point_lparam(10, 20), (20 << 16) | 10);
        assert_eq!(point_lparam(-1, 0), 0xFFFF);
        assert_eq!(key_lparam(0x1C, false, false), 0x001C_0001);
        assert_eq!(key_lparam(0x4B, true, true) as u32, 0xC14B_0001);
    }
}

//! Input. Background mode: window messages posted to the bound target's own
//! windows (the user's pointer and keyboard are untouched). Drive mode:
//! SendInput, tagged so the hooks can tell it from the user's input, and
//! refused while the user holds a modifier.

use std::time::Duration;

use windows::Win32::Foundation::{HWND, LPARAM, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyboardLayout, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBD_EVENT_FLAGS, KEYBDINPUT,
    MAPVK_VK_TO_VSC, MOUSE_EVENT_FLAGS, MOUSEINPUT, MapVirtualKeyW, SendInput, VIRTUAL_KEY, VkKeyScanExW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CWP_SKIPDISABLED, CWP_SKIPINVISIBLE, CWP_SKIPTRANSPARENT, ChildWindowFromPointEx, GUITHREADINFO, GetForegroundWindow,
    GetGUIThreadInfo, GetSystemMetrics, GetWindowThreadProcessId, PostMessageW, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN,
    SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
};

use freefall_client_core::backend::Input;
use freefall_client_core::plan::PlannedEvent;
use freefall_client_core::privacy::TargetBinding;
use freefall_client_core::protocol::Mode;
use freefall_client_core::safety::EVENT_TAG;

use super::proc::{self, TopWindow};
use crate::keys::{self, Record};
use crate::messages::{self, WinMsg};

pub struct WinInput;

fn contains(w: &TopWindow, x: f64, y: f64) -> bool {
    x >= w.frame[0] && y >= w.frame[1] && x < w.frame[0] + w.frame[2] && y < w.frame[1] + w.frame[3]
}

/// The deepest child window of the target under a global point, and the
/// point in its client coordinates. The target's own topmost window at that
/// point is used even when another app's window covers it.
fn window_at(target: TargetBinding, x: f64, y: f64) -> Result<(HWND, POINT), String> {
    let top = proc::top_windows()
        .into_iter()
        .find(|w| w.on_screen && w.pid == target.pid && contains(w, x, y))
        .ok_or("bad_command: no window of the target app at that point")?;
    let screen = POINT { x: x.floor() as i32, y: y.floor() as i32 };
    let mut hwnd = top.hwnd;
    unsafe {
        loop {
            let mut client = screen;
            let _ = ScreenToClient(hwnd, &mut client);
            let child = ChildWindowFromPointEx(hwnd, client, CWP_SKIPINVISIBLE | CWP_SKIPDISABLED | CWP_SKIPTRANSPARENT);
            if child.is_invalid() || child == hwnd {
                break;
            }
            hwnd = child;
        }
        let mut client = screen;
        let _ = ScreenToClient(hwnd, &mut client);
        if proc::window_pid(hwnd) != Some(target.pid) {
            return Err("bad_command: the window at that point is not the target's".into());
        }
        Ok((hwnd, client))
    }
}

/// The target's focused window (keyboard messages go there), else its
/// topmost window.
fn focus_window(target: TargetBinding) -> Result<HWND, String> {
    let top = proc::top_windows()
        .into_iter()
        .find(|w| w.on_screen && w.pid == target.pid)
        .ok_or("no_target_app")?;
    let mut info = GUITHREADINFO { cbSize: std::mem::size_of::<GUITHREADINFO>() as u32, ..Default::default() };
    let hwnd = unsafe {
        if GetGUIThreadInfo(top.thread, &mut info).is_ok() && !info.hwndFocus.is_invalid() { info.hwndFocus } else { top.hwnd }
    };
    if proc::window_pid(hwnd) != Some(target.pid) {
        return Err("no_target_app".into());
    }
    Ok(hwnd)
}

fn post(hwnd: HWND, msg: u32, w: usize, l: isize) -> Result<(), String> {
    unsafe { PostMessageW(Some(hwnd), msg, WPARAM(w), LPARAM(l)).map_err(|e| format!("PostMessage: {e}")) }
}

fn post_background(events: &[PlannedEvent], target: TargetBinding) -> Result<(), String> {
    if proc::start_time(target.pid) != Some(target.start_time) {
        return Err("no_target_app".into());
    }
    for m in messages::messages(events)? {
        match m {
            WinMsg::Mouse { msg, keys, x, y } => {
                let (hwnd, p) = window_at(target, x, y)?;
                post(hwnd, msg, keys, messages::point_lparam(p.x, p.y))?;
            }
            WinMsg::Wheel { msg, delta, keys, x, y } => {
                let (hwnd, _) = window_at(target, x, y)?;
                let w = ((delta as u16 as usize) << 16) | (keys & 0xFFFF);
                post(hwnd, msg, w, messages::point_lparam(x.floor() as i32, y.floor() as i32))?;
            }
            WinMsg::Key { msg, vk, extended } => {
                let scan = unsafe { MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC) };
                let up = msg == messages::WM_KEYUP;
                post(focus_window(target)?, msg, vk as usize, messages::key_lparam(scan, extended, up))?;
            }
            WinMsg::Char { unit } => post(focus_window(target)?, messages::WM_CHAR, unit as usize, 1)?,
            WinMsg::Sleep { ms } => std::thread::sleep(Duration::from_millis(ms)),
        }
        // Give the target's message loop a moment, as real input would.
        std::thread::sleep(Duration::from_millis(2));
    }
    Ok(())
}

fn virtual_screen() -> keys::VirtualScreen {
    unsafe {
        [
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        ]
    }
}

/// Punctuation in the foreground window's keyboard layout. None when the
/// layout has no plain key for it (it would need Shift, AltGr, ...).
fn layout_key(c: char) -> Option<u16> {
    let mut buf = [0u16; 2];
    let units = c.encode_utf16(&mut buf);
    if units.len() != 1 {
        return None;
    }
    unsafe {
        let thread = GetWindowThreadProcessId(GetForegroundWindow(), None);
        let r = VkKeyScanExW(units[0], GetKeyboardLayout(thread));
        let (vk, shift) = ((r as u16) & 0xFF, ((r as u16) >> 8) & 0xFF);
        (r != -1 && shift == 0).then_some(vk)
    }
}

fn user_holds_modifier() -> bool {
    keys::MODIFIER_VKS.iter().any(|vk| unsafe { GetAsyncKeyState(*vk as i32) } as u16 & 0x8000 != 0)
}

fn send(batch: &mut Vec<INPUT>) -> Result<(), String> {
    if batch.is_empty() {
        return Ok(());
    }
    let sent = unsafe { SendInput(batch, std::mem::size_of::<INPUT>() as i32) };
    let n = batch.len();
    batch.clear();
    if sent as usize != n {
        // UIPI: an elevated window refuses input from a normal process.
        return Err("SendInput was blocked (is the target running as administrator?)".into());
    }
    Ok(())
}

fn post_drive(events: &[PlannedEvent]) -> Result<(), String> {
    if user_holds_modifier() {
        return Err("bad_command: you are holding a modifier key; release it and try again".into());
    }
    let records = keys::records_with_layout(events, virtual_screen(), &layout_key)?;
    let tag = EVENT_TAG as usize;
    let mut batch: Vec<INPUT> = Vec::new();
    for r in records {
        match r {
            Record::Mouse { dx, dy, data, flags } => batch.push(INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT { dx, dy, mouseData: data as u32, dwFlags: MOUSE_EVENT_FLAGS(flags), time: 0, dwExtraInfo: tag },
                },
            }),
            Record::Key { vk, scan, flags } => batch.push(INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT { wVk: VIRTUAL_KEY(vk), wScan: scan, dwFlags: KEYBD_EVENT_FLAGS(flags), time: 0, dwExtraInfo: tag },
                },
            }),
            Record::Sleep { ms } => {
                send(&mut batch)?;
                std::thread::sleep(Duration::from_millis(ms));
            }
        }
    }
    send(&mut batch)
}

impl Input for WinInput {
    fn name(&self) -> &'static str {
        "win32"
    }

    fn post(&mut self, events: &[PlannedEvent], mode: Mode, target: Option<TargetBinding>) -> Result<&'static str, String> {
        match (mode, target) {
            (Mode::DryRun, _) => Err("dry-run posts nothing".into()),
            (Mode::Background, Some(t)) => post_background(events, t).map(|_| "window-messages"),
            (Mode::Background, None) => Err("no_target_app".into()),
            (Mode::Drive, _) => post_drive(events).map(|_| "hid-events"),
        }
    }
}

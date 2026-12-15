//! The user's own keyboard and mouse, from low-level hooks on a thread of
//! their own: Esc twice stops everything, and touching the mouse or keyboard
//! pauses the agent. Events the agent posted carry `EVENT_TAG` in
//! dwExtraInfo, so the core ignores them.

use std::sync::Mutex;
use std::sync::mpsc::{Receiver, Sender, channel};

use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GetMessageW, HC_ACTION, KBDLLHOOKSTRUCT, MSG, MSLLHOOKSTRUCT, SetWindowsHookExW, WH_KEYBOARD_LL,
    WH_MOUSE_LL, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEHWHEEL,
    WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SYSKEYDOWN, WM_SYSKEYUP, WM_XBUTTONDOWN, WM_XBUTTONUP,
};

use freefall_client_core::backend::UserMonitor;
use freefall_client_core::safety::{EVENT_TAG, UserEvent, UserEventKind};

const VK_ESCAPE: u32 = 0x1B;

static SINK: Mutex<Option<Sender<UserEvent>>> = Mutex::new(None);

fn emit(kind: UserEventKind, extra: usize, time_ms: u32) {
    let tag = if extra == EVENT_TAG as usize { EVENT_TAG } else { 0 };
    if let Ok(guard) = SINK.lock()
        && let Some(tx) = guard.as_ref()
    {
        let _ = tx.send(UserEvent { kind, tag, t: time_ms as f64 / 1000.0 });
    }
}

unsafe extern "system" fn keyboard(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let k = unsafe { &*(l.0 as *const KBDLLHOOKSTRUCT) };
        let kind = match w.0 as u32 {
            WM_KEYDOWN | WM_SYSKEYDOWN => Some(UserEventKind::KeyDown { escape: k.vkCode == VK_ESCAPE }),
            WM_KEYUP | WM_SYSKEYUP => Some(UserEventKind::KeyUp),
            _ => None,
        };
        if let Some(kind) = kind {
            emit(kind, k.dwExtraInfo, k.time);
        }
    }
    unsafe { CallNextHookEx(None, code, w, l) }
}

unsafe extern "system" fn mouse(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let m = unsafe { &*(l.0 as *const MSLLHOOKSTRUCT) };
        let kind = match w.0 as u32 {
            WM_MOUSEMOVE => Some(UserEventKind::MouseMove),
            WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN => Some(UserEventKind::MouseDown),
            WM_LBUTTONUP | WM_RBUTTONUP | WM_MBUTTONUP | WM_XBUTTONUP => Some(UserEventKind::MouseUp),
            WM_MOUSEWHEEL | WM_MOUSEHWHEEL => Some(UserEventKind::Scroll),
            _ => None,
        };
        if let Some(kind) = kind {
            emit(kind, m.dwExtraInfo, m.time);
        }
    }
    unsafe { CallNextHookEx(None, code, w, l) }
}

pub struct HookMonitor {
    rx: Receiver<UserEvent>,
}

impl HookMonitor {
    /// Install both hooks on a new thread with its own message loop (a
    /// low-level hook runs on the thread that installed it). One per process.
    pub fn start() -> Result<Self, String> {
        let (tx, rx) = channel();
        *SINK.lock().map_err(|_| "hook state poisoned")? = Some(tx);
        let (ready_tx, ready_rx) = channel::<Result<(), String>>();
        std::thread::Builder::new()
            .name("freefall-input-hooks".into())
            .spawn(move || unsafe {
                let module = GetModuleHandleW(None).ok();
                let k = SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard), module.map(Into::into), 0);
                let m = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse), module.map(Into::into), 0);
                if k.is_err() || m.is_err() {
                    let _ = ready_tx.send(Err("could not install the keyboard and mouse hooks".into()));
                    return;
                }
                let _ = ready_tx.send(Ok(()));
                let mut msg = MSG::default();
                while GetMessageW(&mut msg, None, 0, 0).as_bool() {}
            })
            .map_err(|e| e.to_string())?;
        ready_rx.recv().map_err(|_| "hook thread ended".to_string())??;
        Ok(HookMonitor { rx })
    }
}

impl UserMonitor for HookMonitor {
    fn poll(&mut self) -> Vec<UserEvent> {
        self.rx.try_iter().collect()
    }
}

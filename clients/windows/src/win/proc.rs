//! Process identity (pid plus creation time) and the top-level window list.

use windows::Win32::Foundation::{CloseHandle, FILETIME, HWND, LPARAM, RECT};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};
use windows::Win32::System::Threading::{
    GetProcessTimes, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetForegroundWindow, GetWindowRect, GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindowVisible,
};
use windows::core::{BOOL, PWSTR};

use freefall_client_core::privacy::{ProcessProbe, TargetBinding, WindowInfo};

use crate::target::{self, Match};

/// Creation time of a live process as a FILETIME (100 ns since 1601).
/// None when the process is gone or not ours to query.
pub fn start_time(pid: u32) -> Option<u64> {
    if pid == 0 {
        return None;
    }
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let (mut created, mut exited, mut kernel, mut user) =
            (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
        let ok = GetProcessTimes(h, &mut created, &mut exited, &mut kernel, &mut user).is_ok();
        // A process that has exited but whose handle is still open elsewhere
        // has an exit time: it is gone for our purposes.
        let gone = exited.dwHighDateTime != 0 || exited.dwLowDateTime != 0;
        let _ = CloseHandle(h);
        (ok && !gone).then_some(((created.dwHighDateTime as u64) << 32) | created.dwLowDateTime as u64)
    }
}

/// Full path of a process's executable. Local only: never sent anywhere.
pub fn exe_path(pid: u32) -> Option<String> {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len).is_ok();
        let _ = CloseHandle(h);
        ok.then(|| String::from_utf16_lossy(&buf[..len as usize]))
    }
}

pub fn binding(pid: u32) -> Option<TargetBinding> {
    start_time(pid).map(|start_time| TargetBinding { pid, start_time })
}

/// One top-level window, in Z order (topmost first).
#[derive(Debug, Clone)]
pub struct TopWindow {
    pub hwnd: HWND,
    pub pid: u32,
    pub thread: u32,
    /// Visible frame (DWM extended frame bounds), global physical pixels.
    pub frame: [f64; 4],
    /// GetWindowRect: what PrintWindow draws, invisible borders included.
    pub outer: RECT,
    pub on_screen: bool,
}

fn rect_of(r: RECT) -> [f64; 4] {
    [r.left as f64, r.top as f64, (r.right - r.left) as f64, (r.bottom - r.top) as f64]
}

unsafe extern "system" fn collect(hwnd: HWND, lparam: LPARAM) -> BOOL {
    unsafe {
        let out = &mut *(lparam.0 as *mut Vec<HWND>);
        out.push(hwnd);
    }
    BOOL(1)
}

pub fn top_windows() -> Vec<TopWindow> {
    let mut hwnds: Vec<HWND> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(collect), LPARAM(&mut hwnds as *mut Vec<HWND> as isize));
    }
    hwnds
        .into_iter()
        .filter_map(|hwnd| unsafe {
            if !IsWindowVisible(hwnd).as_bool() {
                return None;
            }
            let mut pid = 0u32;
            let thread = GetWindowThreadProcessId(hwnd, Some(&mut pid));
            if pid == 0 {
                return None;
            }
            let mut outer = RECT::default();
            GetWindowRect(hwnd, &mut outer).ok()?;
            let mut frame = RECT::default();
            if DwmGetWindowAttribute(
                hwnd,
                DWMWA_EXTENDED_FRAME_BOUNDS,
                &mut frame as *mut RECT as *mut _,
                std::mem::size_of::<RECT>() as u32,
            )
            .is_err()
            {
                frame = outer;
            }
            let mut cloaked = 0u32;
            let _ = DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, &mut cloaked as *mut u32 as *mut _, 4);
            let frame = rect_of(frame);
            let on_screen = cloaked == 0 && !IsIconic(hwnd).as_bool() && frame[2] > 0.0 && frame[3] > 0.0;
            Some(TopWindow { hwnd, pid, thread, frame, outer, on_screen })
        })
        .collect()
}

pub fn window_title(hwnd: HWND) -> String {
    let mut buf = [0u16; 512];
    let n = unsafe { GetWindowTextW(hwnd, &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

pub fn window_pid(hwnd: HWND) -> Option<u32> {
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    (pid != 0).then_some(pid)
}

pub fn foreground_pid() -> Option<u32> {
    unsafe {
        let hwnd = GetForegroundWindow();
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        (pid != 0).then_some(pid)
    }
}

/// Window list for the core's privacy planner, each with its app instance.
pub fn window_infos(windows: &[TopWindow]) -> Vec<(WindowInfo, usize)> {
    let mut cache: Vec<(u32, Option<u64>)> = Vec::new();
    windows
        .iter()
        .enumerate()
        .filter_map(|(i, w)| {
            let start = match cache.iter().find(|(p, _)| *p == w.pid) {
                Some((_, s)) => *s,
                None => {
                    let s = start_time(w.pid);
                    cache.push((w.pid, s));
                    s
                }
            }?;
            let owner = TargetBinding { pid: w.pid, start_time: start };
            Some((WindowInfo { owner, rect: w.frame, on_screen: w.on_screen }, i))
        })
        .collect()
}

pub struct WinProbe;

impl ProcessProbe for WinProbe {
    fn start_time(&self, pid: u32) -> Option<u64> {
        start_time(pid)
    }

    /// Best match among apps with an on-screen window: an executable-name
    /// match over a title match, the foreground app first, then Z order.
    fn find(&self, name: &str) -> Option<TargetBinding> {
        let fg = foreground_pid();
        let mut best: Option<(Match, bool, u32)> = None;
        for w in top_windows().iter().filter(|w| w.on_screen) {
            let m = target::matches(&exe_path(w.pid).unwrap_or_default(), &window_title(w.hwnd), name);
            if m == Match::No {
                continue;
            }
            let key = (m, Some(w.pid) == fg, w.pid);
            if best.is_none_or(|b| (key.0, key.1) > (b.0, b.1)) {
                best = Some(key);
            }
        }
        best.and_then(|(_, _, pid)| binding(pid))
    }
}

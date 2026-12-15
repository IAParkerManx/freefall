//! The real Windows backends (Windows only).

pub mod ax;
pub mod capture;
pub mod input;
pub mod monitor;
pub mod proc;

use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext};

use freefall_client_core::backend::Backends;

pub fn backends() -> Result<Backends, String> {
    unsafe {
        // Physical pixels everywhere: capture rects, window rects, UIA rects
        // and SendInput then share one coordinate space at any scaling.
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        CoInitializeEx(None, COINIT_MULTITHREADED).ok().map_err(|e| format!("COM: {e}"))?;
    }
    Ok(Backends {
        capture: Box::new(capture::GdiCapture::new()),
        ax: Box::new(ax::UiaBackend::new()?),
        input: Box::new(input::WinInput),
        probe: Box::new(proc::WinProbe),
        monitor: Some(Box::new(monitor::HookMonitor::start()?)),
    })
}

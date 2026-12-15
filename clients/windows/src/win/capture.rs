//! Screen capture with GDI.
//!
//! Full screen: BitBlt of the display's area from the screen DC.
//! Private mode: each of the target's windows is drawn on its own with
//! PrintWindow(PW_RENDERFULLCONTENT), so a window of another app lying on top
//! never reaches the frame; the windows are composited back to front onto
//! black, and everything outside them is masked. Any doubt fails closed.

use std::cell::RefCell;

use windows::Win32::Foundation::{HWND, LPARAM, RECT};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CAPTUREBLT, CreateCompatibleBitmap, CreateCompatibleDC, DIB_RGB_COLORS,
    DeleteDC, DeleteObject, EnumDisplayMonitors, GetDC, GetDIBits, GetMonitorInfoW, HBITMAP, HDC, HMONITOR, MONITORINFO,
    ReleaseDC, SRCCOPY, SelectObject,
};
use windows::Win32::Storage::Xps::{PRINT_WINDOW_FLAGS, PrintWindow};
use windows::core::BOOL;

use freefall_client_core::backend::{Capture, Frame};
use freefall_client_core::privacy::{CapturePlan, TargetBinding, WindowInfo};
use freefall_client_core::protocol::DisplayInfo;

use super::proc::{self, TopWindow};
use crate::image::{self, Bgra};

/// PW_RENDERFULLCONTENT: also draws DirectX, Chromium and UWP content.
const PW_RENDERFULLCONTENT: u32 = 0x2;
const MONITORINFOF_PRIMARY: u32 = 1;

unsafe extern "system" fn monitor(h: HMONITOR, _: HDC, _: *mut RECT, lparam: LPARAM) -> BOOL {
    unsafe {
        let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if GetMonitorInfoW(h, &mut info).as_bool() {
            let out = &mut *(lparam.0 as *mut Vec<(RECT, bool)>);
            out.push((info.rcMonitor, info.dwFlags & MONITORINFOF_PRIMARY != 0));
        }
    }
    BOOL(1)
}

/// Monitors in global physical pixels: the primary first, then left to right.
pub fn monitors() -> Vec<[f64; 4]> {
    let mut found: Vec<(RECT, bool)> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(monitor), LPARAM(&mut found as *mut _ as isize));
    }
    found.sort_by_key(|(r, primary)| (!primary, r.left, r.top));
    found
        .into_iter()
        .map(|(r, _)| [r.left as f64, r.top as f64, (r.right - r.left) as f64, (r.bottom - r.top) as f64])
        .collect()
}

/// Read a bitmap selected into nothing back as top-down BGRA.
unsafe fn read_bitmap(dc: HDC, bmp: HBITMAP, width: i32, height: i32) -> Result<Bgra, String> {
    let mut info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height, // top-down
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut data = vec![0u8; width as usize * height as usize * 4];
    let rows = unsafe { GetDIBits(dc, bmp, 0, height as u32, Some(data.as_mut_ptr() as *mut _), &mut info, DIB_RGB_COLORS) };
    if rows != height {
        return Err("GetDIBits failed".into());
    }
    Ok(Bgra { width: width as u32, height: height as u32, data })
}

/// Draw into a fresh bitmap of `width` x `height` with `draw(mem_dc)`.
fn with_bitmap(width: i32, height: i32, draw: impl FnOnce(HDC) -> Result<(), String>) -> Result<Bgra, String> {
    if width <= 0 || height <= 0 {
        return Err("empty capture area".into());
    }
    unsafe {
        let screen = GetDC(None);
        if screen.is_invalid() {
            return Err("no screen DC".into());
        }
        let mem = CreateCompatibleDC(Some(screen));
        let bmp = CreateCompatibleBitmap(screen, width, height);
        let old = SelectObject(mem, bmp.into());
        let drawn = draw(mem);
        SelectObject(mem, old);
        let pixels = drawn.and_then(|_| read_bitmap(mem, bmp, width, height));
        let _ = DeleteObject(bmp.into());
        let _ = DeleteDC(mem);
        ReleaseDC(None, screen);
        pixels
    }
}

fn grab_screen(region: [f64; 4]) -> Result<Bgra, String> {
    let (x, y, w, h) = (region[0] as i32, region[1] as i32, region[2] as i32, region[3] as i32);
    with_bitmap(w, h, |mem| unsafe {
        let screen = GetDC(None);
        let r = BitBlt(mem, 0, 0, w, h, Some(screen), x, y, SRCCOPY | CAPTUREBLT);
        ReleaseDC(None, screen);
        r.map_err(|e| format!("BitBlt: {e}"))
    })
}

fn grab_window(hwnd: HWND, outer: RECT) -> Result<Bgra, String> {
    with_bitmap(outer.right - outer.left, outer.bottom - outer.top, |mem| unsafe {
        if PrintWindow(hwnd, mem, PRINT_WINDOW_FLAGS(PW_RENDERFULLCONTENT)).as_bool() {
            Ok(())
        } else {
            Err("PrintWindow failed".into())
        }
    })
}

fn intersect(a: [f64; 4], b: [f64; 4]) -> Option<[f64; 4]> {
    let x1 = a[0].max(b[0]);
    let y1 = a[1].max(b[1]);
    let x2 = (a[0] + a[2]).min(b[0] + b[2]);
    let y2 = (a[1] + a[3]).min(b[1] + b[3]);
    (x2 > x1 && y2 > y1).then_some([x1, y1, x2 - x1, y2 - y1])
}

#[derive(Default)]
pub struct GdiCapture {
    /// The window list last handed to the core: the core plans from it, so
    /// the windows behind a Private-mode plan are found in the same list.
    last: RefCell<Vec<(TopWindow, WindowInfo)>>,
}

impl GdiCapture {
    pub fn new() -> Self {
        Self::default()
    }

    /// The target's windows behind `keep`, back to front, all of one app
    /// instance. Fails closed when any kept rect has no window or two apps.
    fn windows_for(&self, keep: &[[f64; 4]], display: [f64; 4]) -> Result<(TargetBinding, Vec<TopWindow>), String> {
        let last = self.last.borrow();
        let mut owner: Option<TargetBinding> = None;
        let mut picked: Vec<(usize, TopWindow)> = Vec::new();
        for k in keep {
            let (i, (w, info)) = last
                .iter()
                .enumerate()
                .find(|(_, (_, info))| info.on_screen && intersect(info.rect, display).as_ref() == Some(k))
                .ok_or("a kept window is gone")?;
            if owner.is_some_and(|o| o != info.owner) {
                return Err("kept windows belong to different apps".into());
            }
            owner = Some(info.owner);
            picked.push((i, w.clone()));
        }
        let owner = owner.ok_or("no target window")?;
        picked.sort_by_key(|(i, _)| std::cmp::Reverse(*i)); // EnumWindows is topmost first
        Ok((owner, picked.into_iter().map(|(_, w)| w).collect()))
    }
}

impl Capture for GdiCapture {
    fn displays(&self) -> Vec<DisplayInfo> {
        // DPI-aware process: global coordinates are physical pixels, so one
        // point is one pixel, like the Python Windows backend.
        monitors()
            .into_iter()
            .enumerate()
            .map(|(i, r)| DisplayInfo { id: i as u32 + 1, width_pt: r[2], height_pt: r[3], scale: 1.0, origin: [r[0], r[1]] })
            .collect()
    }

    fn display_bounds(&self, display: u32) -> Option<[f64; 4]> {
        monitors().get((display as usize).checked_sub(1)?).copied()
    }

    fn windows(&self) -> Vec<WindowInfo> {
        let wins = proc::top_windows();
        let listed: Vec<(TopWindow, WindowInfo)> =
            proc::window_infos(&wins).into_iter().map(|(info, i)| (wins[i].clone(), info)).collect();
        let infos = listed.iter().map(|(_, info)| info.clone()).collect();
        *self.last.borrow_mut() = listed;
        infos
    }

    fn grab(&mut self, display: u32, plan: &CapturePlan) -> Result<Frame, String> {
        let bounds = self.display_bounds(display).ok_or("unknown display")?;
        let Some(keep) = &plan.keep else {
            let shot = grab_screen(plan.region)?;
            let (jpeg, width, height) = image::encode_jpeg(&shot, image::MAX_EDGE)?;
            return Ok(Frame { jpeg, width, height, owner: None });
        };
        // Private mode: the target's windows behind the plan, each checked
        // to still belong to the target before it is drawn.
        let (owner, targets) = self.windows_for(keep, bounds)?;
        let region = plan.region;
        let mut canvas = Bgra::black(region[2] as u32, region[3] as u32);
        for w in &targets {
            if proc::window_pid(w.hwnd) != Some(owner.pid) {
                return Err("a target window changed owner".into());
            }
            let pixels = grab_window(w.hwnd, w.outer)?;
            canvas.blit(&pixels, w.outer.left as i64 - region[0] as i64, w.outer.top as i64 - region[1] as i64);
        }
        let keep_px: Vec<[i64; 4]> = keep
            .iter()
            .map(|k| [(k[0] - region[0]) as i64, (k[1] - region[1]) as i64, k[2] as i64, k[3] as i64])
            .collect();
        canvas.mask(&keep_px);
        // The owner is reported only after the process is checked again.
        if proc::start_time(owner.pid) != Some(owner.start_time) {
            return Err("target exited during capture".into());
        }
        let (jpeg, width, height) = image::encode_jpeg(&canvas, image::MAX_EDGE)?;
        Ok(Frame { jpeg, width, height, owner: Some(owner) })
    }
}

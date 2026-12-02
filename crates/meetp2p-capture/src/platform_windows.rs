use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;

use windows_sys::Win32::Foundation::{BOOL, HWND, LPARAM, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleBitmap, CreateCompatibleDC,
    CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, EnumDisplayMonitors, GdiFlush, GetDC,
    GetMonitorInfoW, HALFTONE, HDC, HMONITOR, MONITORINFOEXW, ReleaseDC, SRCCOPY, SelectObject,
    SetStretchBltMode, StretchBlt,
};
use windows_sys::Win32::Storage::Xps::PrintWindow;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindowRect, GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId,
    IsIconic, IsWindowVisible, MONITORINFOF_PRIMARY,
};

use crate::{CaptureError, CaptureTargetList, MonitorTarget, WindowTarget};

pub fn list_targets() -> Result<CaptureTargetList, CaptureError> {
    let mut monitors = Vec::<MonitorTarget>::new();
    let mut windows = Vec::<WindowTarget>::new();

    unsafe {
        let mon_ptr = &mut monitors as *mut Vec<MonitorTarget> as LPARAM;
        EnumDisplayMonitors(std::ptr::null_mut(), std::ptr::null(), Some(enum_monitor_proc), mon_ptr);

        let win_ptr = &mut windows as *mut Vec<WindowTarget> as LPARAM;
        EnumWindows(Some(enum_window_proc), win_ptr);
    }

    Ok(CaptureTargetList { monitors, windows })
}

unsafe extern "system" fn enum_monitor_proc(
    hmonitor: HMONITOR,
    _hdc: HDC,
    _rect: *mut RECT,
    lparam: LPARAM,
) -> BOOL {
    let monitors = unsafe { &mut *(lparam as *mut Vec<MonitorTarget>) };
    let mut info: MONITORINFOEXW = unsafe { std::mem::zeroed() };
    info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;

    if unsafe { GetMonitorInfoW(hmonitor, &mut info.monitorInfo as *mut _ as *mut _) } != 0 {
        let rc = info.monitorInfo.rcMonitor;
        let width = (rc.right - rc.left).unsigned_abs();
        let height = (rc.bottom - rc.top).unsigned_abs();
        let is_primary = (info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY) != 0;

        let name_len = info
            .szDevice
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(info.szDevice.len());
        let name = OsString::from_wide(&info.szDevice[..name_len])
            .to_string_lossy()
            .into_owned();

        monitors.push(MonitorTarget {
            id: format!("monitor-{:p}", hmonitor),
            name,
            width,
            height,
            is_primary,
        });
    }
    1
}

unsafe extern "system" fn enum_window_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    if unsafe { IsWindowVisible(hwnd) } == 0 {
        return 1;
    }
    let len = unsafe { GetWindowTextLengthW(hwnd) };
    if len <= 0 {
        return 1;
    }
    let mut buf = vec![0u16; (len + 1) as usize];
    let copied = unsafe { GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
    if copied <= 0 {
        return 1;
    }
    let title = OsString::from_wide(&buf[..copied as usize])
        .to_string_lossy()
        .into_owned();

    let mut pid: u32 = 0;
    unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };

    let windows = unsafe { &mut *(lparam as *mut Vec<WindowTarget>) };
    windows.push(WindowTarget {
        id: format!("hwnd-{:p}", hwnd),
        title,
        pid,
    });
    1
}

const THUMB_MAX_W: i32 = 480;
const THUMB_MAX_H: i32 = 270;

/// Captures a scaled-down BMP data URI thumbnail for the given `HMONITOR`.
pub fn capture_hmonitor_thumbnail(hmonitor: isize) -> Option<String> {
    let mut info: MONITORINFOEXW = unsafe { std::mem::zeroed() };
    info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
    if unsafe { GetMonitorInfoW(hmonitor as HMONITOR, &mut info.monitorInfo as *mut _ as *mut _) } == 0 {
        return None;
    }
    let rc = info.monitorInfo.rcMonitor;
    let (sw, sh) = (rc.right - rc.left, rc.bottom - rc.top);
    if sw <= 0 || sh <= 0 {
        return None;
    }
    unsafe {
        let screen_dc = GetDC(std::ptr::null_mut());
        if screen_dc.is_null() {
            return None;
        }
        let out = stretch_dc_to_bmp(screen_dc, rc.left, rc.top, sw, sh);
        ReleaseDC(std::ptr::null_mut(), screen_dc);
        out
    }
}

/// Captures a scaled-down BMP data URI thumbnail for the given `HWND`.
pub fn capture_window_thumbnail(hwnd: isize) -> Option<String> {
    let hwnd = hwnd as HWND;
    unsafe {
        if IsWindowVisible(hwnd) == 0 || IsIconic(hwnd) != 0 {
            return None;
        }
        let mut rc: RECT = std::mem::zeroed();
        if GetWindowRect(hwnd, &mut rc) == 0 {
            return None;
        }
        let (sw, sh) = (rc.right - rc.left, rc.bottom - rc.top);
        if sw <= 0 || sh <= 0 {
            return None;
        }
        let screen_dc = GetDC(std::ptr::null_mut());
        if screen_dc.is_null() {
            return None;
        }
        let full_dc = CreateCompatibleDC(screen_dc);
        let full_bmp = CreateCompatibleBitmap(screen_dc, sw, sh);
        ReleaseDC(std::ptr::null_mut(), screen_dc);
        if full_dc.is_null() || full_bmp.is_null() {
            if !full_bmp.is_null() {
                DeleteObject(full_bmp);
            }
            if !full_dc.is_null() {
                DeleteDC(full_dc);
            }
            return None;
        }
        let old = SelectObject(full_dc, full_bmp);
        // PW_RENDERFULLCONTENT (2) captures DWM/WebView2 hardware-accelerated surfaces.
        let ok = PrintWindow(hwnd, full_dc, 2) != 0 || PrintWindow(hwnd, full_dc, 0) != 0;
        let out = if ok {
            stretch_dc_to_bmp(full_dc, 0, 0, sw, sh)
        } else {
            None
        };
        SelectObject(full_dc, old);
        DeleteObject(full_bmp);
        DeleteDC(full_dc);
        out
    }
}

unsafe fn stretch_dc_to_bmp(src_dc: HDC, sx: i32, sy: i32, sw: i32, sh: i32) -> Option<String> {
    let scale = (THUMB_MAX_W as f64 / sw as f64)
        .min(THUMB_MAX_H as f64 / sh as f64)
        .min(1.0);
    let tw = ((sw as f64 * scale).round() as i32).max(1);
    let th = ((sh as f64 * scale).round() as i32).max(1);

    let mut bmi: BITMAPINFO = unsafe { std::mem::zeroed() };
    bmi.bmiHeader = BITMAPINFOHEADER {
        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: tw,
        biHeight: -th, // top-down DIB
        biPlanes: 1,
        biBitCount: 24,
        biCompression: BI_RGB,
        ..unsafe { std::mem::zeroed() }
    };

    let mem_dc = unsafe { CreateCompatibleDC(src_dc) };
    if mem_dc.is_null() {
        return None;
    }
    let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
    let dib = unsafe { CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0) };
    if dib.is_null() || bits.is_null() {
        if !dib.is_null() {
            unsafe { DeleteObject(dib) };
        }
        unsafe { DeleteDC(mem_dc) };
        return None;
    }

    let old = unsafe { SelectObject(mem_dc, dib) };
    unsafe {
        SetStretchBltMode(mem_dc, HALFTONE);
        StretchBlt(mem_dc, 0, 0, tw, th, src_dc, sx, sy, sw, sh, SRCCOPY);
        GdiFlush();
    }

    let stride = (tw as usize * 3 + 3) & !3;
    let pixel_bytes = stride * (th as usize);
    let file_size = 54 + pixel_bytes;
    let mut bmp = Vec::with_capacity(file_size);
    bmp.extend_from_slice(b"BM");
    bmp.extend_from_slice(&(file_size as u32).to_le_bytes());
    bmp.extend_from_slice(&0u32.to_le_bytes());
    bmp.extend_from_slice(&54u32.to_le_bytes());
    bmp.extend_from_slice(&40u32.to_le_bytes());
    bmp.extend_from_slice(&tw.to_le_bytes());
    bmp.extend_from_slice(&(-th).to_le_bytes());
    bmp.extend_from_slice(&1u16.to_le_bytes());
    bmp.extend_from_slice(&24u16.to_le_bytes());
    bmp.extend_from_slice(&0u32.to_le_bytes());
    bmp.extend_from_slice(&(pixel_bytes as u32).to_le_bytes());
    bmp.extend_from_slice(&[0u8; 16]);
    let pixels = unsafe { std::slice::from_raw_parts(bits as *const u8, pixel_bytes) };
    bmp.extend_from_slice(pixels);

    unsafe {
        SelectObject(mem_dc, old);
        DeleteObject(dib);
        DeleteDC(mem_dc);
    }

    Some(format!("data:image/bmp;base64,{}", encode_base64(&bmp)))
}

fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as usize;
        let b1 = chunk.get(1).copied().unwrap_or(0) as usize;
        let b2 = chunk.get(2).copied().unwrap_or(0) as usize;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[(n >> 18) & 63] as char);
        out.push(TABLE[(n >> 12) & 63] as char);
        out.push(if chunk.len() > 1 { TABLE[(n >> 6) & 63] as char } else { '=' });
        out.push(if chunk.len() > 2 { TABLE[n & 63] as char } else { '=' });
    }
    out
}

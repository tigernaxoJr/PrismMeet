use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;

use windows_sys::Win32::Foundation::{BOOL, HWND, LPARAM, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFOEXW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible,
    MONITORINFOF_PRIMARY,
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

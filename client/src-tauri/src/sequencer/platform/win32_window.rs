//! Isolated Win32 window inspection and focus handoff for `PetitPlanet.exe`.

use core::ffi::c_void;
use core::ptr::{null, null_mut};
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::time::{Duration, Instant};

use super::WindowRect;

type Handle = *mut c_void;
type HWnd = *mut c_void;

/// Target game executable filename (matched ASCII case-insensitively).
pub const TARGET_EXE_NAME: &str = "PetitPlanet.exe";
const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
const SW_RESTORE: i32 = 9;
const SW_HIDE: i32 = 0;
const TOKEN_QUERY: u32 = 0x0008;
const TOKEN_ELEVATION_CLASS: u32 = 20;
const NULL_FOCUS_GRACE: Duration = Duration::from_millis(60);

#[derive(Clone, Copy)]
#[repr(C)]
struct Point {
    x: i32,
    y: i32,
}

#[derive(Clone, Copy)]
#[repr(C)]
struct Rect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

type EnumWindowsProc = unsafe extern "system" fn(hwnd: HWnd, l_param: isize) -> i32;

#[link(name = "user32")]
unsafe extern "system" {
    fn GetForegroundWindow() -> HWnd;
    fn EnumWindows(lp_enum_func: EnumWindowsProc, l_param: isize) -> i32;
    fn GetWindowThreadProcessId(h_wnd: HWnd, lpdw_process_id: *mut u32) -> u32;
    fn IsWindowVisible(h_wnd: HWnd) -> i32;
    fn IsIconic(h_wnd: HWnd) -> i32;
    fn ShowWindow(h_wnd: HWnd, n_cmd_show: i32) -> i32;
    fn SetForegroundWindow(h_wnd: HWnd) -> i32;
    fn GetClientRect(h_wnd: HWnd, lp_rect: *mut Rect) -> i32;
    fn ClientToScreen(h_wnd: HWnd, lp_point: *mut Point) -> i32;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn OpenProcess(dw_desired_access: u32, b_inherit_handle: i32, dw_process_id: u32) -> Handle;
    fn QueryFullProcessImageNameW(
        h_process: Handle,
        dw_flags: u32,
        lp_exe_name: *mut u16,
        lpdw_size: *mut u32,
    ) -> i32;
    fn CloseHandle(h_object: Handle) -> i32;
}

#[link(name = "advapi32")]
unsafe extern "system" {
    fn OpenProcessToken(
        process_handle: Handle,
        desired_access: u32,
        token_handle: *mut Handle,
    ) -> i32;
    fn GetTokenInformation(
        token_handle: Handle,
        token_information_class: u32,
        token_information: *mut c_void,
        token_information_length: u32,
        return_length: *mut u32,
    ) -> i32;
}

#[link(name = "shell32")]
unsafe extern "system" {
    fn ShellExecuteW(
        hwnd: HWnd,
        lp_operation: *const u16,
        lp_file: *const u16,
        lp_parameters: *const u16,
        lp_directory: *const u16,
        n_show_cmd: i32,
    ) -> isize;
}

struct ProcHandle(Handle);

impl ProcHandle {
    #[inline(always)]
    fn open(pid: u32) -> Option<Self> {
        if pid == 0 {
            return None;
        }
        let raw = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if raw.is_null() {
            None
        } else {
            Some(Self(raw))
        }
    }
}

impl Drop for ProcHandle {
    fn drop(&mut self) {
        debug_assert!(!self.0.is_null());
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

fn is_target_pid(pid: u32) -> bool {
    let Some(proc) = ProcHandle::open(pid) else {
        return false;
    };
    let mut buf = [0u16; 512];
    let mut len = buf.len() as u32;
    let ok = unsafe { QueryFullProcessImageNameW(proc.0, 0, buf.as_mut_ptr(), &raw mut len) };
    if ok == 0 || len == 0 || (len as usize) > buf.len() {
        return false;
    }
    let slice = &buf[..len as usize];
    let start = slice
        .iter()
        .rposition(|&c| c == b'\\' as u16 || c == b'/' as u16)
        .map_or(0, |i| i + 1);
    utf16_eq_ascii_ignore_case(&slice[start..], TARGET_EXE_NAME.as_bytes())
}

#[inline(always)]
fn utf16_eq_ascii_ignore_case(wide: &[u16], ascii: &[u8]) -> bool {
    if wide.len() != ascii.len() {
        return false;
    }
    for (&w, &a) in wide.iter().zip(ascii.iter()) {
        let Ok(wb) = u8::try_from(w) else {
            return false;
        };
        if !wb.eq_ignore_ascii_case(&a) {
            return false;
        }
    }
    true
}

fn window_client_rect(hwnd: HWnd) -> Option<WindowRect> {
    if hwnd.is_null() {
        return None;
    }
    let mut rc = Rect {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    let mut pt = Point { x: 0, y: 0 };
    unsafe {
        if GetClientRect(hwnd, &raw mut rc) == 0 || ClientToScreen(hwnd, &raw mut pt) == 0 {
            return None;
        }
    }
    let width = rc.right - rc.left;
    let height = rc.bottom - rc.top;
    if width < 100 || height < 100 {
        return None;
    }
    Some(WindowRect {
        x: pt.x,
        y: pt.y,
        width,
        height,
    })
}

struct WindowScan {
    best_hwnd: HWnd,
    best_rect: Option<WindowRect>,
    last_pid: u32,
    last_match: bool,
}

unsafe extern "system" fn enum_find_game_window(hwnd: HWnd, l_param: isize) -> i32 {
    if l_param == 0 {
        return 0;
    }
    let scan_ptr = l_param as *mut WindowScan;
    unsafe {
        if IsWindowVisible(hwnd) == 0 {
            return 1;
        }
        let scan = &mut *scan_ptr;
        let mut pid = 0u32;
        let _ = GetWindowThreadProcessId(hwnd, &raw mut pid);
        if pid == 0 {
            return 1;
        }
        if pid != scan.last_pid {
            scan.last_pid = pid;
            scan.last_match = is_target_pid(pid);
        }
        if !scan.last_match {
            return 1;
        }
        if let Some(rect) = window_client_rect(hwnd) {
            let area = i64::from(rect.width) * i64::from(rect.height);
            let prev_area = scan
                .best_rect
                .map_or(0, |r| i64::from(r.width) * i64::from(r.height));
            if area > prev_area {
                scan.best_hwnd = hwnd;
                scan.best_rect = Some(rect);
            }
        } else if scan.best_hwnd.is_null() {
            scan.best_hwnd = hwnd;
        }
    }
    1
}

fn find_game_hwnd_and_rect() -> Option<(HWnd, Option<WindowRect>)> {
    let mut scan = WindowScan {
        best_hwnd: null_mut(),
        best_rect: None,
        last_pid: 0,
        last_match: false,
    };
    unsafe {
        let _ = EnumWindows(enum_find_game_window, (&raw mut scan) as isize);
    }
    if scan.best_hwnd.is_null() {
        None
    } else {
        Some((scan.best_hwnd, scan.best_rect))
    }
}

/// Returns the screen-space client rectangle of `PetitPlanet.exe` if currently running.
pub fn find_game_rect() -> Option<WindowRect> {
    find_game_hwnd_and_rect().and_then(|(_, rect)| rect)
}

/// Returns whether a visible `PetitPlanet.exe` window is currently running.
pub fn is_game_running() -> bool {
    find_game_hwnd_and_rect().is_some()
}

/// Returns `true` when `PetitPlanet.exe` is running at a higher privilege level than this process.
pub fn is_game_elevated_above_us() -> bool {
    if crate::commands::system::is_elevated() {
        return false;
    }
    let Some((hwnd, _)) = find_game_hwnd_and_rect() else {
        return false;
    };
    let mut pid = 0u32;
    unsafe {
        let _ = GetWindowThreadProcessId(hwnd, &raw mut pid);
    }
    let Some(proc) = ProcHandle::open(pid) else {
        return true;
    };
    let mut tok: Handle = null_mut();
    unsafe {
        if OpenProcessToken(proc.0, TOKEN_QUERY, &raw mut tok) == 0 || tok.is_null() {
            return true;
        }
        let mut elevated = 0u32;
        let mut ret_len = 0u32;
        let ok = GetTokenInformation(
            tok,
            TOKEN_ELEVATION_CLASS,
            (&raw mut elevated).cast::<c_void>(),
            4,
            &raw mut ret_len,
        );
        let _ = CloseHandle(tok);
        ok == 0 || elevated != 0
    }
}

/// Launches `exe` with Administrator privileges (`ShellExecuteW("runas")`) hidden from the taskbar.
pub fn shell_execute_elevated(exe: &Path, args: &str) -> bool {
    let mut verb: Vec<u16> = "runas".encode_utf16().collect();
    verb.push(0);
    let mut file: Vec<u16> = exe.as_os_str().encode_wide().collect();
    file.push(0);
    let mut params: Vec<u16> = args.encode_utf16().collect();
    params.push(0);
    let rc = unsafe {
        ShellExecuteW(
            null_mut(),
            verb.as_ptr(),
            file.as_ptr(),
            params.as_ptr(),
            null(),
            SW_HIDE,
        )
    };
    rc > 32
}

/// Brings the `PetitPlanet.exe` window to the foreground (restoring it if minimized).
pub fn focus_game_window() -> bool {
    let Some((hwnd, _)) = find_game_hwnd_and_rect() else {
        return false;
    };
    unsafe {
        if IsIconic(hwnd) != 0 {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        SetForegroundWindow(hwnd) != 0
    }
}

/// Cached foreground window tracker verifying whether `PetitPlanet.exe` currently holds focus.
pub struct GameFocus {
    hwnd: HWnd,
    pid: u32,
    is_target: bool,
    null_since: Option<Instant>,
}

impl GameFocus {
    /// Constructs an empty foreground focus cache.
    pub const fn new() -> Self {
        Self {
            hwnd: null_mut(),
            pid: 0,
            is_target: false,
            null_since: None,
        }
    }

    /// Returns `true` if `PetitPlanet.exe` currently holds foreground focus (with 60 ms null grace).
    #[inline(always)]
    pub fn is_game_foreground(&mut self, now: Instant) -> bool {
        let hwnd = unsafe { GetForegroundWindow() };
        if hwnd.is_null() {
            if self.is_target {
                let start = *self.null_since.get_or_insert(now);
                if now.duration_since(start) <= NULL_FOCUS_GRACE {
                    return true;
                }
            }
            self.is_target = false;
            self.hwnd = null_mut();
            self.pid = 0;
            return false;
        }
        self.null_since = None;

        let mut pid = 0u32;
        unsafe {
            let _ = GetWindowThreadProcessId(hwnd, &raw mut pid);
        }
        if pid == 0 {
            return false;
        }
        if hwnd != self.hwnd || pid != self.pid {
            self.hwnd = hwnd;
            self.pid = pid;
            self.is_target = is_target_pid(pid);
        }
        self.is_target
    }
}

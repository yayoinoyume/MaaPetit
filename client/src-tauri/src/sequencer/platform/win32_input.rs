//! Isolated Win32 keyboard synthesis (`SendInput`), multimedia timer resolution guard,
//! and playback thread priority elevation.

use core::ffi::c_void;
use core::mem::size_of;

use crate::sequencer::core::{EdgeKind, KeyIndex, KeyMask};

use super::InjectionOutcome;

type Handle = *mut c_void;

const INPUT_KEYBOARD: u32 = 1;
const KEYEVENTF_KEYUP: u32 = 0x0002;
const THREAD_PRIORITY_ABOVE_NORMAL: i32 = 1;

#[derive(Clone, Copy)]
#[repr(C)]
struct MouseInputPad {
    dx: i32,
    dy: i32,
    mouse_data: u32,
    dw_flags: u32,
    time: u32,
    dw_extra_info: usize,
}

#[derive(Clone, Copy)]
#[repr(C)]
struct KeybdInput {
    w_vk: u16,
    w_scan: u16,
    dw_flags: u32,
    time: u32,
    dw_extra_info: usize,
    _pad: [u8; 8],
}

#[derive(Clone, Copy)]
#[repr(C)]
union InputPayload {
    _mi: MouseInputPad,
    ki: KeybdInput,
}

#[derive(Clone, Copy)]
#[repr(C)]
struct Input {
    r#type: u32,
    _pad: [u8; 4],
    payload: InputPayload,
}

#[cfg(target_arch = "x86_64")]
const _: () = {
    assert!(size_of::<Input>() == 40);
};

#[link(name = "user32")]
unsafe extern "system" {
    fn SendInput(c_inputs: u32, p_inputs: *const Input, cb_size: i32) -> u32;
}

#[link(name = "winmm")]
unsafe extern "system" {
    fn timeBeginPeriod(u_period: u32) -> u32;
    fn timeEndPeriod(u_period: u32) -> u32;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetCurrentThread() -> Handle;
    fn SetThreadPriority(h_thread: Handle, n_priority: i32) -> i32;
}

/// RAII guard requesting 1 ms Windows scheduler timer resolution during active playback.
pub struct TimerPeriodGuard {
    active: bool,
}

impl TimerPeriodGuard {
    /// Requests 1 ms multimedia timer granularity.
    pub fn acquire() -> Self {
        let ok = unsafe { timeBeginPeriod(1) == 0 };
        Self { active: ok }
    }
}

impl Drop for TimerPeriodGuard {
    fn drop(&mut self) {
        if self.active {
            unsafe {
                let _ = timeEndPeriod(1);
            }
        }
    }
}

/// Elevates the current playback thread priority to reduce frame-load scheduling jitter.
pub fn elevate_playback_thread() {
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
    }
}

#[inline(always)]
const fn make_key_input(key: KeyIndex, kind: EdgeKind) -> Input {
    let spec = key.spec();
    Input {
        r#type: INPUT_KEYBOARD,
        payload: InputPayload {
            ki: KeybdInput {
                w_vk: spec.vk as u16,
                w_scan: spec.scan as u16,
                dw_flags: match kind {
                    EdgeKind::Down => 0,
                    EdgeKind::Up => KEYEVENTF_KEYUP,
                },
                time: 0,
                dw_extra_info: 0,
                _pad: [0; 8],
            },
        },
        _pad: [0; 4],
    }
}

/// Stateful keyboard injector maintaining exact held-key tracking with automatic release-on-drop.
pub struct KeyInjector {
    held: KeyMask,
}

impl KeyInjector {
    /// Creates an idle injector with zero held keys.
    pub const fn new() -> Self {
        Self {
            held: KeyMask::EMPTY,
        }
    }

    /// Submits up to 16 simultaneous key edges in a single atomic `SendInput` batch.
    pub fn apply_batch(&mut self, edges: &[(KeyIndex, EdgeKind)]) -> InjectionOutcome {
        if edges.is_empty() {
            return InjectionOutcome::Sent;
        }
        let mut buf = [make_key_input(KeyIndex::A, EdgeKind::Up); 16];
        let mut len = 0usize;
        let mut next_held = self.held;

        for &(key, kind) in edges {
            if len >= buf.len() {
                break;
            }
            match kind {
                EdgeKind::Up => {
                    if !next_held.contains(key) {
                        continue;
                    }
                    next_held.remove(key);
                }
                EdgeKind::Down => {
                    next_held.insert(key);
                }
            }
            buf[len] = make_key_input(key, kind);
            len += 1;
        }

        if len == 0 {
            return InjectionOutcome::Sent;
        }

        if send_raw(&buf[..len]) {
            self.held = next_held;
            InjectionOutcome::Sent
        } else {
            InjectionOutcome::Blocked
        }
    }

    /// Returns the bitmask of synthetic keys currently depressed by this injector.
    #[inline(always)]
    pub const fn held(&self) -> KeyMask {
        self.held
    }

    /// Immediately releases every currently depressed synthetic key.
    pub fn release_all(&mut self) {
        if self.held.is_empty() {
            return;
        }
        let mut buf = [make_key_input(KeyIndex::A, EdgeKind::Up); KeyIndex::COUNT];
        let mut len = 0usize;
        for key in self.held.iter() {
            buf[len] = make_key_input(key, EdgeKind::Up);
            len += 1;
        }
        if len > 0 {
            let _ = send_raw(&buf[..len]);
        }
        self.held = KeyMask::EMPTY;
    }
}

impl Drop for KeyInjector {
    fn drop(&mut self) {
        self.release_all();
    }
}

#[inline(always)]
fn send_raw(inputs: &[Input]) -> bool {
    let Ok(count) = u32::try_from(inputs.len()) else {
        return false;
    };
    let cb_size = i32::try_from(size_of::<Input>()).unwrap_or(0);
    debug_assert!(count > 0 && cb_size == size_of::<Input>() as i32);
    let sent = unsafe { SendInput(count, inputs.as_ptr(), cb_size) };
    sent == count
}

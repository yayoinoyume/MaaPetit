//! Opt-in, race-free Win32 global hotkey listener (`F7`/`F8`/`F9`/`F10`) using
//! `MsgWaitForMultipleObjectsEx` + a manual-reset stop event so enabling, disabling,
//! and application shutdown never deadlock.

use core::ffi::c_void;
use core::ptr::{null, null_mut};
use std::sync::mpsc;
use std::thread::{self, JoinHandle};

use super::HotkeyAction;

use windows::Win32::UI::WindowsAndMessaging::{
    PeekMessageW, MSG, PM_REMOVE, WM_HOTKEY, WM_QUIT,
};

type Handle = *mut c_void;
type HWnd = *mut c_void;

const MOD_NOREPEAT: u32 = 0x4000;
const QS_ALLINPUT: u32 = 0x04FF;
const MWMO_INPUTAVAILABLE: u32 = 0x0004;
const INFINITE: u32 = 0xFFFF_FFFF;
const WAIT_OBJECT_0: u32 = 0;
const WAIT_FAILED: u32 = 0xFFFF_FFFF;

const VK_F7: u32 = 0x76;
const VK_F8: u32 = 0x77;
const VK_F9: u32 = 0x78;
const VK_F10: u32 = 0x79;

const HK_MINI: i32 = 1;
const HK_TOGGLE: i32 = 2;
const HK_PLAY_PAUSE: i32 = 3;
const HK_STOP_PANIC: i32 = 4;

#[link(name = "user32")]
unsafe extern "system" {
    fn RegisterHotKey(h_wnd: HWnd, id: i32, fs_modifiers: u32, vk: u32) -> i32;
    fn UnregisterHotKey(h_wnd: HWnd, id: i32) -> i32;
    fn MsgWaitForMultipleObjectsEx(
        n_count: u32,
        p_handles: *const Handle,
        dw_milliseconds: u32,
        dw_wake_mask: u32,
        dw_flags: u32,
    ) -> u32;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateEventW(
        lp_event_attributes: *mut c_void,
        b_manual_reset: i32,
        b_initial_state: i32,
        lp_name: *const u16,
    ) -> Handle;
    fn SetEvent(h_event: Handle) -> i32;
    fn CloseHandle(h_object: Handle) -> i32;
}

struct EventHandle(usize);

impl EventHandle {
    fn create_manual_reset() -> Option<Self> {
        let raw = unsafe { CreateEventW(null_mut(), 1, 0, null()) };
        if raw.is_null() {
            None
        } else {
            Some(Self(raw as usize))
        }
    }

    fn as_raw(&self) -> Handle {
        self.0 as Handle
    }

    fn signal(&self) {
        unsafe {
            let _ = SetEvent(self.as_raw());
        }
    }
}

impl Drop for EventHandle {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe {
                let _ = CloseHandle(self.as_raw());
            }
        }
    }
}

struct ActiveHotkeys {
    stop_event: EventHandle,
    join: JoinHandle<()>,
}

/// Manages an opt-in Win32 global hotkey listener thread with clean start/stop lifecycle.
pub struct HotkeyController {
    active: Option<ActiveHotkeys>,
}

impl HotkeyController {
    /// Creates a disabled hotkey controller (no OS hotkeys registered yet).
    pub fn new() -> Self {
        Self { active: None }
    }

    /// Returns whether the global hotkey listener is currently active.
    pub fn is_enabled(&self) -> bool {
        self.active.is_some()
    }

    /// Starts the global hotkey listener if not already running.
    pub fn start<F>(&mut self, mut on_action: F) -> Result<(), String>
    where
        F: FnMut(HotkeyAction) + Send + 'static,
    {
        if self.active.is_some() {
            return Ok(());
        }

        let stop_event = EventHandle::create_manual_reset()
            .ok_or_else(|| "创建音序器热键停止事件失败。".to_string())?;
        let stop_raw_addr = stop_event.0;
        let (reg_tx, reg_rx) = mpsc::sync_channel::<usize>(1);

        let join = thread::Builder::new()
            .name("maapetit-seq-hotkeys".to_string())
            .spawn(move || {
                let specs = [
                    (HK_MINI, VK_F7),
                    (HK_TOGGLE, VK_F8),
                    (HK_PLAY_PAUSE, VK_F9),
                    (HK_STOP_PANIC, VK_F10),
                ];
                let mut registered = [false; 4];
                let mut ok_count = 0usize;
                for (idx, &(id, vk)) in specs.iter().enumerate() {
                    let ok = unsafe { RegisterHotKey(null_mut(), id, MOD_NOREPEAT, vk) != 0 };
                    registered[idx] = ok;
                    if ok {
                        ok_count += 1;
                    } else {
                        log::warn!("Sequencer hotkey registration failed for id={id}, vk=0x{vk:X}");
                    }
                }
                let _ = reg_tx.send(ok_count);
                if ok_count == 0 {
                    return;
                }

                let mut msg = MSG::default();
                let wait_handle = stop_raw_addr as Handle;

                'outer: loop {
                    let wait = unsafe {
                        MsgWaitForMultipleObjectsEx(
                            1,
                            &wait_handle,
                            INFINITE,
                            QS_ALLINPUT,
                            MWMO_INPUTAVAILABLE,
                        )
                    };
                    if wait == WAIT_OBJECT_0 || wait == WAIT_FAILED {
                        break 'outer;
                    }
                    while unsafe { PeekMessageW(&raw mut msg, None, 0, 0, PM_REMOVE).as_bool() } {
                        if msg.message == WM_QUIT {
                            break 'outer;
                        }
                        if msg.message == WM_HOTKEY {
                            let action = match msg.wParam.0 as i32 {
                                HK_MINI => Some(HotkeyAction::ToggleMiniMode),
                                HK_TOGGLE => Some(HotkeyAction::TogglePopup),
                                HK_PLAY_PAUSE => Some(HotkeyAction::PlayPause),
                                HK_STOP_PANIC => Some(HotkeyAction::StopPanic),
                                _ => None,
                            };
                            if let Some(act) = action {
                                on_action(act);
                            }
                        }
                    }
                }

                for (idx, &(id, _)) in specs.iter().enumerate() {
                    if registered[idx] {
                        unsafe {
                            let _ = UnregisterHotKey(null_mut(), id);
                        }
                    }
                }
            })
            .map_err(|e| format!("启动音序器热键线程失败: {e}"))?;

        match reg_rx.recv() {
            Ok(0) | Err(_) => {
                stop_event.signal();
                let _ = join.join();
                return Err("所有音序器全局热键（F7-F10）均已被其他程序占用，注册失败。".into());
            }
            Ok(_) => {}
        }

        self.active = Some(ActiveHotkeys { stop_event, join });
        Ok(())
    }

    /// Stops the hotkey listener thread and unregisters all hotkeys (idempotent).
    pub fn stop(&mut self) {
        if let Some(active) = self.active.take() {
            active.stop_event.signal();
            let _ = active.join.join();
            // `active.stop_event` drops only after the worker thread exits, so `wait_handle`
            // remains valid for the entire lifetime of the worker thread.
        }
    }
}

impl Drop for HotkeyController {
    fn drop(&mut self) {
        self.stop();
    }
}

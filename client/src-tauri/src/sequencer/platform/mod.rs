//! Cross-platform abstraction for game window inspection, keyboard injection, and global hotkeys.
//!
//! Windows builds use native Win32 APIs (`SendInput`, `EnumWindows`, `RegisterHotKey`, and the
//! split-privilege `--seq-injector` bridge). Non-Windows targets compile cleanly with safe no-op
//! stubs so pure sequencing, MIDI import, and `PreviewOnly` playback remain fully testable.

use serde::{Deserialize, Serialize};

/// Screen-space rectangle describing the `PetitPlanet.exe` client area.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowRect {
    /// Left screen X in physical pixels.
    pub x: i32,
    /// Top screen Y in physical pixels.
    pub y: i32,
    /// Client width in physical pixels.
    pub width: i32,
    /// Client height in physical pixels.
    pub height: i32,
}

/// Result of submitting a synthetic keyboard batch to the OS input stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InjectionOutcome {
    /// All requested edges were accepted by the OS input stream (or batch was empty).
    Sent,
    /// OS rejected injection (typically Win32 UIPI elevation block or unsupported platform).
    Blocked,
}

/// Semantic global hotkey action emitted by the sequencer hotkey listener.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HotkeyAction {
    /// `F7`: toggle Full / Compact sequencer layout (forwarded to frontend).
    ToggleMiniMode,
    /// `F8`: show or hide sequencer popup (forwarded to frontend).
    TogglePopup,
    /// `F9`: play or pause the active sequence.
    PlayPause,
    /// `F10`: stop playback and immediately release all held keys.
    StopPanic,
}

#[cfg(windows)]
pub mod elevated_bridge;
#[cfg(windows)]
pub mod win32_hotkey;
#[cfg(windows)]
pub mod win32_input;
#[cfg(windows)]
pub mod win32_window;

#[cfg(windows)]
pub use elevated_bridge::{run_injector_worker, InputDispatcher};
#[cfg(windows)]
pub use win32_hotkey::HotkeyController;
#[cfg(windows)]
pub use win32_input::{elevate_playback_thread, TimerPeriodGuard};
#[cfg(windows)]
pub use win32_window::{find_game_rect, focus_game_window, is_game_running, GameFocus};

#[cfg(not(windows))]
mod stub {
    use std::sync::atomic::AtomicBool;
    use std::time::Instant;

    use crate::sequencer::core::{EdgeKind, KeyIndex, KeyMask};

    use super::{HotkeyAction, InjectionOutcome, WindowRect};

    pub struct TimerPeriodGuard;

    impl TimerPeriodGuard {
        pub fn acquire() -> Self {
            Self
        }
    }

    pub fn elevate_playback_thread() {}

    pub fn find_game_rect() -> Option<WindowRect> {
        None
    }

    pub fn is_game_running() -> bool {
        false
    }

    pub fn focus_game_window() -> bool {
        false
    }

    pub struct GameFocus;

    impl GameFocus {
        pub const fn new() -> Self {
            Self
        }

        pub fn is_game_foreground(&mut self, _now: Instant) -> bool {
            false
        }
    }

    pub struct InputDispatcher;

    impl InputDispatcher {
        pub const fn new() -> Self {
            Self
        }

        pub const fn held(&self) -> KeyMask {
            KeyMask::EMPTY
        }

        pub fn ensure_ready(&mut self, _force_retry: bool, _cancel: &AtomicBool) -> bool {
            false
        }

        pub fn focus_game(&mut self) -> bool {
            false
        }

        pub fn apply_batch(&mut self, _edges: &[(KeyIndex, EdgeKind)]) -> InjectionOutcome {
            InjectionOutcome::Blocked
        }

        pub fn release_all(&mut self) {}
    }

    pub struct HotkeyController;

    impl HotkeyController {
        pub fn new() -> Self {
            Self
        }

        pub fn is_enabled(&self) -> bool {
            false
        }

        pub fn start<F>(&mut self, _on_action: F) -> Result<(), String>
        where
            F: FnMut(HotkeyAction) + Send + 'static,
        {
            Err("全局音序器热键仅支持 Windows 平台。".to_string())
        }

        pub fn stop(&mut self) {}
    }
}

#[cfg(not(windows))]
pub use stub::{
    elevate_playback_thread, find_game_rect, focus_game_window, is_game_running, GameFocus,
    HotkeyController, InputDispatcher, TimerPeriodGuard,
};

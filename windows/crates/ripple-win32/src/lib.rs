//! ripple's link to Windows. It lists windows and monitors, moves and focuses windows, registers
//! hotkeys and turns what Windows reports into [`events::Event`]s.
//!
//! This is the one crate allowed `unsafe`, for calling Win32. Each `unsafe` block makes one call
//! and says why it's sound; everything it hands out is safe to use.

pub mod events;
pub mod frame_clock;
pub mod hyper;
pub mod keys;
pub mod monitor;
pub mod overlay;
pub mod overview;
pub mod pipe;
pub mod pointer;
pub mod process;
pub mod settings_window;
pub mod stack_bar;
pub mod startup;
pub mod theme;
pub mod tray;
pub mod window;

mod text;

use windows::Win32::System::Console::{
    ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE,
    SetStdHandle,
};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};

/// Joins the console of the program that started ripple, such as a terminal, so its log shows
/// there and Ctrl+C stops it. ripple is a windowed program, so it has no console of its own and
/// opens no window at sign-in. Output the program redirected, as to a file, stays redirected.
/// Returns whether there was a console to join.
#[must_use]
pub fn attach_console() -> bool {
    let kinds = [STD_OUTPUT_HANDLE, STD_ERROR_HANDLE];
    // SAFETY: takes predefined values; the handles are only read.
    let given = kinds.map(|kind| unsafe { GetStdHandle(kind) }.ok().filter(|h| !h.is_invalid()));
    // SAFETY: takes a predefined value and no pointers.
    let attached = unsafe { AttachConsole(ATTACH_PARENT_PROCESS) }.is_ok();
    // Joining points the standard handles at the console; put back any the program gave ripple.
    for (kind, handle) in kinds.into_iter().zip(given) {
        if let Some(handle) = handle {
            // SAFETY: puts back a handle this process was started with.
            let _ = unsafe { SetStdHandle(kind, handle) };
        }
    }
    attached
}

/// Asks Windows for physical pixels on every monitor, so frames ripple reads and writes match the
/// screen whatever each monitor's scale.
///
/// Call it once, before anything else touches windows or monitors.
pub fn make_dpi_aware() {
    // SAFETY: takes a predefined awareness context and no pointers.
    let result =
        unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    if let Err(error) = result {
        // Already set, by a manifest or an earlier call: not a problem.
        tracing::debug!(%error, "DPI awareness was already set");
    }
}

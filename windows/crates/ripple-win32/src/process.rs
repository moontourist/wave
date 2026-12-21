//! Processes: which executable a window's process runs, and whether it runs as administrator.

use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use ripple_core::window::Pid;
use windows::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE};
use windows::Win32::Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation};
use windows::Win32::System::Threading::{
    CreateMutexW, GetCurrentProcessId, OpenProcess, OpenProcessToken, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{PCWSTR, PWSTR, w};

use crate::text;

/// ripple's own process.
pub fn current() -> Pid {
    // SAFETY: takes no arguments.
    unsafe { GetCurrentProcessId() }
}

/// Proof that this is the only process holding a name, as the one ripple running for this user.
/// The name is free again once it's dropped, or the process ends however it ends.
#[derive(Debug)]
pub struct Only {
    mutex: HANDLE,
}

impl Only {
    /// Claims `name` for this process, unless another process holds it. Names are per sign-in
    /// session.
    #[must_use]
    pub fn claim(name: &str) -> Option<Self> {
        let name: Vec<u16> = format!("Local\\{name}").encode_utf16().chain([0]).collect();
        // SAFETY: `name` is NUL-terminated and alive for the call; no security attributes.
        let mutex = unsafe { CreateMutexW(None, false, PCWSTR(name.as_ptr())) }.ok()?;
        // SAFETY: takes no arguments; reads the error CreateMutexW just set.
        let taken = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
        let only = Self { mutex };
        (!taken).then_some(only)
    }
}

impl Drop for Only {
    fn drop(&mut self) {
        // SAFETY: the handle came from CreateMutexW and is closed once.
        let _ = unsafe { CloseHandle(self.mutex) };
    }
}

/// Opens `path` in the app Windows has for its kind of file. Returns whether one opened it; with
/// no app for the kind, it doesn't.
pub fn open(path: &Path) -> bool {
    let path: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: `path` and the verb are NUL-terminated and alive for the call.
    let result = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(path.as_ptr()),
            None,
            None,
            SW_SHOWNORMAL,
        )
    };
    // Above 32 is success; the rest are error codes.
    result.0.addr() > 32
}

/// The full path of the executable `pid` runs, or `None` when Windows won't say, as for some
/// protected and elevated processes.
pub fn executable(pid: Pid) -> Option<PathBuf> {
    // SAFETY: takes plain values; the handle it returns is closed below.
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
    let mut buffer = [0_u16; 1024];
    let mut len = u32::try_from(buffer.len()).unwrap_or(0);
    // SAFETY: `buffer` holds `len` units and outlives the call; `len` is a valid out pointer.
    let result = unsafe {
        QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            PWSTR(buffer.as_mut_ptr()),
            &raw mut len,
        )
    };
    // SAFETY: `handle` came from `OpenProcess` above and is closed once.
    let _ = unsafe { CloseHandle(handle) };
    result.ok()?;
    let path = text::from_wide(&buffer, usize::try_from(len).unwrap_or(0));
    (!path.is_empty()).then(|| PathBuf::from(path))
}

/// Whether `pid` runs elevated, as administrator. `None` when Windows won't say, which for a
/// process of the user's own means it's elevated or protected.
pub fn is_elevated(pid: Pid) -> Option<bool> {
    // SAFETY: takes plain values; the handle it returns is closed below.
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
    let mut token = HANDLE::default();
    // SAFETY: `token` is a valid out pointer; the token it gets is closed below.
    let opened = unsafe { OpenProcessToken(process, TOKEN_QUERY, &raw mut token) };
    // SAFETY: `process` came from `OpenProcess` above and is closed once.
    let _ = unsafe { CloseHandle(process) };
    opened.ok()?;
    let mut elevation = TOKEN_ELEVATION::default();
    let size = u32::try_from(size_of::<TOKEN_ELEVATION>()).ok()?;
    let mut written = 0_u32;
    // SAFETY: `elevation` is a TOKEN_ELEVATION, what TokenElevation writes, of `size` bytes, and
    // `written` is a valid out pointer.
    let read = unsafe {
        GetTokenInformation(
            token,
            TokenElevation,
            Some(std::ptr::from_mut(&mut elevation).cast::<c_void>()),
            size,
            &raw mut written,
        )
    };
    // SAFETY: `token` came from `OpenProcessToken` above and is closed once.
    let _ = unsafe { CloseHandle(token) };
    read.ok()?;
    Some(elevation.TokenIsElevated != 0)
}

/// Whether ripple can move `pid`'s windows. Windows keeps a normal process from moving an
/// elevated one's (UIPI), so an elevated app is out of reach unless ripple is elevated too.
pub fn is_within_reach(pid: Pid) -> bool {
    is_elevated(current()) == Some(true) || is_elevated(pid) == Some(false)
}

/// The executable's file name, such as `firefox.exe`, lowercased so rules match however Windows
/// spells it.
pub fn exe_name(path: &std::path::Path) -> Option<String> {
    path.file_name().map(|name| name.to_string_lossy().to_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_has_one_holder_at_a_time() {
        let name = format!("ripple-test-{}", std::process::id());
        let first = Only::claim(&name).unwrap();
        assert!(Only::claim(&name).is_none());
        drop(first);
        assert!(Only::claim(&name).is_some());
    }

    #[test]
    fn finds_its_own_executable() {
        let path = executable(current()).unwrap();
        let name = exe_name(&path).unwrap();
        assert!(std::path::Path::new(&name).extension().is_some_and(|ext| ext == "exe"));
    }

    #[test]
    fn its_own_process_is_within_reach_and_system_ones_are_not() {
        assert!(is_elevated(current()).is_some());
        assert!(is_within_reach(current()));
        // The System process, which no window of the user's belongs to.
        if is_elevated(current()) == Some(false) {
            assert!(!is_within_reach(4));
        }
    }
}

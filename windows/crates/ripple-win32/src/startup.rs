//! Starting with Windows: a value under the per-user `Run` key, which Windows runs at sign-in. It
//! needs no administrator rights and touches no one else's sign-in.

use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::System::Registry::{
    HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW,
};
use windows::core::PCWSTR;

/// Where Windows looks for what to run at sign-in, under `HKEY_CURRENT_USER`.
const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
/// The value ripple's entry goes in.
const NAME: &str = "ripple";

/// UTF-16 with a terminating NUL.
fn wide(text: &str) -> Vec<u16> { text.encode_utf16().chain([0]).collect() }

/// The command that starts `exe` at sign-in: its path, quoted for the spaces.
fn command(exe: &Path) -> Vec<u16> {
    let mut command = vec![u16::from(b'"')];
    command.extend(exe.as_os_str().encode_wide());
    command.extend([u16::from(b'"'), 0]);
    command
}

/// Whether `key` has the value `name`.
fn has(key: &str, name: &str) -> bool {
    let (key, name) = (wide(key), wide(name));
    // SAFETY: the strings are NUL-terminated and alive for the call; asking for no data only
    // checks the value is there.
    let result = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            PCWSTR(key.as_ptr()),
            PCWSTR(name.as_ptr()),
            RRF_RT_REG_SZ,
            None,
            None,
            None,
        )
    };
    result == ERROR_SUCCESS
}

/// Sets `key`'s value `name` to start `exe`, making the key if it isn't there.
fn set(key: &str, name: &str, exe: &Path) -> bool {
    let (key, name, data) = (wide(key), wide(name), command(exe));
    let Ok(len) = u32::try_from(data.len() * 2) else {
        return false;
    };
    // SAFETY: the strings are NUL-terminated and alive for the call; `data` holds `len` bytes.
    let result = unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            PCWSTR(key.as_ptr()),
            PCWSTR(name.as_ptr()),
            REG_SZ.0,
            Some(data.as_ptr().cast()),
            len,
        )
    };
    result == ERROR_SUCCESS
}

/// Removes `key`'s value `name`. Returns whether it's gone, including when it never was there.
fn remove(key: &str, name: &str) -> bool {
    let (key_wide, name_wide) = (wide(key), wide(name));
    // SAFETY: the strings are NUL-terminated and alive for the call.
    let result = unsafe {
        RegDeleteKeyValueW(
            HKEY_CURRENT_USER,
            PCWSTR(key_wide.as_ptr()),
            PCWSTR(name_wide.as_ptr()),
        )
    };
    result == ERROR_SUCCESS || !has(key, name)
}

/// Whether ripple starts at sign-in.
#[must_use]
pub fn is_on() -> bool { has(RUN, NAME) }

/// Makes `exe` start at sign-in. Returns whether Windows took it.
pub fn turn_on(exe: &Path) -> bool { set(RUN, NAME, exe) }

/// Stops ripple starting at sign-in. Returns whether it's off.
pub fn turn_off() -> bool { remove(RUN, NAME) }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_entry_turns_on_and_off() {
        // A key of the tests' own, so the real sign-in list is never touched.
        let key = r"Software\ripple-tests\Run";
        let name = format!("entry-{}", std::process::id());
        assert!(remove(key, &name));
        assert!(!has(key, &name));
        assert!(set(key, &name, Path::new(r"C:\Program Files\ripple\ripple.exe")));
        assert!(has(key, &name));
        assert!(remove(key, &name));
        assert!(!has(key, &name));
        let _ = std::process::Command::new("reg")
            .args(["delete", r"HKCU\Software\ripple-tests", "/f"])
            .output();
    }

    #[test]
    fn the_command_quotes_the_path() {
        let command = command(Path::new(r"C:\Program Files\ripple\ripple.exe"));
        let text = String::from_utf16(command.strip_suffix(&[0]).unwrap()).unwrap();
        assert_eq!(text, r#""C:\Program Files\ripple\ripple.exe""#);
    }
}

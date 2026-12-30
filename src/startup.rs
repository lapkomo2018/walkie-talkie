//! Starting together with Windows: a value under the user's `Run` key.
use anyhow::{Result, ensure};
use std::{io, path::Path, ptr::null_mut};
use windows_sys::{
    Win32::{
        Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, WIN32_ERROR},
        System::Registry::{
            HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW,
            RegSetKeyValueW,
        },
    },
    core::{PCWSTR, w},
};

/// The argument that starts the app without its window.
pub const HIDDEN: &str = "--tray";

const KEY: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
const NAME: PCWSTR = w!("walkie-talkie");

fn command(exe: &Path) -> Vec<u16> {
    format!("\"{}\" {HIDDEN}\0", exe.display())
        .encode_utf16()
        .collect()
}

/// Whether Windows starts this very file. False also after the file was moved.
pub fn enabled(exe: &Path) -> bool {
    let expected = command(exe);
    let mut value = vec![0u16; expected.len()];
    let mut bytes = size_of_val(&value[..]) as u32;
    // SAFETY: the strings end with a zero, and `bytes` is the size of `value`.
    let result = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            KEY,
            NAME,
            RRF_RT_REG_SZ,
            null_mut(),
            value.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    result == ERROR_SUCCESS && value == expected
}

pub fn set(exe: &Path, enabled: bool) -> Result<()> {
    let command = command(exe);
    // SAFETY: the strings end with a zero, and the size is that of `command`.
    let result = unsafe {
        if enabled {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                KEY,
                NAME,
                REG_SZ,
                command.as_ptr().cast(),
                size_of_val(&command[..]) as u32,
            )
        } else {
            RegDeleteKeyValueW(HKEY_CURRENT_USER, KEY, NAME)
        }
    };
    let gone = !enabled && result == ERROR_FILE_NOT_FOUND;
    ensure!(
        result == ERROR_SUCCESS || gone,
        "Could not change the startup setting: {}",
        error(result)
    );
    Ok(())
}

fn error(code: WIN32_ERROR) -> io::Error {
    io::Error::from_raw_os_error(code.cast_signed())
}

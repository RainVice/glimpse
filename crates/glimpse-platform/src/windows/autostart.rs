use std::{ffi::OsStr, os::windows::ffi::OsStrExt};

use anyhow::{Result, bail};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_SZ, RegCloseKey, RegDeleteValueW,
    RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
};
use windows_core::{PCWSTR, w};

const RUN_KEY_PATH: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
const RUN_VALUE_NAME: PCWSTR = w!("Glimpse");

pub(super) fn is_autostart_enabled() -> bool {
    let mut hkey = HKEY::default();
    // SAFETY: Read-only check under HKCU\...\Run.
    let status = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            RUN_KEY_PATH,
            None,
            KEY_QUERY_VALUE,
            &mut hkey,
        )
    };
    if status.is_err() {
        return false;
    }
    let exists = unsafe { RegQueryValueExW(hkey, RUN_VALUE_NAME, None, None, None, None).is_ok() };
    unsafe {
        let _ = RegCloseKey(hkey);
    }
    exists
}

pub(super) fn set_autostart(enabled: bool) -> Result<()> {
    let mut hkey = HKEY::default();
    // SAFETY: Writes or removes HKCU\...\Run\Glimpse for current user only.
    let status = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            RUN_KEY_PATH,
            None,
            KEY_SET_VALUE,
            &mut hkey,
        )
    };
    if status.is_err() {
        bail!("failed to open HKCU Run registry key: {status:?}");
    }

    let res = if enabled {
        let exe = std::env::current_exe()?;
        let quoted = format!("\"{}\"", exe.display());
        let wide: Vec<u16> = OsStr::new(&quoted)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let bytes =
            unsafe { std::slice::from_raw_parts(wide.as_ptr().cast::<u8>(), wide.len() * 2) };
        unsafe { RegSetValueExW(hkey, RUN_VALUE_NAME, None, REG_SZ, Some(bytes)) }
    } else {
        unsafe { RegDeleteValueW(hkey, RUN_VALUE_NAME) }
    };

    unsafe {
        let _ = RegCloseKey(hkey);
    }

    if res.is_err() {
        bail!("failed to update autostart registry value: {res:?}");
    }
    Ok(())
}

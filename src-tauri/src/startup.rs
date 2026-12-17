use crate::error::{AppError, AppResult};

const RUN_KEY_PATH: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const VALUE_NAME: &str = "AIMinMax";

#[cfg(windows)]
pub fn is_auto_start_enabled() -> bool {
    use winreg::enums::HKEY_CURRENT_USER;
    use winreg::RegKey;

    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let Ok(key) = hkcu.open_subkey(RUN_KEY_PATH) else {
        return false;
    };
    let val: Result<String, _> = key.get_value(VALUE_NAME);
    val.map(|s| !s.trim().is_empty()).unwrap_or(false)
}

#[cfg(windows)]
pub fn set_auto_start_enabled(enabled: bool) -> AppResult<()> {
    use winreg::enums::HKEY_CURRENT_USER;
    use winreg::RegKey;

    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    if enabled {
        let exe = std::env::current_exe()
            .map_err(|e| AppError::Internal(format!("Could not locate current executable: {e}")))?;
        let cmd = format!("\"{}\" --minimized", exe.display());
        let (key, _) = hkcu
            .create_subkey(RUN_KEY_PATH)
            .map_err(|e| AppError::Internal(format!("Failed to open HKCU Run key: {e}")))?;
        key.set_value(VALUE_NAME, &cmd)
            .map_err(|e| AppError::Internal(format!("Failed to set HKCU Run value: {e}")))?;
    } else if let Ok(key) = hkcu.open_subkey_with_flags(RUN_KEY_PATH, winreg::enums::KEY_SET_VALUE) {
        let _ = key.delete_value(VALUE_NAME);
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn is_auto_start_enabled() -> bool {
    false
}

#[cfg(not(windows))]
pub fn set_auto_start_enabled(_enabled: bool) -> AppResult<()> {
    Ok(())
}

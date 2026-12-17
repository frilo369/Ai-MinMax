use crate::{
    db::Provider,
    error::{AppError, AppResult},
};
use std::{path::PathBuf, process::Stdio, time::Duration};

#[allow(dead_code)]
static OPENING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[allow(dead_code)]
pub async fn open(provider: Provider, email: Option<String>) -> AppResult<String> {
    let _guard = OPENING
        .try_lock()
        .map_err(|_| AppError::Validation("Already opening a desktop app".into()))?;
    let windows = std::env::var_os("SystemRoot")
        .ok_or_else(|| AppError::Internal("Windows directory unavailable".into()))?;
    let child = tokio::process::Command::new(
        PathBuf::from(windows).join(r"System32\WindowsPowerShell\v1.0\powershell.exe"),
    )
    .args([
        "-NoProfile",
        "-NonInteractive",
        "-Command",
        include_str!("desktop.ps1"),
    ])
    .env("MINMAX_PROVIDER", provider.as_str())
    .env("MINMAX_EMAIL", email.unwrap_or_default())
    .stdin(Stdio::null())
    .stderr(Stdio::null())
    .creation_flags(0x08000000)
    .kill_on_drop(true)
    .status();
    let status = tokio::time::timeout(Duration::from_secs(16), child)
        .await
        .map_err(|_| {
            AppError::Provider("Desktop app timed out. Check its account menu.".into())
        })??;
    let result = match status.code() {
        Some(0) => "manual",
        Some(10) => "active",
        Some(11) => "selected",
        Some(12) => "signin",
        Some(13) => {
            return Err(AppError::NotFound(
                "Desktop app missing from the Windows Start menu".into(),
            ))
        }
        Some(14) => {
            return Err(AppError::Provider(
                "Desktop app did not come to the foreground. Bring it forward and retry.".into(),
            ))
        }
        _ => {
            return Err(AppError::Provider(
                "Could not open the desktop app. Check its installation.".into(),
            ))
        }
    };
    Ok(result.into())
}

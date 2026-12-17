use crate::crypto::{protect_secret, unprotect_secret};
use crate::error::{AppError, AppResult};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const AGY_KEYRING_TARGET: &str = "gemini:antigravity-unified";
const BACKUP_FILENAME: &str = "gemini-primary-backup.dpapi";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredCredential {
    pub user_name: Option<String>,
    pub blob: Vec<u8>,
    pub persist: u32,
}

#[derive(Debug, Serialize, Deserialize)]
struct PrimaryBackupPayload {
    credential: Option<StoredCredential>,
}

fn backup_path(data_dir: &Path) -> PathBuf {
    data_dir.join(BACKUP_FILENAME)
}

#[allow(dead_code)]
pub fn save_primary_backup(data_dir: &Path, cred: &Option<StoredCredential>) -> AppResult<()> {
    let payload = PrimaryBackupPayload {
        credential: cred.clone(),
    };
    let json = serde_json::to_vec(&payload)?;
    let encrypted = protect_secret(&json)?;
    let path = backup_path(data_dir);
    let tmp = data_dir.join(format!("{BACKUP_FILENAME}.tmp"));
    std::fs::write(&tmp, &encrypted)?;
    if let Err(_) = std::fs::rename(&tmp, &path) {
        std::fs::copy(&tmp, &path)?;
        let _ = std::fs::remove_file(&tmp);
    }
    Ok(())
}

pub fn clear_primary_backup(data_dir: &Path) {
    let path = backup_path(data_dir);
    if path.exists() {
        let _ = std::fs::remove_file(path);
    }
}

pub fn restore_primary_backup_if_present(data_dir: &Path) -> AppResult<bool> {
    let path = backup_path(data_dir);
    if !path.exists() {
        return Ok(false);
    }
    let encrypted = std::fs::read(&path)?;
    let decrypted = unprotect_secret(&encrypted)?;
    let payload: PrimaryBackupPayload = serde_json::from_slice(&decrypted)?;
    match payload.credential {
        Some(ref cred) => write_generic_credential(AGY_KEYRING_TARGET, cred)?,
        None => delete_generic_credential(AGY_KEYRING_TARGET)?,
    }
    clear_primary_backup(data_dir);
    Ok(true)
}

#[cfg(windows)]
pub fn read_generic_credential(target: &str) -> AppResult<Option<StoredCredential>> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::ERROR_NOT_FOUND;
    use windows::Win32::Security::Credentials::{
        CredFree, CredReadW, CREDENTIALW, CRED_TYPE_GENERIC,
    };

    let wide: Vec<u16> = OsStr::new(target).encode_wide().chain(Some(0)).collect();
    let mut ptr: *mut CREDENTIALW = std::ptr::null_mut();

    let res = unsafe { CredReadW(PCWSTR(wide.as_ptr()), CRED_TYPE_GENERIC, Some(0), &mut ptr) };
    if let Err(err) = res {
        if err.code() == ERROR_NOT_FOUND.to_hresult() {
            return Ok(None);
        }
        return Err(AppError::Crypto(format!(
            "Failed to read Windows Credential ({target}): {err}"
        )));
    }

    if ptr.is_null() {
        return Ok(None);
    }

    let out = unsafe {
        let cred = &*ptr;
        let blob = if cred.CredentialBlob.is_null() || cred.CredentialBlobSize == 0 {
            Vec::new()
        } else {
            std::slice::from_raw_parts(cred.CredentialBlob, cred.CredentialBlobSize as usize)
                .to_vec()
        };
        let user_name = if cred.UserName.is_null() {
            None
        } else {
            cred.UserName.to_string().ok().filter(|s| !s.is_empty())
        };
        let persist = cred.Persist.0;
        CredFree(ptr.cast());
        StoredCredential {
            user_name,
            blob,
            persist,
        }
    };

    Ok(Some(out))
}

#[cfg(windows)]
pub fn write_generic_credential(target: &str, cred: &StoredCredential) -> AppResult<()> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PWSTR;
    use windows::Win32::Security::Credentials::{
        CredWriteW, CREDENTIALW, CRED_FLAGS, CRED_PERSIST, CRED_TYPE_GENERIC,
    };

    let mut target_w: Vec<u16> = OsStr::new(target).encode_wide().chain(Some(0)).collect();
    let mut user_w: Option<Vec<u16>> = cred
        .user_name
        .as_deref()
        .map(|s| OsStr::new(s).encode_wide().chain(Some(0)).collect());

    let blob_size = u32::try_from(cred.blob.len())
        .map_err(|_| AppError::Crypto("Credential blob too large".into()))?;

    let mut win_cred = CREDENTIALW {
        Flags: CRED_FLAGS(0),
        Type: CRED_TYPE_GENERIC,
        TargetName: PWSTR(target_w.as_mut_ptr()),
        Comment: PWSTR::null(),
        LastWritten: Default::default(),
        CredentialBlobSize: blob_size,
        CredentialBlob: if cred.blob.is_empty() {
            std::ptr::null_mut()
        } else {
            cred.blob.as_ptr().cast_mut()
        },
        Persist: CRED_PERSIST(if cred.persist == 0 { 2 } else { cred.persist }),
        AttributeCount: 0,
        Attributes: std::ptr::null_mut(),
        TargetAlias: PWSTR::null(),
        UserName: match user_w.as_mut() {
            Some(buf) => PWSTR(buf.as_mut_ptr()),
            None => PWSTR::null(),
        },
    };

    unsafe { CredWriteW(&mut win_cred, 0) }.map_err(|e| {
        AppError::Crypto(format!("Failed to write Windows Credential ({target}): {e}"))
    })?;

    Ok(())
}

#[cfg(windows)]
pub fn delete_generic_credential(target: &str) -> AppResult<()> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::ERROR_NOT_FOUND;
    use windows::Win32::Security::Credentials::{CredDeleteW, CRED_TYPE_GENERIC};

    let wide: Vec<u16> = OsStr::new(target).encode_wide().chain(Some(0)).collect();
    let res = unsafe { CredDeleteW(PCWSTR(wide.as_ptr()), CRED_TYPE_GENERIC, Some(0)) };
    if let Err(err) = res {
        if err.code() != ERROR_NOT_FOUND.to_hresult() {
            return Err(AppError::Crypto(format!(
                "Failed to delete Windows Credential ({target}): {err}"
            )));
        }
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn read_generic_credential(_target: &str) -> AppResult<Option<StoredCredential>> {
    Ok(None)
}

#[cfg(not(windows))]
pub fn write_generic_credential(_target: &str, _cred: &StoredCredential) -> AppResult<()> {
    Ok(())
}

#[cfg(not(windows))]
pub fn delete_generic_credential(_target: &str) -> AppResult<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyring_round_trip() {
        let target = "ai-minmax:test-keyring-roundtrip";
        let _ = delete_generic_credential(target);

        let sample = StoredCredential {
            user_name: Some("tester@example.com".into()),
            blob: b"{\"token\":\"sample-roundtrip-bytes\"}".to_vec(),
            persist: 2,
        };

        write_generic_credential(target, &sample).expect("write");
        let read_back = read_generic_credential(target)
            .expect("read")
            .expect("should exist");
        assert_eq!(read_back, sample);

        delete_generic_credential(target).expect("delete");
        assert!(read_generic_credential(target).expect("read after delete").is_none());
    }

    #[test]
    fn primary_backup_dpapi_round_trip_file() {
        let dir = std::env::temp_dir().join("ai_minmax_test_backup");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let sample = Some(StoredCredential {
            user_name: Some("user@example.com".into()),
            blob: vec![1, 2, 3, 4, 5],
            persist: 2,
        });
        save_primary_backup(&dir, &sample).unwrap();
        let raw = std::fs::read(backup_path(&dir)).unwrap();
        assert!(!raw.windows(16).any(|w| w == b"user@example.com"));

        clear_primary_backup(&dir);
        assert!(!backup_path(&dir).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

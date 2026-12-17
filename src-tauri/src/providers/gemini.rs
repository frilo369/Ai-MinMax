use crate::db::{self, AccountRecord, AccountSource, NewAccountInput, Provider, UsageUpdate};
use crate::error::{AppError, AppResult};
use crate::keyring::{read_generic_credential, StoredCredential, AGY_KEYRING_TARGET};
use crate::providers::{
    label_from_email_or_fallback, now_unix, parse_rfc3339_unix, run_login_process,
};
use crate::state::{AppState, LockExt};
use crate::switcher;
use regex::Regex;
use serde::Deserialize;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::OnceLock;
use tokio::process::Command;

#[cfg(windows)]
use crate::providers::CREATE_NO_WINDOW;

const AGY_FORCE_FILE_STORAGE_ENV: &str = "AGY_CLI_FORCE_FILE_TOKEN_STORAGE";
const AGY_CLI_SUBDIR: &str = "antigravity-cli";
const AGY_UNIFIED_TOKEN_FILE: &str = "antigravity-oauth-token-unified";
const AGY_UNIFIED_SESSION_FLAG: &str = "antigravity-oauth-token-unified-session";
const AGY_LEGACY_TOKEN_FILE: &str = "antigravity-oauth-token";

pub fn resolve_agy_binary(state: &AppState) -> Option<PathBuf> {
    if let Ok(guard) = state.cached_agy_exe.guard() {
        if let Some(ref p) = *guard {
            if p.exists() {
                return Some(p.clone());
            }
        }
    }

    let mut candidates = Vec::new();
    if let Ok(p) = std::env::var("AGY_PATH") {
        if !p.trim().is_empty() {
            candidates.push(PathBuf::from(p));
        }
    }
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        candidates.push(PathBuf::from(local).join("agy").join("bin").join("agy.exe"));
    }
    if let Ok(prof) = std::env::var("USERPROFILE") {
        candidates.push(
            PathBuf::from(prof)
                .join("AppData")
                .join("Local")
                .join("agy")
                .join("bin")
                .join("agy.exe"),
        );
    }

    let found = candidates.into_iter().find(|p| p.exists()).or_else(|| {
        // Fallback to PATH lookup
        Some(PathBuf::from("agy.exe"))
    });

    if let Some(ref p) = found {
        if let Ok(mut guard) = state.cached_agy_exe.guard() {
            *guard = Some(p.clone());
        }
    }
    found
}

pub fn extract_email_from_cred_blob(blob: &[u8]) -> Option<String> {
    let parsed: Value = serde_json::from_slice(blob).ok()?;
    let email = parsed
        .get("id_token_email")
        .and_then(Value::as_str)?
        .trim();
    if email.is_empty() || !email.contains('@') {
        return None;
    }
    Some(email.to_string())
}

fn cred_blob_is_unified(blob: &[u8]) -> bool {
    let Ok(parsed) = serde_json::from_slice::<Value>(blob) else {
        return true;
    };
    !matches!(parsed.get("unified"), Some(Value::Bool(false)))
}

struct StagedAgyDir {
    root: PathBuf,
    cli_dir: PathBuf,
    token_paths: Vec<PathBuf>,
}

impl StagedAgyDir {
    fn new(data_dir: &Path, prefix: &str) -> AppResult<Self> {
        let id = uuid::Uuid::new_v4().to_string();
        let root = data_dir.join("tmp").join(format!("{prefix}-{id}"));
        let cli_dir = root.join(".gemini").join(AGY_CLI_SUBDIR);
        std::fs::create_dir_all(&cli_dir)?;
        Ok(Self {
            root,
            cli_dir,
            token_paths: Vec::new(),
        })
    }

    fn stage_credential(&mut self, cred: &StoredCredential) -> AppResult<PathBuf> {
        let token_path = if cred_blob_is_unified(&cred.blob) {
            let cli_flag = self.cli_dir.join(AGY_UNIFIED_SESSION_FLAG);
            let _ = std::fs::write(&cli_flag, b"");
            if let Some(gem_dir) = self.cli_dir.parent() {
                let legacy_flag = gem_dir.join("antigravity-unified-session");
                let _ = std::fs::write(&legacy_flag, b"");
            }
            self.cli_dir.join(AGY_UNIFIED_TOKEN_FILE)
        } else {
            self.cli_dir.join(AGY_LEGACY_TOKEN_FILE)
        };
        std::fs::write(&token_path, &cred.blob)?;
        self.token_paths.push(token_path.clone());
        Ok(token_path)
    }

    fn read_login_token_blob(&self) -> Option<Vec<u8>> {
        for name in [AGY_UNIFIED_TOKEN_FILE, AGY_LEGACY_TOKEN_FILE] {
            let path = self.cli_dir.join(name);
            if let Ok(bytes) = std::fs::read(&path) {
                if !bytes.is_empty() {
                    return Some(bytes);
                }
            }
        }
        None
    }
}

impl Drop for StagedAgyDir {
    fn drop(&mut self) {
        // Delete plaintext token files first so secrets never linger even if cli.log is briefly locked.
        let _ = std::fs::remove_file(self.cli_dir.join(AGY_UNIFIED_TOKEN_FILE));
        let _ = std::fs::remove_file(self.cli_dir.join(AGY_LEGACY_TOKEN_FILE));
        for p in &self.token_paths {
            let _ = std::fs::remove_file(p);
        }
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

pub fn cleanup_stale_staging_dirs(data_dir: &Path) {
    let tmp_dir = data_dir.join("tmp");
    let Ok(entries) = std::fs::read_dir(&tmp_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let is_agy = entry
            .file_name()
            .to_str()
            .is_some_and(|n| n.starts_with("agy-"));
        if !is_agy {
            continue;
        }
        let cli_dir = path.join(".gemini").join(AGY_CLI_SUBDIR);
        let _ = std::fs::remove_file(cli_dir.join(AGY_UNIFIED_TOKEN_FILE));
        let _ = std::fs::remove_file(cli_dir.join(AGY_LEGACY_TOKEN_FILE));
        let _ = std::fs::remove_dir_all(&path);
    }
}

fn apply_file_storage_env(cmd: &mut Command, stage_root: &Path) {
    cmd.env("USERPROFILE", stage_root);
    cmd.env("HOME", stage_root);
    cmd.env(AGY_FORCE_FILE_STORAGE_ENV, "1");
    cmd.env("AGY_CLI_DISABLE_AUTO_UPDATE", "true");
}

async fn check_login_status_in_stage(
    state: &AppState,
    stage_root: &Path,
) -> AppResult<Option<String>> {
    let exe = resolve_agy_binary(state)
        .ok_or_else(|| AppError::Provider("Antigravity CLI (agy.exe) not found".into()))?;

    let mut cmd = Command::new(&exe);
    cmd.args(["login", "--status"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    apply_file_storage_env(&mut cmd, stage_root);

    let out = tokio::time::timeout(std::time::Duration::from_secs(12), cmd.output())
        .await
        .map_err(|_| AppError::Provider("agy login --status timed out".into()))??;

    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    if !out.status.success() {
        return Ok(None);
    }
    Ok(extract_email(&combined))
}

pub async fn credential_email_or_status(
    state: &AppState,
    data_dir: &Path,
    cred: Option<&StoredCredential>,
) -> AppResult<Option<String>> {
    let Some(c) = cred else {
        return Ok(None);
    };
    if let Some(em) = extract_email_from_cred_blob(&c.blob) {
        return Ok(Some(em));
    }
    let mut stage = StagedAgyDir::new(data_dir, "agy-status")?;
    stage.stage_credential(c)?;
    check_login_status_in_stage(state, &stage.root).await
}

fn extract_email(text: &str) -> Option<String> {
    static RE: OnceLock<Option<Regex>> = OnceLock::new();
    let re = RE
        .get_or_init(|| Regex::new(r"[A-Za-z0-9._%+\-]+@[A-Za-z0-9.\-]+\.[A-Za-z]{2,}").ok())
        .as_ref()?;
    re.find(text).map(|m| m.as_str().to_string())
}

fn is_auth_error_detail(detail: &str) -> bool {
    let lower = detail.to_ascii_lowercase();
    lower.contains("not signed in")
        || lower.contains("invalid_grant")
        || lower.contains("expired or revoked")
        || lower.contains("re-authenticate")
        || lower.contains("unauthenticated")
        || lower.contains("run 'agy")
        || lower.contains("agy login")
}

fn select_usage_groups(groups: &[AgyGroup]) -> (Option<&AgyGroup>, Option<&AgyGroup>) {
    let primary_idx = groups
        .iter()
        .position(|g| {
            g.name
                .as_deref()
                .is_some_and(|n| n.to_ascii_lowercase().contains("gemini"))
        })
        .or_else(|| (!groups.is_empty()).then_some(0));
    let secondary = primary_idx.and_then(|pidx| {
        groups
            .iter()
            .enumerate()
            .find(|(idx, _)| *idx != pidx)
            .map(|(_, g)| g)
    });
    (primary_idx.map(|i| &groups[i]), secondary)
}

#[derive(Debug, Deserialize)]
struct AgyOutput {
    status: Option<String>,
    error: Option<String>,
    command: Option<AgyCommand>,
}

#[derive(Debug, Deserialize)]
struct AgyCommand {
    data: Option<AgyData>,
}

#[derive(Debug, Deserialize)]
struct AgyData {
    groups: Option<Vec<AgyGroup>>,
}

#[derive(Debug, Deserialize)]
struct AgyGroup {
    name: Option<String>,
    description: Option<String>,
    buckets: Option<Vec<AgyBucket>>,
}

#[derive(Debug, Deserialize)]
struct AgyBucket {
    name: Option<String>,
    window: Option<String>,
    remaining_fraction: Option<f64>,
    reset_time: Option<String>,
}

fn parse_agy_json(raw: &str) -> AppResult<AgyOutput> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(AppError::Provider("Empty output from agy usage --json".into()));
    }
    if let Ok(parsed) = serde_json::from_str::<AgyOutput>(trimmed) {
        return Ok(parsed);
    }
    for line in trimmed.lines().rev() {
        let s = line.trim();
        if s.starts_with('{') && s.ends_with('}') {
            if let Ok(parsed) = serde_json::from_str::<AgyOutput>(s) {
                return Ok(parsed);
            }
        }
    }
    Err(AppError::Provider(
        "Could not parse JSON output from agy usage --json".into(),
    ))
}

fn needs_auth_update(msg: impl Into<String>) -> UsageUpdate {
    UsageUpdate {
        email: None,
        plan_tier: None,
        used_5h: None,
        reset_5h_at: None,
        used_weekly: None,
        reset_weekly_at: None,
        extra_json: None,
        sync_status: "needs_auth".into(),
        sync_error: Some(msg.into()),
        synced_at: now_unix(),
        update_label_if_default: None,
    }
}

fn persist_gemini_credential(state: &AppState, account_id: &str, cred: &StoredCredential) {
    if let Ok(serialized) = serde_json::to_string(cred) {
        if let Ok(conn) = state.db.guard() {
            let _ = db::set_account_token(&conn, account_id, Some(&serialized));
        }
    }
}

async fn sync_gemini_via_file_storage(
    state: &AppState,
    data_dir: &Path,
    exe: &Path,
    record: &AccountRecord,
    account_cred: StoredCredential,
) -> AppResult<UsageUpdate> {
    let blob_email = extract_email_from_cred_blob(&account_cred.blob);
    if let (Some(expected), Some(actual)) = (record.view.email.as_deref(), blob_email.as_deref()) {
        if !expected.eq_ignore_ascii_case(actual) {
            return Ok(needs_auth_update(format!(
                "Credential signed into {actual} (expected {expected}) — click Reconnect"
            )));
        }
    }

    let mut stage = StagedAgyDir::new(data_dir, "agy-sync")?;
    let token_path = stage.stage_credential(&account_cred)?;

    let mut update = if let Some(email) = blob_email {
        fetch_usage_in_stage(exe, &stage.root, Some(email), record).await?
    } else {
        let (status_res, usage_res) = tokio::join!(
            check_login_status_in_stage(state, &stage.root),
            fetch_usage_in_stage(exe, &stage.root, None, record)
        );
        let status_email = status_res.ok().flatten();
        if let (Some(expected), Some(actual)) =
            (record.view.email.as_deref(), status_email.as_deref())
        {
            if !expected.eq_ignore_ascii_case(actual) {
                return Ok(needs_auth_update(format!(
                    "Credential signed into {actual} (expected {expected}) — click Reconnect"
                )));
            }
        }

        let mut upd = usage_res?;
        if record.view.email.is_none() {
            if let Some(em) = status_email {
                upd.update_label_if_default =
                    Some(label_from_email_or_fallback(Some(&em), &record.view.label));
                upd.email = Some(em);
            }
        }
        upd
    };

    if update.sync_status == "ok" {
        if let Ok(after_blob) = std::fs::read(&token_path) {
            if !after_blob.is_empty() && after_blob != account_cred.blob {
                let refreshed = StoredCredential {
                    user_name: account_cred.user_name.clone(),
                    blob: after_blob,
                    persist: account_cred.persist,
                };
                persist_gemini_credential(state, &record.view.id, &refreshed);
            }
        }
    }

    if record.view.email.is_none() && update.email.is_none() {
        if let Some(em) = extract_email_from_cred_blob(&account_cred.blob) {
            update.update_label_if_default =
                Some(label_from_email_or_fallback(Some(&em), &record.view.label));
            update.email = Some(em);
        }
    }

    drop(stage);
    Ok(update)
}

pub async fn sync_gemini(
    state: &AppState,
    data_dir: &Path,
    record: &AccountRecord,
) -> AppResult<UsageUpdate> {
    let exe = resolve_agy_binary(state)
        .ok_or_else(|| AppError::Provider("Antigravity CLI (agy.exe) not found".into()))?;

    let live_cred = {
        let _keyring_guard = state.gemini_keyring_lock.lock().await;
        if state.fullscreen.paused() {
            return Err(AppError::Paused);
        }
        read_generic_credential(AGY_KEYRING_TARGET)?
    };
    if state.fullscreen.paused() {
        return Err(AppError::Paused);
    }

    let live_email = credential_email_or_status(state, data_dir, live_cred.as_ref())
        .await
        .ok()
        .flatten();
    if let Some(ref em) = live_email {
        switcher::set_active_gemini_email(state, Some(em.clone()));
    } else if live_cred.is_none() {
        switcher::set_active_gemini_email(state, None);
    }

    match record.view.source_type {
        AccountSource::AgyDefault => {
            let live_matches_card = match (record.view.email.as_deref(), live_email.as_deref()) {
                (None, _) => live_cred.is_some(),
                (Some(expected), Some(actual)) => expected.eq_ignore_ascii_case(actual),
                (Some(_), None) => false,
            };

            if live_matches_card {
                if let Some(cred) = live_cred {
                    persist_gemini_credential(state, &record.view.id, &cred);
                    return sync_gemini_via_file_storage(state, data_dir, &exe, record, cred).await;
                }
            }

            if let Some(saved_cred) = record
                .decrypt_token()
                .ok()
                .flatten()
                .and_then(|raw| serde_json::from_str::<StoredCredential>(&raw).ok())
            {
                return sync_gemini_via_file_storage(state, data_dir, &exe, record, saved_cred)
                    .await;
            }

            if let (Some(expected), Some(actual)) = (record.view.email.as_deref(), live_email.as_deref()) {
                return Ok(needs_auth_update(format!(
                    "Default Antigravity CLI is signed into {actual} (expected {expected}) — click Reconnect"
                )));
            }
            Ok(needs_auth_update("Not signed in — click Reconnect"))
        }
        AccountSource::AgyIsolated => {
            let live_matches_card = matches!(
                (record.view.email.as_deref(), live_email.as_deref()),
                (Some(expected), Some(actual)) if expected.eq_ignore_ascii_case(actual)
            );
            if live_matches_card {
                if let Some(cred) = live_cred {
                    persist_gemini_credential(state, &record.view.id, &cred);
                    return sync_gemini_via_file_storage(state, data_dir, &exe, record, cred).await;
                }
            }

            let raw_tok = match record.decrypt_token().ok().flatten() {
                Some(t) if !t.trim().is_empty() => t,
                _ => {
                    return Ok(needs_auth_update("Reconnect to isolate this Gemini account"));
                }
            };
            let account_cred: StoredCredential = match serde_json::from_str(&raw_tok) {
                Ok(c) => c,
                Err(_) => {
                    return Ok(needs_auth_update("Reconnect to isolate this Gemini account"));
                }
            };

            sync_gemini_via_file_storage(state, data_dir, &exe, record, account_cred).await
        }
        _ => Err(AppError::Provider(
            "Invalid source_type for Gemini provider".into(),
        )),
    }
}

async fn fetch_usage_in_stage(
    exe: &Path,
    stage_root: &Path,
    status_email: Option<String>,
    record: &AccountRecord,
) -> AppResult<UsageUpdate> {
    let mut cmd = Command::new(exe);
    cmd.args(["usage", "--json"])
        .env("GEMINI_USAGE_SUBPROCESS", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    apply_file_storage_env(&mut cmd, stage_root);

    let out = tokio::time::timeout(std::time::Duration::from_secs(20), cmd.output())
        .await
        .map_err(|_| AppError::Provider("agy usage --json timed out".into()))??;

    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let detail = if !stderr.is_empty() { stderr } else { stdout };
        if is_auth_error_detail(&detail) {
            return Ok(needs_auth_update("Not signed in — click Reconnect"));
        }
        return Err(AppError::Provider(if detail.is_empty() {
            "agy usage failed".into()
        } else {
            detail
        }));
    }

    let raw = String::from_utf8_lossy(&out.stdout);
    let parsed = parse_agy_json(&raw)?;
    if let Some(ref st) = parsed.status {
        if st != "SUCCESS" {
            let err_msg = parsed
                .error
                .unwrap_or_else(|| format!("agy usage returned status {st}"));
            if is_auth_error_detail(&err_msg) {
                return Ok(needs_auth_update("Not signed in — click Reconnect"));
            }
            return Err(AppError::Provider(err_msg));
        }
    }

    let groups = parsed
        .command
        .and_then(|c| c.data)
        .and_then(|d| d.groups)
        .unwrap_or_default();

    let (gemini_group, secondary_group) = select_usage_groups(&groups);

    let (used_5h, reset_5h_at, used_weekly, reset_weekly_at) = match gemini_group {
        Some(g) => extract_group_buckets(g),
        None => (None, None, None, None),
    };
    let extra_json = secondary_group.map(|g| {
        let (s5, r5, sw, rw) = extract_group_buckets(g);
        json!({
            "partnerPoolName": g.name,
            "partnerUsed5h": s5,
            "partnerReset5hAt": r5,
            "partnerUsedWeekly": sw,
            "partnerResetWeeklyAt": rw,
            "partnerDescription": g.description,
        })
        .to_string()
    });

    let effective_email = if record.view.email.is_none() {
        status_email
    } else {
        None
    };

    let smart_label = effective_email
        .as_deref()
        .or(record.view.email.as_deref())
        .map(|e| label_from_email_or_fallback(Some(e), &record.view.label));

    Ok(UsageUpdate {
        email: effective_email,
        plan_tier: Some("Google".into()),
        used_5h,
        reset_5h_at,
        used_weekly,
        reset_weekly_at,
        extra_json,
        sync_status: "ok".into(),
        sync_error: None,
        synced_at: now_unix(),
        update_label_if_default: smart_label,
    })
}

fn extract_group_buckets(group: &AgyGroup) -> (Option<f64>, Option<i64>, Option<f64>, Option<i64>) {
    let mut u5 = None;
    let mut r5 = None;
    let mut uw = None;
    let mut rw = None;

    for b in group.buckets.as_deref().unwrap_or(&[]) {
        let win = b.window.as_deref().unwrap_or("").to_ascii_lowercase();
        let name = b.name.as_deref().unwrap_or("").to_ascii_lowercase();
        let rem = b.remaining_fraction.unwrap_or(1.0).clamp(0.0, 1.0);
        let used = ((1.0 - rem) * 100.0).clamp(0.0, 100.0);
        let reset = parse_rfc3339_unix(b.reset_time.as_deref());

        if win == "5h" || name.contains("five") || name.contains("5-hour") || name.contains("5h") {
            u5 = Some((used * 10.0).round() / 10.0);
            r5 = reset;
        } else if win == "weekly" || win == "7d" || name.contains("week") {
            uw = Some((used * 10.0).round() / 10.0);
            rw = reset;
        }
    }
    (u5, r5, uw, rw)
}

pub async fn discover_default_gemini(
    state: &AppState,
    data_dir: &Path,
) -> AppResult<Option<NewAccountInput>> {
    let live_cred = {
        let _keyring_guard = state.gemini_keyring_lock.lock().await;
        if state.fullscreen.paused() {
            return Err(AppError::Paused);
        }
        read_generic_credential(AGY_KEYRING_TARGET)?
    };
    if state.fullscreen.paused() {
        return Err(AppError::Paused);
    }
    let Some(email) = credential_email_or_status(state, data_dir, live_cred.as_ref()).await? else {
        return Ok(None);
    };
    switcher::set_active_gemini_email(state, Some(email.clone()));
    let label = label_from_email_or_fallback(Some(&email), "Gemini");
    Ok(Some(NewAccountInput {
        id: uuid::Uuid::new_v4().to_string(),
        provider: Provider::Gemini,
        label,
        email: Some(email),
        plan_tier: Some("Google".into()),
        source_type: AccountSource::AgyDefault,
        profile_path: None,
        accent_color: None,
        used_5h: None,
        reset_5h_at: None,
        used_weekly: None,
        reset_weekly_at: None,
        extra_json: None,
        sync_status: "idle".into(),
        sync_error: None,
    }))
}

pub async fn run_isolated_login<F>(
    state: &AppState,
    data_dir: &Path,
    login_id: &str,
    profile_dir: &Path,
    on_url: F,
) -> AppResult<(Option<String>, String)>
where
    F: FnMut(String) + Send,
{
    let exe = resolve_agy_binary(state)
        .ok_or_else(|| AppError::Provider("Antigravity CLI (agy.exe) not found".into()))?;
    std::fs::create_dir_all(profile_dir)?;

    let stage = StagedAgyDir::new(data_dir, "agy-login")?;

    let mut cmd = Command::new(&exe);
    cmd.args(["login"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    apply_file_storage_env(&mut cmd, &stage.root);

    let status = run_login_process(state, login_id, cmd, 300, "Gemini", on_url).await?;

    if !status.success() {
        return Err(AppError::Provider(
            "Gemini sign-in was cancelled or did not complete".into(),
        ));
    }

    let blob = stage.read_login_token_blob().ok_or_else(|| {
        AppError::Provider(
            "Sign-in completed but no Gemini credential was written to isolated storage".into(),
        )
    })?;
    let email = match extract_email_from_cred_blob(&blob) {
        Some(em) => Some(em),
        None => check_login_status_in_stage(state, &stage.root).await?,
    };
    let new_cred = StoredCredential {
        user_name: Some("antigravity-unified".into()),
        blob,
        persist: 2,
    };
    let serialized_cred = serde_json::to_string(&new_cred)?;
    drop(stage);
    Ok((email, serialized_cred))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_real_agy_usage_json_shape() {
        let sample = r#"{
          "status": "SUCCESS",
          "command": {
            "name": "usage",
            "data": {
              "groups": [
                {
                  "name": "Gemini Models",
                  "description": "Models within this group: Gemini 4 Neon",
                  "buckets": [
                    {
                      "name": "Weekly Limit Remaining",
                      "window": "weekly",
                      "remaining_fraction": 0.744,
                      "reset_time": "2026-12-21T12:59:24Z"
                    },
                    {
                      "name": "Five Hour Limit Remaining",
                      "window": "5h",
                      "remaining_fraction": 0.986,
                      "reset_time": "2026-12-15T10:16:48Z"
                    }
                  ]
                },
                {
                  "name": "Claude and GPT models",
                  "buckets": [
                    { "window": "weekly", "remaining_fraction": 1.0 },
                    { "window": "5h", "remaining_fraction": 1.0 }
                  ]
                }
              ]
            }
          }
        }"#;
        let parsed = parse_agy_json(sample).unwrap();
        let groups = parsed.command.unwrap().data.unwrap().groups.unwrap();
        let (u5, r5, uw, rw) = extract_group_buckets(&groups[0]);
        assert_eq!(u5, Some(1.4));
        assert!(r5.is_some());
        assert_eq!(uw, Some(25.6));
        assert!(rw.is_some());
    }

    #[test]
    fn extracts_email_and_unified_flag_from_cred_blob() {
        let unified = br#"{"id_token_email":" User@Example.com ","unified":true}"#;
        assert_eq!(
            extract_email_from_cred_blob(unified).as_deref(),
            Some("User@Example.com")
        );
        assert!(cred_blob_is_unified(unified));

        let legacy = br#"{"id_token_email":"legacy@example.com","unified":false}"#;
        assert_eq!(
            extract_email_from_cred_blob(legacy).as_deref(),
            Some("legacy@example.com")
        );
        assert!(!cred_blob_is_unified(legacy));

        assert!(cred_blob_is_unified(br#"{}"#));
        assert!(cred_blob_is_unified(b"not-json"));
        assert!(extract_email_from_cred_blob(br#"{"id_token_email":"  "}"#).is_none());
        assert!(extract_email_from_cred_blob(br#"{"id_token_email":"no-at-sign"}"#).is_none());
        assert!(extract_email_from_cred_blob(b"invalid").is_none());
    }

    #[test]
    fn staged_agy_dir_writes_and_cleans_up_on_drop() {
        let data_dir = std::env::temp_dir().join(format!(
            "aiminmax_agy_stage_{}",
            uuid::Uuid::new_v4()
        ));
        let _ = std::fs::remove_dir_all(&data_dir);

        let root_copy;
        let token_copy;
        {
            let mut stage = StagedAgyDir::new(&data_dir, "agy-test").unwrap();
            let cred = StoredCredential {
                user_name: Some("antigravity-unified".into()),
                blob: br#"{"id_token_email":"a@example.com","unified":true}"#.to_vec(),
                persist: 2,
            };
            let staged_path = stage.stage_credential(&cred).unwrap();
            assert_eq!(
                staged_path.file_name().and_then(|n| n.to_str()),
                Some(AGY_UNIFIED_TOKEN_FILE)
            );
            assert!(stage.cli_dir.join(AGY_UNIFIED_SESSION_FLAG).exists());
            assert_eq!(stage.read_login_token_blob().as_deref(), Some(cred.blob.as_slice()));
            root_copy = stage.root.clone();
            token_copy = staged_path;
            assert!(token_copy.exists());
        }
        assert!(!token_copy.exists());
        assert!(!root_copy.exists());

        {
            let mut stage = StagedAgyDir::new(&data_dir, "agy-legacy").unwrap();
            let cred = StoredCredential {
                user_name: Some("antigravity-unified".into()),
                blob: br#"{"id_token_email":"b@example.com","unified":false}"#.to_vec(),
                persist: 2,
            };
            let staged_path = stage.stage_credential(&cred).unwrap();
            assert_eq!(
                staged_path.file_name().and_then(|n| n.to_str()),
                Some(AGY_LEGACY_TOKEN_FILE)
            );
            assert!(!stage.cli_dir.join(AGY_UNIFIED_SESSION_FLAG).exists());
            assert_eq!(stage.read_login_token_blob().as_deref(), Some(cred.blob.as_slice()));
        }

        let _ = std::fs::remove_dir_all(&data_dir);
    }

    #[test]
    fn cleanup_stale_staging_dirs_only_removes_agy_dirs() {
        let data_dir = std::env::temp_dir().join(format!(
            "aiminmax_agy_cleanup_{}",
            uuid::Uuid::new_v4()
        ));
        let _ = std::fs::remove_dir_all(&data_dir);
        let stale_cli = data_dir
            .join("tmp")
            .join("agy-sync-old")
            .join(".gemini")
            .join(AGY_CLI_SUBDIR);
        let keep_dir = data_dir.join("tmp").join("other-temp-dir");
        std::fs::create_dir_all(&stale_cli).unwrap();
        std::fs::create_dir_all(&keep_dir).unwrap();
        std::fs::write(stale_cli.join(AGY_UNIFIED_TOKEN_FILE), b"secret").unwrap();
        std::fs::write(keep_dir.join("keep.txt"), b"ok").unwrap();

        cleanup_stale_staging_dirs(&data_dir);

        assert!(!data_dir.join("tmp").join("agy-sync-old").exists());
        assert!(keep_dir.join("keep.txt").exists());
        let _ = std::fs::remove_dir_all(&data_dir);
    }

    #[test]
    fn auth_error_detection_and_group_selection_avoid_duplication() {
        assert!(is_auth_error_detail("Error: not signed in; run 'agy.exe login'"));
        assert!(is_auth_error_detail("oauth2: cannot fetch token: invalid_grant"));
        assert!(is_auth_error_detail("Token expired or revoked"));
        assert!(!is_auth_error_detail("connect: connection timed out"));

        let single_partner_only = vec![AgyGroup {
            name: Some("Claude and GPT models".into()),
            description: None,
            buckets: None,
        }];
        let (pri, sec) = select_usage_groups(&single_partner_only);
        assert_eq!(
            pri.and_then(|g| g.name.as_deref()),
            Some("Claude and GPT models")
        );
        assert!(sec.is_none());

        let two_groups = vec![
            AgyGroup {
                name: Some("Claude and GPT models".into()),
                description: None,
                buckets: None,
            },
            AgyGroup {
                name: Some("Gemini Models".into()),
                description: None,
                buckets: None,
            },
        ];
        let (pri2, sec2) = select_usage_groups(&two_groups);
        assert_eq!(pri2.and_then(|g| g.name.as_deref()), Some("Gemini Models"));
        assert_eq!(
            sec2.and_then(|g| g.name.as_deref()),
            Some("Claude and GPT models")
        );
    }
}

use crate::crypto::protect_secret;
use crate::db::{self, AccountRecord, AccountSource, AccountView, Provider};
use crate::error::{AppError, AppResult};
use crate::keyring::{
    read_generic_credential, write_generic_credential, StoredCredential, AGY_KEYRING_TARGET,
};
use crate::providers::gemini;
use crate::state::{AppState, LockExt};
use base64::Engine;
use chrono::{DateTime, Local, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
use crate::providers::CREATE_NO_WINDOW;

const KEEP_BACKUPS: usize = 20;

const CLAUDE_DESKTOP_SESSION_DIRS: [&str; 5] = [
    "Network",
    "Local Storage",
    "Session Storage",
    "IndexedDB",
    "WebStorage",
];

const CLAUDE_DESKTOP_AUTH_KEYS: [&str; 6] = [
    "lastKnownAccountUuid",
    "lastActiveOrgUuid",
    "oauth:tokenCache",
    "oauth:tokenCacheV2",
    "windowSizeWasSignedIn",
    "dispatchOffAccounts",
];

const CLAUDE_TRUSTED_DEVICE_PREFIX: &str = "coworkTrustedDeviceToken:";

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SwitchAccountResult {
    pub status: String,
    pub message: String,
}

#[derive(Debug, Clone, Default)]
pub struct AccountSwitchMeta {
    pub is_active: bool,
    pub can_switch: bool,
    pub has_desktop_session: bool,
}

// -----------------------------------------------------------------------------
// Common filesystem & backup helpers

pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".into());
    let tmp = path.with_file_name(format!("{name}.aiminmax-tmp-{}", std::process::id()));
    {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
    }
    let mut res = fs::rename(&tmp, path);
    for _ in 0..10 {
        if res.is_ok() {
            break;
        }
        std::thread::sleep(Duration::from_millis(200));
        res = fs::rename(&tmp, path);
    }
    if res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    res
}

pub fn read_retry(path: &Path) -> io::Result<Option<String>> {
    let mut last: Option<io::Error> = None;
    for _ in 0..10 {
        match fs::read(path) {
            Ok(b) => return Ok(Some(String::from_utf8_lossy(&b).into_owned())),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => last = Some(e),
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    match last {
        Some(e) => Err(e),
        None => Ok(None),
    }
}

fn stamp() -> String {
    Local::now().format("%Y%m%d-%H%M%S").to_string()
}

fn unique_backup_path(dir: &Path, prefix: &str, ext: &str) -> PathBuf {
    let base = format!("{prefix}-{}", stamp());
    let suffix = if ext.is_empty() {
        String::new()
    } else {
        format!(".{ext}")
    };
    let mut candidate = dir.join(format!("{base}{suffix}"));
    let mut n = 2;
    while candidate.exists() {
        candidate = dir.join(format!("{base}-{n}{suffix}"));
        n += 1;
    }
    candidate
}

pub fn prune_backups(dir: &Path, prefix: &str, keep: usize) {
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<(String, PathBuf)> = rd
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with(prefix) {
                Some((name, e.path()))
            } else {
                None
            }
        })
        .collect();
    entries.sort_by(|a, b| b.0.cmp(&a.0));
    for (_, path) in entries.into_iter().skip(keep) {
        if path.is_dir() {
            let _ = fs::remove_dir_all(&path);
        } else {
            let _ = fs::remove_file(&path);
        }
    }
}

pub fn copy_dir_recursive(src: &Path, dst: &Path) -> io::Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let ty = entry.file_type()?;
        let from = entry.path();
        let to = dst.join(entry.file_name());
        if ty.is_dir() {
            copy_dir_recursive(&from, &to)?;
        } else if ty.is_file() {
            fs::copy(&from, &to)?;
        }
    }
    Ok(())
}

pub fn remove_dir_retry(dir: &Path) -> io::Result<()> {
    if !dir.exists() {
        return Ok(());
    }
    let mut res = fs::remove_dir_all(dir);
    for _ in 0..5 {
        if res.is_ok() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(120));
        res = fs::remove_dir_all(dir);
    }
    res
}

pub fn replace_dir_clean(src: &Path, dst: &Path) -> io::Result<()> {
    remove_dir_retry(dst)?;
    copy_dir_recursive(src, dst)
}

fn paths_equal(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| {
        p.to_string_lossy()
            .replace('/', "\\")
            .trim_end_matches('\\')
            .to_ascii_lowercase()
    };
    norm(a) == norm(b)
}

fn sanitize_filename_segment(raw: &str) -> String {
    raw.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '@' | '.' | '_' | '-') {
                c
            } else {
                '_'
            }
        })
        .collect()
}

// -----------------------------------------------------------------------------
// Windows process inspection, termination, and app launch

#[derive(Clone, Debug)]
pub struct Proc {
    pub pid: u32,
    pub name: String,
    pub path: Option<String>,
}

pub fn is_codex_proc(name: &str, path: Option<&str>) -> bool {
    let lower = name.to_ascii_lowercase();
    if lower == "codex-windows-sandbox-service.exe" {
        return false;
    }
    lower == "codex.exe"
        || path.is_some_and(|p| p.to_ascii_lowercase().contains(r"\windowsapps\openai.codex_"))
}

pub fn is_antigravity_proc(name: &str, path: Option<&str>) -> bool {
    let lower = name.to_ascii_lowercase();
    if lower == "agy.exe" {
        return true;
    }
    path.is_some_and(|p| {
        let lp = p.to_ascii_lowercase();
        lp.contains(r"\programs\antigravity\") || lp.contains(r"\.gemini\antigravity\")
    })
}

pub fn is_claude_desktop_proc(_name: &str, path: Option<&str>) -> bool {
    // Only match the MSIX Claude Desktop app under WindowsApps\Claude_*, never the CLI claude.exe.
    path.is_some_and(|p| p.to_ascii_lowercase().contains(r"\windowsapps\claude_"))
}

#[cfg(windows)]
fn from_wide_buf(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

#[cfg(windows)]
fn process_path(pid: u32) -> Option<String> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
        PROCESS_QUERY_LIMITED_INFORMATION,
    };

    unsafe {
        let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return None;
        };
        let mut buf = vec![0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            h,
            PROCESS_NAME_WIN32,
            windows::core::PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .is_ok();
        let _ = CloseHandle(h);
        ok.then(|| from_wide_buf(&buf[..len as usize]))
    }
}

#[cfg(windows)]
pub fn list_processes() -> Vec<Proc> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };

    let mut out = Vec::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return out;
        };
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        if Process32FirstW(snap, &mut entry).is_ok() {
            loop {
                out.push(Proc {
                    pid: entry.th32ProcessID,
                    name: from_wide_buf(&entry.szExeFile),
                    path: process_path(entry.th32ProcessID),
                });
                if Process32NextW(snap, &mut entry).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
    }
    out
}

#[cfg(not(windows))]
pub fn list_processes() -> Vec<Proc> {
    Vec::new()
}

#[cfg(windows)]
fn terminate_pids(pick: &impl Fn(&Proc) -> bool, first: &impl Fn(&Proc) -> bool) -> Vec<u32> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{OpenProcess, TerminateProcess, PROCESS_TERMINATE};

    let me = std::process::id();
    let mut procs: Vec<Proc> = list_processes()
        .into_iter()
        .filter(|p| p.pid != me && pick(p))
        .collect();
    procs.sort_by_key(|p| !first(p));
    let mut ended = Vec::new();
    for p in procs {
        unsafe {
            if let Ok(h) = OpenProcess(PROCESS_TERMINATE, false, p.pid) {
                if TerminateProcess(h, 1).is_ok() {
                    ended.push(p.pid);
                }
                let _ = CloseHandle(h);
            }
        }
    }
    ended
}

#[cfg(not(windows))]
fn terminate_pids(_pick: &impl Fn(&Proc) -> bool, _first: &impl Fn(&Proc) -> bool) -> Vec<u32> {
    Vec::new()
}

pub fn force_quit_where(
    pick: impl Fn(&Proc) -> bool,
    first: impl Fn(&Proc) -> bool,
    timeout: Duration,
) -> Result<usize, Vec<String>> {
    const ROUND: Duration = Duration::from_millis(300);
    const GONE_FOR: Duration = Duration::from_millis(900);

    let me = std::process::id();
    let deadline = Instant::now() + timeout;
    let mut ended = std::collections::BTreeSet::new();
    let mut gone_since: Option<Instant> = None;

    loop {
        ended.extend(terminate_pids(&pick, &first));
        std::thread::sleep(ROUND);
        let left: Vec<String> = list_processes()
            .into_iter()
            .filter(|p| p.pid != me && pick(p))
            .map(|p| p.name)
            .collect();
        if left.is_empty() {
            if gone_since.get_or_insert_with(Instant::now).elapsed() >= GONE_FOR {
                return Ok(ended.len());
            }
        } else {
            gone_since = None;
            if Instant::now() >= deadline {
                let mut left = left;
                left.sort_by_key(|n| n.to_ascii_lowercase());
                left.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
                return Err(left);
            }
        }
    }
}

async fn force_quit_blocking(
    label: &'static str,
    pick: fn(&str, Option<&str>) -> bool,
    first_name: &'static str,
) -> AppResult<usize> {
    tokio::task::spawn_blocking(move || {
        force_quit_where(
            |p| pick(&p.name, p.path.as_deref()),
            |p| p.name.eq_ignore_ascii_case(first_name),
            Duration::from_secs(10),
        )
        .map_err(|left| {
            AppError::Provider(format!(
                "{label} is still running ({}). Close it from the system tray and retry.",
                left.join(", ")
            ))
        })
    })
    .await
    .map_err(|e| AppError::Internal(format!("Process shutdown task failed: {e}")))?
}

#[cfg(windows)]
fn lookup_app_family_name(prefix: &str, fallback: &str) -> String {
    use winreg::enums::HKEY_CURRENT_USER;
    use winreg::RegKey;

    let key_path = r"Software\Classes\Local Settings\Software\Microsoft\Windows\CurrentVersion\AppModel\Repository\Packages";
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let Ok(key) = hkcu.open_subkey(key_path) else {
        return fallback.to_string();
    };
    let mut best = None;
    for sub in key.enum_keys().flatten() {
        if let (Some(rest), Some((_, publisher))) = (sub.strip_prefix(prefix), sub.rsplit_once("__"))
        {
            if rest.chars().next().is_some_and(|c| c.is_ascii_digit()) {
                let stem = prefix.trim_end_matches('_');
                best = Some(format!("{stem}_{publisher}"));
            }
        }
    }
    best.unwrap_or_else(|| fallback.to_string())
}

#[cfg(not(windows))]
fn lookup_app_family_name(_prefix: &str, fallback: &str) -> String {
    fallback.to_string()
}

pub fn codex_family_name() -> String {
    lookup_app_family_name("OpenAI.Codex_", "OpenAI.Codex_2p2nqsd0c76g0")
}

pub fn claude_family_name() -> String {
    lookup_app_family_name("Claude_", "Claude_pzs8sxrjxfjjc")
}

fn spawn_shell_app(aumid: &str, label: &str) -> AppResult<()> {
    #[cfg(windows)]
    {
        let target = format!(r"shell:AppsFolder\{aumid}");
        let mut cmd = std::process::Command::new("explorer.exe");
        cmd.arg(target)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW);
        cmd.spawn()
            .map_err(|e| AppError::Provider(format!("Could not open {label}: {e}")))?;
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = (aumid, label);
        Ok(())
    }
}

pub fn launch_codex() -> AppResult<()> {
    let aumid = format!("{}!App", codex_family_name());
    spawn_shell_app(&aumid, "Codex")
}

pub fn launch_claude() -> AppResult<()> {
    let aumid = format!("{}!Claude", claude_family_name());
    spawn_shell_app(&aumid, "Claude Desktop")
}

pub fn launch_antigravity() -> AppResult<()> {
    if spawn_shell_app("electron.app.Antigravity", "Antigravity").is_ok() {
        return Ok(());
    }
    #[cfg(windows)]
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        let exe = PathBuf::from(local)
            .join("Programs")
            .join("antigravity")
            .join("Antigravity.exe");
        if exe.exists() {
            let mut cmd = std::process::Command::new(exe);
            cmd.stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .creation_flags(CREATE_NO_WINDOW);
            cmd.spawn()
                .map_err(|e| AppError::Provider(format!("Could not open Antigravity: {e}")))?;
            return Ok(());
        }
    }
    Err(AppError::Provider("Could not launch Antigravity".into()))
}

// -----------------------------------------------------------------------------
// Codex / ChatGPT Auth & Switcher

#[derive(Clone, Debug)]
pub struct CodexAuthInfo {
    pub email: String,
    pub account_id: Option<String>,
    pub plan: Option<String>,
    pub last_refresh: Option<DateTime<Utc>>,
    pub raw: String,
}

impl CodexAuthInfo {
    pub fn refreshed_key(&self) -> i64 {
        self.last_refresh
            .and_then(|t| t.timestamp_nanos_opt())
            .unwrap_or(i64::MIN)
    }

    pub fn same_account(&self, other: &CodexAuthInfo) -> bool {
        self.email == other.email
            && match (&self.account_id, &other.account_id) {
                (Some(a), Some(b)) => a == b,
                _ => true,
            }
    }
}

fn usable_email(email: &str) -> bool {
    !email.is_empty()
        && email.len() <= 200
        && !email.starts_with('.')
        && !email.ends_with('.')
        && email.contains('@')
        && !email
            .chars()
            .any(|c| c.is_control() || r#"<>:"/\|?*~"#.contains(c) || c.is_whitespace())
}

pub fn parse_codex_auth(raw: &str) -> Option<CodexAuthInfo> {
    let j: Value = serde_json::from_str(raw.trim_start_matches('\u{feff}')).ok()?;
    let tokens = j.get("tokens")?;
    let id_token = tokens.get("id_token")?.as_str()?;
    tokens
        .get("refresh_token")?
        .as_str()
        .filter(|s| !s.is_empty())?;
    let payload = id_token.split('.').nth(1)?;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload.trim_end_matches('='))
        .ok()?;
    let claims: Value = serde_json::from_slice(&bytes).ok()?;
    let email = claims.get("email")?.as_str()?.trim().to_ascii_lowercase();
    if !usable_email(&email) {
        return None;
    }
    let auth_claims = claims.get("https://api.openai.com/auth");
    let plan = auth_claims
        .and_then(|a| a.get("chatgpt_plan_type"))
        .or_else(|| claims.get("chatgpt_plan_type"))
        .and_then(Value::as_str)
        .map(str::to_string);
    let account_id = tokens
        .get("account_id")
        .and_then(Value::as_str)
        .or_else(|| {
            auth_claims
                .and_then(|a| a.get("chatgpt_account_id"))
                .and_then(Value::as_str)
        })
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let last_refresh = j
        .get("last_refresh")
        .and_then(Value::as_str)
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|t| t.with_timezone(&Utc));

    Some(CodexAuthInfo {
        email,
        account_id,
        plan,
        last_refresh,
        raw: raw.to_string(),
    })
}

pub fn read_codex_auth(path: &Path) -> Option<CodexAuthInfo> {
    read_retry(path)
        .ok()
        .flatten()
        .and_then(|raw| parse_codex_auth(&raw))
}

pub fn default_codex_home() -> Option<PathBuf> {
    if let Ok(custom) = std::env::var("CODEX_HOME") {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            return Some(PathBuf::from(trimmed));
        }
    }
    std::env::var("USERPROFILE")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(|prof| PathBuf::from(prof).join(".codex"))
}

pub fn codex_accounts_vault_dir() -> Option<PathBuf> {
    std::env::var("USERPROFILE")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(|prof| PathBuf::from(prof).join("CodexAccounts").join("vault"))
}

pub fn isolated_codex_profile_dir(data_dir: &Path, account_id: &str) -> PathBuf {
    data_dir.join("profiles").join("codex").join(account_id)
}

pub fn ensure_codex_profile_config(dir: &Path) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    let cfg = dir.join("config.toml");
    if !cfg.exists() {
        fs::write(cfg, "cli_auth_credentials_store = \"file\"\n")?;
    }
    Ok(())
}

pub fn check_codex_config_store(codex_home: &Path) -> AppResult<()> {
    let cfg_path = codex_home.join("config.toml");
    let Some(text) = read_retry(&cfg_path).ok().flatten() else {
        return Ok(());
    };
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or("").trim();
        if let Some(rest) = line.strip_prefix("cli_auth_credentials_store") {
            let Some(rhs) = rest.trim_start().strip_prefix('=') else {
                continue;
            };
            let value = rhs.trim().trim_matches(|c| c == '"' || c == '\'');
            if value != "file" {
                return Err(AppError::Provider(format!(
                    "Codex is configured with cli_auth_credentials_store = \"{value}\" in {}. Set it to \"file\" to switch accounts.",
                    cfg_path.display()
                )));
            }
            return Ok(());
        }
    }
    Ok(())
}

/// Saves `info` into `dest_dir/auth.json` only if missing or newer (`last_refresh`).
/// Returns `Ok(true)` if the file was written/updated.
pub fn save_newer_codex_auth(dest_dir: &Path, info: &CodexAuthInfo) -> AppResult<bool> {
    ensure_codex_profile_config(dest_dir)?;
    let auth_path = dest_dir.join("auth.json");
    if let Some(existing) = read_codex_auth(&auth_path) {
        if existing.raw == info.raw {
            return Ok(false);
        }
        if existing.same_account(info) && existing.refreshed_key() > info.refreshed_key() {
            return Ok(false);
        }
    }
    write_atomic(&auth_path, info.raw.as_bytes())?;
    Ok(true)
}

fn backup_codex_auth(data_dir: &Path, raw: &str) {
    let dir = data_dir.join("backups").join("codex");
    if fs::create_dir_all(&dir).is_ok() {
        let dest = unique_backup_path(&dir, "auth", "json");
        let _ = write_atomic(&dest, raw.as_bytes());
        prune_backups(&dir, "auth-", KEEP_BACKUPS);
    }
}

fn collect_vault_codex_candidates() -> Vec<CodexAuthInfo> {
    let Some(vault) = codex_accounts_vault_dir() else {
        return Vec::new();
    };
    let Ok(rd) = fs::read_dir(vault) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in rd.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
        if !name.ends_with(".auth.json") {
            continue;
        }
        if let Some(info) = read_codex_auth(&path) {
            out.push(info);
        }
    }
    out
}

pub fn resolve_freshest_codex_auth_for_view(
    data_dir: &Path,
    default_home: Option<&Path>,
    vault_entries: &[CodexAuthInfo],
    view: &AccountView,
) -> Option<CodexAuthInfo> {
    let email_target = view
        .email
        .as_deref()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());

    let own_profile = view
        .profile_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .filter(|p| !default_home.is_some_and(|def| paths_equal(p, def)));

    let own_profile_info = own_profile
        .as_ref()
        .and_then(|p| read_codex_auth(&p.join("auth.json")));

    let isolated_dir = isolated_codex_profile_dir(data_dir, &view.id);
    let isolated_info = read_codex_auth(&isolated_dir.join("auth.json"));

    // Determine the expected email and optional workspace account_id for this card.
    let anchor_info = own_profile_info.as_ref().or(isolated_info.as_ref());
    let expected_email = email_target.or_else(|| anchor_info.map(|a| a.email.clone()))?;
    let expected_ws = anchor_info.and_then(|a| a.account_id.clone());

    let matches_card = |info: &CodexAuthInfo| -> bool {
        if info.email != expected_email {
            return false;
        }
        match (&expected_ws, &info.account_id) {
            (Some(a), Some(b)) => a == b,
            _ => true,
        }
    };

    let mut candidates: Vec<CodexAuthInfo> = Vec::new();
    if let Some(info) = own_profile_info {
        if matches_card(&info) {
            candidates.push(info);
        }
    }
    if let Some(info) = isolated_info {
        if matches_card(&info) {
            candidates.push(info);
        }
    }
    if let Some(def) = default_home {
        if let Some(info) = read_codex_auth(&def.join("auth.json")) {
            if matches_card(&info) {
                candidates.push(info);
            }
        }
    }
    // Check fallback unmapped codex vault inside AI MinMax data_dir
    let local_vault_dir = data_dir.join("vault").join("codex");
    if let Ok(rd) = fs::read_dir(&local_vault_dir) {
        for entry in rd.flatten() {
            if let Some(info) = read_codex_auth(&entry.path()) {
                if matches_card(&info) {
                    candidates.push(info);
                }
            }
        }
    }
    for info in vault_entries {
        if matches_card(info) {
            candidates.push(info.clone());
        }
    }

    candidates
        .into_iter()
        .max_by_key(|c| c.refreshed_key())
}

pub fn resolve_freshest_codex_auth_with_paths(
    data_dir: &Path,
    default_home: Option<&Path>,
    vault_entries: &[CodexAuthInfo],
    record: &AccountRecord,
) -> Option<CodexAuthInfo> {
    resolve_freshest_codex_auth_for_view(data_dir, default_home, vault_entries, &record.view)
}

pub fn resolve_freshest_codex_auth(data_dir: &Path, record: &AccountRecord) -> Option<CodexAuthInfo> {
    let default_home = default_codex_home();
    let vault = collect_vault_codex_candidates();
    resolve_freshest_codex_auth_with_paths(data_dir, default_home.as_deref(), &vault, record)
}

fn find_codex_owner_view<'a>(
    views: &'a [AccountView],
    default_home: &Path,
    info: &CodexAuthInfo,
) -> Option<&'a AccountView> {
    // 1. Exact workspace + email match via each card's own isolated profile auth.json
    for v in views {
        if v.provider != Provider::Chatgpt {
            continue;
        }
        if let Some(ref p) = v.profile_path {
            let path = Path::new(p);
            if !paths_equal(path, default_home) {
                if let Some(card_auth) = read_codex_auth(&path.join("auth.json")) {
                    if card_auth.same_account(info) {
                        return Some(v);
                    }
                }
            }
        }
    }
    // 2. Fallback: match by email among non-default cards first, then any ChatGPT card
    views
        .iter()
        .filter(|v| v.provider == Provider::Chatgpt)
        .filter(|v| {
            v.email
                .as_deref()
                .is_some_and(|e| e.eq_ignore_ascii_case(&info.email))
        })
        .min_by_key(|v| {
            let is_default = v
                .profile_path
                .as_deref()
                .is_some_and(|p| paths_equal(Path::new(p), default_home));
            u8::from(is_default)
        })
}

fn find_codex_owner_record<'a>(
    records: &'a [AccountRecord],
    default_home: &Path,
    info: &CodexAuthInfo,
) -> Option<&'a AccountRecord> {
    // 1. Exact workspace + email match via each card's own isolated profile auth.json
    for r in records {
        if r.view.provider != Provider::Chatgpt {
            continue;
        }
        if let Some(ref p) = r.view.profile_path {
            let path = Path::new(p);
            if !paths_equal(path, default_home) {
                if let Some(card_auth) = read_codex_auth(&path.join("auth.json")) {
                    if card_auth.same_account(info) {
                        return Some(r);
                    }
                }
            }
        }
    }
    // 2. Fallback: match by email among non-default cards first, then any ChatGPT card
    records
        .iter()
        .filter(|r| r.view.provider == Provider::Chatgpt)
        .filter(|r| {
            r.view
                .email
                .as_deref()
                .is_some_and(|e| e.eq_ignore_ascii_case(&info.email))
        })
        .min_by_key(|r| {
            let is_default = r
                .view
                .profile_path
                .as_deref()
                .is_some_and(|p| paths_equal(Path::new(p), default_home));
            u8::from(is_default)
        })
}

fn save_outgoing_codex_to_store(
    state: &AppState,
    default_home: &Path,
    outgoing: &CodexAuthInfo,
) -> AppResult<()> {
    backup_codex_auth(&state.data_dir, &outgoing.raw);

    let records = {
        let conn = state.db.guard()?;
        db::list_accounts(&conn)?
    };

    if let Some(owner) = find_codex_owner_record(&records, default_home, outgoing) {
        let iso_dir = match owner.view.profile_path.as_deref() {
            Some(p) if !p.trim().is_empty() && !paths_equal(Path::new(p), default_home) => {
                PathBuf::from(p)
            }
            _ => isolated_codex_profile_dir(&state.data_dir, &owner.view.id),
        };
        save_newer_codex_auth(&iso_dir, outgoing)?;
        if owner
            .view
            .profile_path
            .as_deref()
            .is_none_or(|p| paths_equal(Path::new(p), default_home))
        {
            let iso_str = iso_dir.to_string_lossy().to_string();
            let conn = state.db.guard()?;
            let _ = db::update_account_profile_path(&conn, &owner.view.id, &iso_str);
        }
    } else {
        let fallback_dir = state.data_dir.join("vault").join("codex");
        fs::create_dir_all(&fallback_dir)?;
        let ws = outgoing
            .account_id
            .as_deref()
            .map(|id| {
                format!(
                    "~{}",
                    id.chars()
                        .filter(|c| c.is_ascii_alphanumeric())
                        .take(8)
                        .collect::<String>()
                        .to_ascii_lowercase()
                )
            })
            .unwrap_or_default();
        let file = fallback_dir.join(format!(
            "{}{}.auth.json",
            sanitize_filename_segment(&outgoing.email),
            ws
        ));
        let should_write = match read_codex_auth(&file) {
            Some(existing) => outgoing.refreshed_key() >= existing.refreshed_key(),
            None => true,
        };
        if should_write {
            write_atomic(&file, outgoing.raw.as_bytes())?;
        }
    }
    Ok(())
}

/// Core testable Codex file swap between `codex_home/auth.json` and `target_auth`.
pub fn swap_codex_auth_files(
    codex_home: &Path,
    backup_dir: &Path,
    target_auth: &CodexAuthInfo,
) -> AppResult<()> {
    let auth_path = codex_home.join("auth.json");
    if let Some(raw) = read_retry(&auth_path)? {
        fs::create_dir_all(backup_dir)?;
        let backup = unique_backup_path(backup_dir, "auth", "json");
        write_atomic(&backup, raw.as_bytes())?;
        prune_backups(backup_dir, "auth-", KEEP_BACKUPS);
    }
    write_atomic(&auth_path, target_auth.raw.as_bytes())?;
    let verified = read_codex_auth(&auth_path).ok_or_else(|| {
        AppError::Provider(
            "Verification failed: auth.json could not be read back after switching.".into(),
        )
    })?;
    if !verified.same_account(target_auth) {
        return Err(AppError::Provider(
            "Verification failed: auth.json does not contain the target account.".into(),
        ));
    }
    Ok(())
}

pub async fn switch_codex(state: &AppState, record: &AccountRecord) -> AppResult<SwitchAccountResult> {
    let codex_home = default_codex_home()
        .ok_or_else(|| AppError::Internal("Could not resolve USERPROFILE/.codex".into()))?;
    check_codex_config_store(&codex_home)?;

    let target = resolve_freshest_codex_auth(&state.data_dir, record).ok_or_else(|| {
        AppError::Provider(
            "No saved Codex login for this card. Click Reconnect or Scan PC first.".into(),
        )
    })?;

    let live_auth_path = codex_home.join("auth.json");
    if let Some(current) = read_codex_auth(&live_auth_path) {
        if current.same_account(&target) {
            // Keep isolated profile mirrored to the newest tokens and launch/focus Codex.
            let iso_dir = isolated_codex_profile_dir(&state.data_dir, &record.view.id);
            let _ = save_newer_codex_auth(&iso_dir, &current);
            if record
                .view
                .profile_path
                .as_deref()
                .is_none_or(|p| paths_equal(Path::new(p), &codex_home))
            {
                let iso_str = iso_dir.to_string_lossy().to_string();
                if let Ok(conn) = state.db.guard() {
                    let _ = db::update_account_profile_path(&conn, &record.view.id, &iso_str);
                }
            }
            launch_codex()?;
            return Ok(SwitchAccountResult {
                status: "active".into(),
                message: format!("{} is already active in Codex.", record.view.label),
            });
        }
    }

    force_quit_blocking("Codex", is_codex_proc, "ChatGPT.exe").await?;

    // Re-read after quit in case Codex flushed refreshed tokens while exiting.
    if let Some(outgoing) = read_codex_auth(&live_auth_path) {
        save_outgoing_codex_to_store(state, &codex_home, &outgoing)?;
    }

    // Re-resolve target after saving outgoing (handles edge cases cleanly).
    let fresh_target =
        resolve_freshest_codex_auth(&state.data_dir, record).unwrap_or(target);
    let iso_dir = match record.view.profile_path.as_deref() {
        Some(p) if !p.trim().is_empty() && !paths_equal(Path::new(p), &codex_home) => {
            PathBuf::from(p)
        }
        _ => isolated_codex_profile_dir(&state.data_dir, &record.view.id),
    };
    save_newer_codex_auth(&iso_dir, &fresh_target)?;
    if record
        .view
        .profile_path
        .as_deref()
        .is_none_or(|p| paths_equal(Path::new(p), &codex_home))
    {
        let iso_str = iso_dir.to_string_lossy().to_string();
        if let Ok(conn) = state.db.guard() {
            let _ = db::update_account_profile_path(&conn, &record.view.id, &iso_str);
        }
    }

    let backup_dir = state.data_dir.join("backups").join("codex");
    swap_codex_auth_files(&codex_home, &backup_dir, &fresh_target)?;
    launch_codex()?;

    Ok(SwitchAccountResult {
        status: "switched".into(),
        message: format!(
            "Switched Codex to {} ({}).",
            record.view.label, fresh_target.email
        ),
    })
}

// -----------------------------------------------------------------------------
// Antigravity / Gemini Switcher

fn antigravity_app_storage_path() -> Option<PathBuf> {
    std::env::var("APPDATA")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(|ad| PathBuf::from(ad).join("Antigravity").join("app_storage.json"))
}

pub fn read_antigravity_last_login_email() -> Option<String> {
    let path = antigravity_app_storage_path()?;
    let raw = fs::read_to_string(path).ok()?;
    let val: Value = serde_json::from_str(&raw).ok()?;
    val.get("agy.onboarding.lastLoginUsername")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn update_antigravity_last_login_email(email: &str) {
    let Some(path) = antigravity_app_storage_path() else {
        return;
    };
    let Ok(raw) = fs::read_to_string(&path) else {
        return;
    };
    let Ok(mut obj) = serde_json::from_str::<Map<String, Value>>(&raw) else {
        return;
    };
    obj.insert(
        "agy.onboarding.lastLoginUsername".into(),
        Value::String(email.to_string()),
    );
    if let Ok(bytes) = serde_json::to_vec_pretty(&obj) {
        let _ = write_atomic(&path, &bytes);
    }
}

fn backup_gemini_credential(data_dir: &Path, cred: &StoredCredential) {
    let dir = data_dir.join("backups").join("gemini");
    if fs::create_dir_all(&dir).is_ok() {
        if let Ok(json) = serde_json::to_vec(cred) {
            if let Ok(enc) = protect_secret(&json) {
                let dest = unique_backup_path(&dir, "cred", "dpapi");
                let _ = write_atomic(&dest, &enc);
                prune_backups(&dir, "cred-", KEEP_BACKUPS);
            }
        }
    }
}

pub fn set_active_gemini_email(state: &AppState, email: Option<String>) {
    if let Ok(mut guard) = state.active_gemini_email.guard() {
        *guard = email
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
    }
}

fn read_cached_gemini_email(state: &AppState) -> Option<String> {
    state
        .active_gemini_email
        .guard()
        .ok()
        .and_then(|g| g.clone())
        .or_else(read_antigravity_last_login_email)
}

fn save_outgoing_gemini_to_store(
    state: &AppState,
    email_opt: Option<&str>,
    outgoing_cred: &StoredCredential,
) {
    backup_gemini_credential(&state.data_dir, outgoing_cred);
    if let Ok(serialized) = serde_json::to_string(outgoing_cred) {
        if let Some(out_email) = email_opt {
            let owner_id = state
                .db
                .guard()
                .ok()
                .and_then(|conn| {
                    db::find_account_by_provider_email(&conn, Provider::Gemini, out_email)
                        .ok()
                        .flatten()
                });
            if let Some(id) = owner_id {
                if let Ok(conn) = state.db.guard() {
                    let _ = db::set_account_token(&conn, &id, Some(&serialized));
                }
            } else {
                let vault_dir = state.data_dir.join("vault").join("gemini");
                if fs::create_dir_all(&vault_dir).is_ok() {
                    if let Ok(enc) = protect_secret(serialized.as_bytes()) {
                        let dest = vault_dir.join(format!(
                            "{}.dpapi",
                            sanitize_filename_segment(&out_email.to_ascii_lowercase())
                        ));
                        let _ = write_atomic(&dest, &enc);
                    }
                }
            }
        }
    }
}

pub async fn switch_gemini(state: &AppState, record: &AccountRecord) -> AppResult<SwitchAccountResult> {
    let _keyring_guard = state.gemini_keyring_lock.lock().await;

    let current_cred = read_generic_credential(AGY_KEYRING_TARGET)?;
    let current_email = gemini::credential_email_or_status(
        state,
        &state.data_dir,
        current_cred.as_ref(),
    )
    .await
    .ok()
    .flatten();
    if current_email.is_some() {
        set_active_gemini_email(state, current_email.clone());
    }

    if let (Some(ref cur_em), Some(ref target_em)) = (&current_email, &record.view.email) {
        if cur_em.eq_ignore_ascii_case(target_em) {
            // Persist current credential to DB so future switches away & back keep this account.
            if let Some(ref cred) = current_cred {
                if let Ok(serialized) = serde_json::to_string(cred) {
                    if let Ok(conn) = state.db.guard() {
                        let _ = db::set_account_token(&conn, &record.view.id, Some(&serialized));
                    }
                }
            }
            launch_antigravity()?;
            return Ok(SwitchAccountResult {
                status: "active".into(),
                message: format!("{} is already active in Antigravity.", record.view.label),
            });
        }
    }

    let raw_tok = record
        .decrypt_token()
        .ok()
        .flatten()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| {
            AppError::Provider(
                "No saved Antigravity login for this account yet. Click Reconnect in the card menu to save it.".into(),
            )
        })?;
    let target_cred: StoredCredential = serde_json::from_str(&raw_tok).map_err(|_| {
        AppError::Provider(
            "Saved Antigravity credential is invalid. Click Reconnect in the card menu.".into(),
        )
    })?;

    if let (Some(expected), Some(actual)) = (
        record.view.email.as_deref(),
        gemini::extract_email_from_cred_blob(&target_cred.blob).as_deref(),
    ) {
        if !expected.eq_ignore_ascii_case(actual) {
            return Err(AppError::Provider(format!(
                "Saved Antigravity credential belongs to {actual} (expected {expected}). Click Reconnect in the card menu."
            )));
        }
    }

    // Save outgoing credential before touching keyring or closing Antigravity.
    if let Some(ref outgoing_cred) = current_cred {
        save_outgoing_gemini_to_store(state, current_email.as_deref(), outgoing_cred);
    }

    force_quit_blocking("Antigravity", is_antigravity_proc, "Antigravity.exe").await?;

    // Re-read after quit in case Antigravity flushed refreshed tokens on exit.
    if let Ok(Some(post_quit_cred)) = read_generic_credential(AGY_KEYRING_TARGET) {
        let post_email = gemini::extract_email_from_cred_blob(&post_quit_cred.blob);
        let same_owner = match (&current_email, &post_email) {
            (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
            (None, Some(_)) => true,
            _ => false,
        };
        if same_owner && current_cred.as_ref() != Some(&post_quit_cred) {
            save_outgoing_gemini_to_store(
                state,
                post_email.as_deref().or(current_email.as_deref()),
                &post_quit_cred,
            );
        }
    }

    write_generic_credential(AGY_KEYRING_TARGET, &target_cred)?;
    if let Ok(prof) = std::env::var("USERPROFILE") {
        let gem_dir = PathBuf::from(prof).join(".gemini");
        let _ = fs::create_dir_all(&gem_dir);
        let marker = gem_dir.join("antigravity-unified-session");
        if !marker.exists() {
            let _ = fs::write(&marker, b"");
        }
    }
    if let Some(ref em) = record.view.email {
        update_antigravity_last_login_email(em);
    }

    let read_back = read_generic_credential(AGY_KEYRING_TARGET)?;
    if read_back.as_ref() != Some(&target_cred) {
        return Err(AppError::Provider(
            "Verification failed: Antigravity credential did not persist in Windows Credential Manager.".into(),
        ));
    }

    set_active_gemini_email(state, record.view.email.clone());
    launch_antigravity()?;

    let display = record
        .view
        .email
        .as_deref()
        .unwrap_or(&record.view.label);
    Ok(SwitchAccountResult {
        status: "switched".into(),
        message: format!("Switched Antigravity to {} ({display}).", record.view.label),
    })
}

// -----------------------------------------------------------------------------
// Claude Desktop & Claude Code CLI Switcher

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClaudeDesktopMeta {
    account_uuid: Option<String>,
    org_uuid: Option<String>,
    email: Option<String>,
    captured_at: i64,
}

pub fn claude_desktop_data_dir() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        if !local.trim().is_empty() {
            let pfn = claude_family_name().to_ascii_lowercase();
            candidates.push(PathBuf::from(&local).join("Claude-Data").join(&pfn));
            candidates.push(
                PathBuf::from(&local)
                    .join("Claude-Data")
                    .join("claude_pzs8sxrjxfjjc"),
            );
        }
    }
    if let Ok(appdata) = std::env::var("APPDATA") {
        if !appdata.trim().is_empty() {
            candidates.push(PathBuf::from(appdata).join("Claude"));
        }
    }
    candidates
        .into_iter()
        .find(|d| d.join("config.json").exists() || d.join("Local State").exists())
}

fn default_claude_dir() -> Option<PathBuf> {
    std::env::var("USERPROFILE")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(|p| PathBuf::from(p).join(".claude"))
}

fn default_claude_json_path() -> Option<PathBuf> {
    std::env::var("USERPROFILE")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(|p| PathBuf::from(p).join(".claude.json"))
}

fn claude_vault_dir(data_dir: &Path, account_id: &str) -> PathBuf {
    data_dir.join("vault").join("claude").join(account_id)
}

pub fn claude_cli_vault_dir(data_dir: &Path, account_id: &str) -> PathBuf {
    claude_vault_dir(data_dir, account_id).join("cli")
}

pub fn read_claude_cli_active_email() -> Option<String> {
    let path = default_claude_json_path()?;
    read_claude_cli_active_info_from(&path).1
}

fn is_claude_auth_config_key(key: &str) -> bool {
    CLAUDE_DESKTOP_AUTH_KEYS.contains(&key) || key.starts_with(CLAUDE_TRUSTED_DEVICE_PREFIX)
}

pub fn extract_claude_desktop_auth_keys(config_obj: &Map<String, Value>) -> Map<String, Value> {
    let mut auth = Map::new();
    for (k, v) in config_obj {
        if is_claude_auth_config_key(k) {
            auth.insert(k.clone(), v.clone());
        }
    }
    auth
}

pub fn apply_claude_desktop_auth_keys(
    live_config: &mut Map<String, Value>,
    replacement_auth: Option<&Map<String, Value>>,
) {
    let existing_auth_keys: Vec<String> = live_config
        .keys()
        .filter(|k| is_claude_auth_config_key(k))
        .cloned()
        .collect();
    for k in existing_auth_keys {
        live_config.remove(&k);
    }
    if let Some(auth) = replacement_auth {
        for (k, v) in auth {
            if is_claude_auth_config_key(k) {
                live_config.insert(k.clone(), v.clone());
            }
        }
    }
}

pub fn patch_claude_json_oauth_account(
    claude_json: &mut Map<String, Value>,
    oauth_account: Option<&Value>,
) {
    match oauth_account {
        Some(v) => {
            claude_json.insert("oauthAccount".into(), v.clone());
        }
        None => {
            claude_json.remove("oauthAccount");
        }
    }
}

fn read_json_map(path: &Path) -> Option<Map<String, Value>> {
    let raw = read_retry(path).ok().flatten()?;
    serde_json::from_str::<Map<String, Value>>(raw.trim_start_matches('\u{feff}')).ok()
}

fn write_json_map_atomic(path: &Path, map: &Map<String, Value>) -> io::Result<()> {
    let bytes = serde_json::to_vec_pretty(map)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    write_atomic(path, &bytes)
}

fn read_claude_desktop_active_uuid_from(desktop_dir: &Path) -> Option<String> {
    let cfg = read_json_map(&desktop_dir.join("config.json"))?;
    cfg.get("lastKnownAccountUuid")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

pub fn read_claude_desktop_active_uuid() -> Option<String> {
    let dir = claude_desktop_data_dir()?;
    read_claude_desktop_active_uuid_from(&dir)
}

fn read_claude_cli_active_info_from(claude_json_path: &Path) -> (Option<String>, Option<String>) {
    let Some(map) = read_json_map(claude_json_path) else {
        return (None, None);
    };
    let Some(oa) = map.get("oauthAccount") else {
        return (None, None);
    };
    let uuid = oa
        .get("accountUuid")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let email = oa
        .get("emailAddress")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    (uuid, email)
}

fn account_claude_uuid_view(data_dir: &Path, view: &AccountView) -> Option<String> {
    let vault = claude_vault_dir(data_dir, &view.id);
    if let Some(raw) = read_retry(&vault.join("desktop").join("meta.json"))
        .ok()
        .flatten()
    {
        if let Ok(meta) = serde_json::from_str::<ClaudeDesktopMeta>(&raw) {
            if let Some(u) = meta.account_uuid.filter(|s| !s.trim().is_empty()) {
                return Some(u);
            }
        }
    }
    if let Some(ref p) = view.profile_path {
        let (uuid, _) = read_claude_cli_active_info_from(&Path::new(p).join(".claude.json"));
        if uuid.is_some() {
            return uuid;
        }
    }
    if let Some(raw) = read_retry(&vault.join("cli").join("oauth_account.json"))
        .ok()
        .flatten()
    {
        if let Ok(v) = serde_json::from_str::<Value>(&raw) {
            if let Some(u) = v
                .get("accountUuid")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                return Some(u.to_string());
            }
        }
    }
    None
}

pub fn account_claude_uuid(data_dir: &Path, record: &AccountRecord) -> Option<String> {
    account_claude_uuid_view(data_dir, &record.view)
}

pub fn has_claude_desktop_session(data_dir: &Path, account_id: &str) -> bool {
    claude_vault_dir(data_dir, account_id)
        .join("desktop")
        .join("auth_config.json")
        .exists()
}

fn has_claude_cli_creds_view(data_dir: &Path, view: &AccountView) -> bool {
    if claude_vault_dir(data_dir, &view.id)
        .join("cli")
        .join(".credentials.json")
        .exists()
    {
        return true;
    }
    view.source_type == AccountSource::ClaudeIsolated
        && view
            .profile_path
            .as_deref()
            .is_some_and(|p| Path::new(p).join(".credentials.json").exists())
}

pub fn has_claude_cli_creds(data_dir: &Path, record: &AccountRecord) -> bool {
    has_claude_cli_creds_view(data_dir, &record.view)
}

/// Snapshot Claude Desktop session from `desktop_dir` into `dest`.
/// Caller must ensure Claude Desktop is fully closed so Chromium files are unlocked.
pub fn snapshot_claude_desktop_to(
    desktop_dir: &Path,
    dest: &Path,
    email_hint: Option<&str>,
) -> AppResult<Option<String>> {
    let config_map = read_json_map(&desktop_dir.join("config.json")).unwrap_or_default();
    let auth_map = extract_claude_desktop_auth_keys(&config_map);
    let account_uuid = auth_map
        .get("lastKnownAccountUuid")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let org_uuid = auth_map
        .get("lastActiveOrgUuid")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let has_cookies = desktop_dir.join("Network").join("Cookies").exists();
    if account_uuid.is_none() && !has_cookies {
        return Ok(None);
    }

    fs::create_dir_all(dest)?;
    write_json_map_atomic(&dest.join("auth_config.json"), &auth_map)?;

    for sub in CLAUDE_DESKTOP_SESSION_DIRS {
        let src_sub = desktop_dir.join(sub);
        let dst_sub = dest.join(sub);
        if src_sub.is_dir() {
            replace_dir_clean(&src_sub, &dst_sub)?;
        } else {
            let _ = remove_dir_retry(&dst_sub);
        }
    }

    let meta = ClaudeDesktopMeta {
        account_uuid: account_uuid.clone(),
        org_uuid,
        email: email_hint.map(str::to_string),
        captured_at: crate::providers::now_unix(),
    };
    let meta_bytes = serde_json::to_vec_pretty(&meta)?;
    write_atomic(&dest.join("meta.json"), &meta_bytes)?;

    Ok(account_uuid)
}

/// Restore a saved Claude Desktop session from `src` into `desktop_dir`,
/// keeping `Local State` and all non-auth keys in `config.json` intact.
pub fn restore_claude_desktop_from(src: &Path, desktop_dir: &Path) -> AppResult<()> {
    let auth_map = read_json_map(&src.join("auth_config.json")).ok_or_else(|| {
        AppError::Provider("Saved Claude Desktop session is missing auth_config.json".into())
    })?;

    for sub in CLAUDE_DESKTOP_SESSION_DIRS {
        let src_sub = src.join(sub);
        let dst_sub = desktop_dir.join(sub);
        if src_sub.is_dir() {
            replace_dir_clean(&src_sub, &dst_sub)?;
        } else {
            let _ = remove_dir_retry(&dst_sub);
        }
    }

    let cfg_path = desktop_dir.join("config.json");
    let mut live_cfg = read_json_map(&cfg_path).unwrap_or_default();
    apply_claude_desktop_auth_keys(&mut live_cfg, Some(&auth_map));
    write_json_map_atomic(&cfg_path, &live_cfg)?;
    Ok(())
}

/// Clear active Claude Desktop login from `desktop_dir` while preserving `Local State` and preferences.
pub fn clear_claude_desktop_session(desktop_dir: &Path) -> AppResult<()> {
    for sub in CLAUDE_DESKTOP_SESSION_DIRS {
        let _ = remove_dir_retry(&desktop_dir.join(sub));
    }
    let cfg_path = desktop_dir.join("config.json");
    if cfg_path.exists() {
        let mut live_cfg = read_json_map(&cfg_path).unwrap_or_default();
        apply_claude_desktop_auth_keys(&mut live_cfg, None);
        write_json_map_atomic(&cfg_path, &live_cfg)?;
    }
    Ok(())
}

fn backup_claude_desktop(data_dir: &Path, desktop_dir: &Path) {
    let backups_root = data_dir.join("backups").join("claude");
    if fs::create_dir_all(&backups_root).is_err() {
        return;
    }
    let dest = unique_backup_path(&backups_root, "desktop", "");
    if fs::create_dir_all(&dest).is_err() {
        return;
    }
    if let Some(cfg) = read_json_map(&desktop_dir.join("config.json")) {
        let auth = extract_claude_desktop_auth_keys(&cfg);
        let _ = write_json_map_atomic(&dest.join("auth_config.json"), &auth);
    }
    let cookies = desktop_dir.join("Network").join("Cookies");
    if cookies.is_file() {
        let _ = fs::copy(&cookies, dest.join("Cookies"));
    }
    prune_backups(&backups_root, "desktop-", KEEP_BACKUPS);
}

fn find_claude_record_by_uuid<'a>(
    data_dir: &Path,
    records: &'a [AccountRecord],
    uuid: &str,
    cli_info: &(Option<String>, Option<String>),
) -> Option<&'a AccountRecord> {
    for r in records {
        if r.view.provider != Provider::Claude {
            continue;
        }
        if account_claude_uuid(data_dir, r)
            .as_deref()
            .is_some_and(|u| u.eq_ignore_ascii_case(uuid))
        {
            return Some(r);
        }
    }
    // Also match via active CLI ~/.claude.json if its accountUuid equals Desktop's uuid.
    if let (Some(ref cli_uuid), Some(ref cli_email)) = cli_info {
        if cli_uuid.eq_ignore_ascii_case(uuid) {
            return records.iter().find(|r| {
                r.view.provider == Provider::Claude
                    && r.view
                        .email
                        .as_deref()
                        .is_some_and(|e| e.eq_ignore_ascii_case(cli_email))
            });
        }
    }
    None
}

fn snapshot_and_backup_active_claude_desktop(
    state: &AppState,
    desktop_dir: &Path,
    explicit_target: Option<&AccountRecord>,
) -> AppResult<Option<String>> {
    backup_claude_desktop(&state.data_dir, desktop_dir);

    let active_uuid = read_claude_desktop_active_uuid_from(desktop_dir);
    let has_cookies = desktop_dir.join("Network").join("Cookies").exists();
    if active_uuid.is_none() && !has_cookies {
        return Ok(None);
    }

    let (dest, email_hint) = if let Some(rec) = explicit_target {
        (
            claude_vault_dir(&state.data_dir, &rec.view.id).join("desktop"),
            rec.view.email.clone(),
        )
    } else {
        let records = {
            let conn = state.db.guard()?;
            db::list_accounts(&conn)?
        };
        let cli_info = default_claude_json_path()
            .map(|p| read_claude_cli_active_info_from(&p))
            .unwrap_or((None, None));
        let owner = active_uuid
            .as_deref()
            .and_then(|u| find_claude_record_by_uuid(&state.data_dir, &records, u, &cli_info));
        match owner {
            Some(rec) => (
                claude_vault_dir(&state.data_dir, &rec.view.id).join("desktop"),
                rec.view.email.clone(),
            ),
            None => {
                let tag = active_uuid
                    .as_deref()
                    .map(sanitize_filename_segment)
                    .unwrap_or_else(|| "unknown".into());
                (
                    state
                        .data_dir
                        .join("vault")
                        .join("claude")
                        .join(format!("unmapped-{tag}"))
                        .join("desktop"),
                    None,
                )
            }
        }
    };

    snapshot_claude_desktop_to(desktop_dir, &dest, email_hint.as_deref())
}

fn save_active_claude_cli_to_vault(
    data_dir: &Path,
    records: &[AccountRecord],
    claude_dir: &Path,
    claude_json_path: &Path,
    explicit_owner_id: Option<&str>,
) {
    let creds_path = claude_dir.join(".credentials.json");
    let Ok(Some(creds_raw)) = read_retry(&creds_path) else {
        return;
    };
    if creds_raw.trim().is_empty() {
        return;
    }
    let claude_json_map = read_json_map(claude_json_path);
    let oauth_account = claude_json_map
        .as_ref()
        .and_then(|m| m.get("oauthAccount"))
        .cloned();

    let (cli_uuid, cli_email) = read_claude_cli_active_info_from(claude_json_path);
    let owner_id: Option<String> = explicit_owner_id.map(str::to_string).or_else(|| {
        records
            .iter()
            .filter(|r| r.view.provider == Provider::Claude)
            .find(|r| {
                let email_hit = cli_email.as_deref().is_some_and(|em| {
                    r.view
                        .email
                        .as_deref()
                        .is_some_and(|re| re.eq_ignore_ascii_case(em))
                });
                let uuid_hit = cli_uuid.as_deref().is_some_and(|u| {
                    account_claude_uuid(data_dir, r)
                        .as_deref()
                        .is_some_and(|ru| ru.eq_ignore_ascii_case(u))
                });
                email_hit || uuid_hit
            })
            .map(|r| r.view.id.clone())
    });

    let cli_vault = match owner_id {
        Some(id) => claude_vault_dir(data_dir, &id).join("cli"),
        None => {
            let tag = cli_email
                .as_deref()
                .or(cli_uuid.as_deref())
                .map(sanitize_filename_segment)
                .unwrap_or_else(|| "unknown".into());
            data_dir
                .join("vault")
                .join("claude")
                .join(format!("unmapped-cli-{tag}"))
                .join("cli")
        }
    };
    if fs::create_dir_all(&cli_vault).is_ok() {
        let _ = write_atomic(&cli_vault.join(".credentials.json"), creds_raw.as_bytes());
        if let Some(oa) = oauth_account {
            if let Ok(bytes) = serde_json::to_vec_pretty(&oa) {
                let _ = write_atomic(&cli_vault.join("oauth_account.json"), &bytes);
            }
        }
    }
}

fn backup_claude_cli(data_dir: &Path, claude_dir: &Path, claude_json_path: &Path) {
    let backups_root = data_dir.join("backups").join("claude");
    if fs::create_dir_all(&backups_root).is_err() {
        return;
    }
    let dest = unique_backup_path(&backups_root, "cli", "");
    if fs::create_dir_all(&dest).is_err() {
        return;
    }
    if let Ok(Some(raw)) = read_retry(&claude_dir.join(".credentials.json")) {
        let _ = write_atomic(&dest.join(".credentials.json"), raw.as_bytes());
    }
    if let Some(map) = read_json_map(claude_json_path) {
        if let Some(oa) = map.get("oauthAccount") {
            if let Ok(bytes) = serde_json::to_vec_pretty(oa) {
                let _ = write_atomic(&dest.join("oauth_account.json"), &bytes);
            }
        }
    }
    prune_backups(&backups_root, "cli-", KEEP_BACKUPS);
}

fn read_target_claude_cli_creds(
    data_dir: &Path,
    record: &AccountRecord,
) -> Option<(String, Option<Value>)> {
    let vault_cli = claude_vault_dir(data_dir, &record.view.id).join("cli");
    if let Ok(Some(creds)) = read_retry(&vault_cli.join(".credentials.json")) {
        if !creds.trim().is_empty() {
            let oa = read_retry(&vault_cli.join("oauth_account.json"))
                .ok()
                .flatten()
                .and_then(|s| serde_json::from_str::<Value>(&s).ok());
            return Some((creds, oa));
        }
    }
    if record.view.source_type == AccountSource::ClaudeIsolated {
        if let Some(ref prof) = record.view.profile_path {
            let p = Path::new(prof);
            if let Ok(Some(creds)) = read_retry(&p.join(".credentials.json")) {
                if !creds.trim().is_empty() {
                    let oa = read_json_map(&p.join(".claude.json"))
                        .and_then(|m| m.get("oauthAccount").cloned());
                    return Some((creds, oa));
                }
            }
        }
    }
    None
}

fn switch_claude_cli_with_paths(
    data_dir: &Path,
    records: &[AccountRecord],
    record: &AccountRecord,
    claude_dir: &Path,
    claude_json_path: &Path,
) -> AppResult<bool> {
    let Some((target_creds, target_oa)) = read_target_claude_cli_creds(data_dir, record) else {
        return Ok(false);
    };

    // Check if CLI is already on the target credentials + email.
    let current_creds = read_retry(&claude_dir.join(".credentials.json"))
        .ok()
        .flatten();
    let (_, active_email) = read_claude_cli_active_info_from(claude_json_path);
    if current_creds.as_deref() == Some(target_creds.as_str())
        && record
            .view
            .email
            .as_deref()
            .is_none_or(|em| active_email.as_deref().is_some_and(|a| a.eq_ignore_ascii_case(em)))
    {
        return Ok(true);
    }

    backup_claude_cli(data_dir, claude_dir, claude_json_path);
    save_active_claude_cli_to_vault(data_dir, records, claude_dir, claude_json_path, None);

    fs::create_dir_all(claude_dir)?;
    write_atomic(&claude_dir.join(".credentials.json"), target_creds.as_bytes())?;

    if target_oa.is_some() || claude_json_path.exists() {
        let mut cj = read_json_map(claude_json_path).unwrap_or_default();
        patch_claude_json_oauth_account(&mut cj, target_oa.as_ref());
        write_json_map_atomic(claude_json_path, &cj)?;
    }

    Ok(true)
}

fn switch_claude_cli_if_available(state: &AppState, record: &AccountRecord) -> AppResult<bool> {
    let Some(claude_dir) = default_claude_dir() else {
        return Ok(false);
    };
    let Some(claude_json) = default_claude_json_path() else {
        return Ok(false);
    };
    let records = {
        let conn = state.db.guard()?;
        db::list_accounts(&conn)?
    };
    switch_claude_cli_with_paths(&state.data_dir, &records, record, &claude_dir, &claude_json)
}

pub async fn switch_claude(state: &AppState, record: &AccountRecord) -> AppResult<SwitchAccountResult> {
    let desktop_dir = claude_desktop_data_dir();
    let target_uuid = account_claude_uuid(&state.data_dir, record);
    let active_uuid = desktop_dir
        .as_deref()
        .and_then(read_claude_desktop_active_uuid_from);

    if let (Some(ref cur_u), Some(ref tgt_u)) = (&active_uuid, &target_uuid) {
        if cur_u.eq_ignore_ascii_case(tgt_u) {
            let _ = switch_claude_cli_if_available(state, record);
            launch_claude()?;
            return Ok(SwitchAccountResult {
                status: "active".into(),
                message: format!("{} is already active in Claude.", record.view.label),
            });
        }
    }

    let has_desktop = has_claude_desktop_session(&state.data_dir, &record.view.id);
    let has_cli = has_claude_cli_creds(&state.data_dir, record);

    if has_desktop {
        let dir = desktop_dir.ok_or_else(|| {
            AppError::NotFound("Claude Desktop data directory was not found on this PC.".into())
        })?;
        force_quit_blocking("Claude Desktop", is_claude_desktop_proc, "claude.exe").await?;

        snapshot_and_backup_active_claude_desktop(state, &dir, None)?;
        let src_desktop = claude_vault_dir(&state.data_dir, &record.view.id).join("desktop");
        restore_claude_desktop_from(&src_desktop, &dir)?;

        let _ = switch_claude_cli_if_available(state, record);
        launch_claude()?;

        return Ok(SwitchAccountResult {
            status: "switched".into(),
            message: format!(
                "Switched Claude Desktop{} to {}.",
                if has_cli { " & CLI" } else { "" },
                record.view.label
            ),
        });
    }

    if has_cli {
        let switched_cli = switch_claude_cli_if_available(state, record)?;
        if switched_cli {
            return Ok(SwitchAccountResult {
                status: "cli_only".into(),
                message: format!(
                    "Switched Claude Code CLI to {}. Capture Claude Desktop login from the card menu (⋯) to switch the Desktop app too.",
                    record.view.label
                ),
            });
        }
    }

    Err(AppError::Provider(
        "No saved Claude Desktop session or CLI login for this card yet. Use 'Capture Desktop login' in the card menu (⋯) first.".into(),
    ))
}

pub async fn capture_claude_desktop_session(
    state: &AppState,
    account_id: &str,
) -> AppResult<String> {
    let _guard = state.switch_lock.lock().await;
    let record = {
        let conn = state.db.guard()?;
        db::get_account(&conn, account_id)?
            .ok_or_else(|| AppError::NotFound(format!("Account {account_id} not found")))?
    };
    if record.view.provider != Provider::Claude {
        return Err(AppError::Validation(
            "Desktop session capture is only available for Claude accounts.".into(),
        ));
    }

    let desktop_dir = claude_desktop_data_dir().ok_or_else(|| {
        AppError::NotFound("Claude Desktop data directory was not found on this PC.".into())
    })?;

    force_quit_blocking("Claude Desktop", is_claude_desktop_proc, "claude.exe").await?;

    let captured_uuid =
        snapshot_and_backup_active_claude_desktop(state, &desktop_dir, Some(&record))?;
    if captured_uuid.is_none() {
        let _ = launch_claude();
        return Err(AppError::Provider(
            "Claude Desktop does not appear to be signed in yet. Sign in first, then capture again."
                .into(),
        ));
    }

    // Mirror matching Claude Code CLI credentials if ~/.claude belongs to the same account.
    if let (Some(claude_dir), Some(claude_json)) =
        (default_claude_dir(), default_claude_json_path())
    {
        let (cli_uuid, cli_email) = read_claude_cli_active_info_from(&claude_json);
        let uuid_matches = matches!(
            (&captured_uuid, &cli_uuid),
            (Some(a), Some(b)) if a.eq_ignore_ascii_case(b)
        );
        let email_matches = matches!(
            (&record.view.email, &cli_email),
            (Some(a), Some(b)) if a.eq_ignore_ascii_case(b)
        );
        if uuid_matches || email_matches {
            save_active_claude_cli_to_vault(
                &state.data_dir,
                &[],
                &claude_dir,
                &claude_json,
                Some(&record.view.id),
            );
        }
    }

    launch_claude()?;
    Ok(format!(
        "Captured Claude Desktop login for {}.",
        record.view.label
    ))
}

pub async fn prepare_new_claude_desktop_login(state: &AppState) -> AppResult<String> {
    let _guard = state.switch_lock.lock().await;
    let desktop_dir = claude_desktop_data_dir().ok_or_else(|| {
        AppError::NotFound("Claude Desktop data directory was not found on this PC.".into())
    })?;

    force_quit_blocking("Claude Desktop", is_claude_desktop_proc, "claude.exe").await?;

    let saved_uuid = snapshot_and_backup_active_claude_desktop(state, &desktop_dir, None)?;
    clear_claude_desktop_session(&desktop_dir)?;
    launch_claude()?;

    let kept_note = if saved_uuid.is_some() {
        "Current Desktop session was saved safely. "
    } else {
        ""
    };
    Ok(format!(
        "{kept_note}Sign in to the new account in Claude Desktop, then choose 'Capture Desktop login' in that card's ⋯ menu."
    ))
}

// -----------------------------------------------------------------------------
// Top-level switch dispatcher & fast dashboard status decorator

pub async fn switch_account(
    app: &AppHandle,
    state: &AppState,
    account_id: &str,
) -> AppResult<SwitchAccountResult> {
    let _guard = state.switch_lock.lock().await;
    let record = {
        let conn = state.db.guard()?;
        db::get_account(&conn, account_id)?
            .ok_or_else(|| AppError::NotFound(format!("Account {account_id} not found")))?
    };

    let result = match record.view.provider {
        Provider::Chatgpt => switch_codex(state, &record).await?,
        Provider::Gemini => switch_gemini(state, &record).await?,
        Provider::Claude => switch_claude(state, &record).await?,
    };

    let _ = app.emit("state-updated", ());
    Ok(result)
}

pub fn compute_switch_meta(
    state: &AppState,
    views: &[AccountView],
) -> HashMap<String, AccountSwitchMeta> {
    let default_codex = default_codex_home();
    let active_codex = default_codex
        .as_deref()
        .and_then(|d| read_codex_auth(&d.join("auth.json")));
    let vault_codex = collect_vault_codex_candidates();
    let active_gemini = read_generic_credential(AGY_KEYRING_TARGET)
        .ok()
        .flatten()
        .and_then(|c| gemini::extract_email_from_cred_blob(&c.blob))
        .map(|em| {
            set_active_gemini_email(state, Some(em.clone()));
            em
        })
        .or_else(|| read_cached_gemini_email(state));
    let active_claude_desktop_uuid = read_claude_desktop_active_uuid();
    let active_claude_cli = default_claude_json_path()
        .map(|p| read_claude_cli_active_info_from(&p))
        .unwrap_or((None, None));

    let mut out = HashMap::with_capacity(views.len());

    // For ChatGPT, resolve which card owns the active ~/.codex/auth.json unambiguously.
    let active_codex_owner_id = active_codex.as_ref().and_then(|cur| {
        default_codex
            .as_deref()
            .and_then(|def| find_codex_owner_view(views, def, cur))
            .map(|v| v.id.clone())
    });

    for view in views {
        let meta = match view.provider {
            Provider::Chatgpt => {
                let is_active = active_codex_owner_id.as_deref() == Some(view.id.as_str());
                let can_switch = is_active
                    || resolve_freshest_codex_auth_for_view(
                        &state.data_dir,
                        default_codex.as_deref(),
                        &vault_codex,
                        view,
                    )
                    .is_some();
                AccountSwitchMeta {
                    is_active,
                    can_switch,
                    has_desktop_session: can_switch,
                }
            }
            Provider::Gemini => {
                let is_active = matches!(
                    (&active_gemini, &view.email),
                    (Some(cur), Some(em)) if cur.eq_ignore_ascii_case(em)
                );
                let can_switch = is_active || view.has_token;
                AccountSwitchMeta {
                    is_active,
                    can_switch,
                    has_desktop_session: can_switch,
                }
            }
            Provider::Claude => {
                let has_desktop = has_claude_desktop_session(&state.data_dir, &view.id);
                let has_cli = has_claude_cli_creds_view(&state.data_dir, view);
                let card_uuid = account_claude_uuid_view(&state.data_dir, view);
                let desktop_active = matches!(
                    (&active_claude_desktop_uuid, &card_uuid),
                    (Some(a), Some(b)) if a.eq_ignore_ascii_case(b)
                );
                let cli_active = match (&active_claude_cli.0, &card_uuid) {
                    (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
                    _ => matches!(
                        (&active_claude_cli.1, &view.email),
                        (Some(a), Some(b)) if a.eq_ignore_ascii_case(b)
                    ),
                };
                let is_active = if active_claude_desktop_uuid.is_some() && card_uuid.is_some() {
                    desktop_active
                } else {
                    cli_active
                };
                AccountSwitchMeta {
                    is_active,
                    can_switch: is_active || has_desktop || has_cli,
                    has_desktop_session: has_desktop,
                }
            }
        };
        out.insert(view.id.clone(), meta);
    }

    out
}

// -----------------------------------------------------------------------------
// Unit tests (100% isolated in temp_dir; never touch live user profiles/apps)

#[cfg(test)]
mod tests {
    use super::*;

    fn b64(s: &str) -> String {
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(s)
    }

    fn make_codex_auth(email: &str, ws: &str, refreshed: &str, tag: &str) -> String {
        let claims = format!(
            r#"{{"email":"{email}","https://api.openai.com/auth":{{"chatgpt_plan_type":"plus","chatgpt_account_id":"{ws}"}}}}"#
        );
        let idt = format!("{}.{}.sig", b64(r#"{"alg":"none"}"#), b64(&claims));
        format!(
            r#"{{"auth_mode":"chatgpt","OPENAI_API_KEY":null,"tokens":{{"id_token":"{idt}","access_token":"a-{tag}","refresh_token":"r-{tag}","account_id":"{ws}"}},"last_refresh":"{refreshed}"}}"#
        )
    }

    fn dummy_codex_record(id: &str, email: &str, profile_path: Option<&Path>) -> AccountRecord {
        AccountRecord {
            view: db::AccountView {
                id: id.into(),
                provider: Provider::Chatgpt,
                label: id.into(),
                email: Some(email.into()),
                plan_tier: Some("Plus".into()),
                source_type: AccountSource::CodexHome,
                profile_path: profile_path.map(|p| p.to_string_lossy().to_string()),
                accent_color: None,
                sort_order: 0,
                used_5h: None,
                reset_5h_at: None,
                used_weekly: None,
                reset_weekly_at: None,
                extra_json: None,
                bell_5h: db::BellMode::Off,
                bell_weekly: db::BellMode::Off,
                last_notified_5h_reset: None,
                last_notified_weekly_reset: None,
                last_synced_at: None,
                sync_status: "ok".into(),
                sync_error: None,
                has_token: false,
                is_syncing: false,
                is_active: false,
                can_switch: false,
                has_desktop_session: false,
            },
            encrypted_token: None,
        }
    }

    #[test]
    fn parses_codex_auth_with_bom_workspace_and_nanoseconds() {
        let raw = format!(
            "\u{feff}{}",
            make_codex_auth("Me@Example.com", "ws-1234abcd", "2026-12-15T10:01:02.123456789Z", "1")
        );
        let info = parse_codex_auth(&raw).expect("valid auth");
        assert_eq!(info.email, "me@example.com");
        assert_eq!(info.account_id.as_deref(), Some("ws-1234abcd"));
        assert_eq!(info.plan.as_deref(), Some("plus"));
        assert_eq!(info.last_refresh.unwrap().timestamp_subsec_nanos(), 123_456_789);
        assert!(parse_codex_auth("{}").is_none());
        let missing_rt = make_codex_auth("a@example.invalid", "ws", "2026-12-15T10:00:00Z", "x")
            .replace("r-x", "");
        assert!(parse_codex_auth(&missing_rt).is_none());
    }

    #[test]
    fn save_newer_codex_auth_keeps_fresher_tokens() {
        let dir = std::env::temp_dir().join(format!("aiminmax_codex_newer_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let fresh = parse_codex_auth(&make_codex_auth(
            "a@example.invalid",
            "ws-1",
            "2026-12-15T12:00:00Z",
            "fresh",
        ))
        .unwrap();
        let stale = parse_codex_auth(&make_codex_auth(
            "a@example.invalid",
            "ws-1",
            "2026-12-15T10:00:00Z",
            "stale",
        ))
        .unwrap();

        assert!(save_newer_codex_auth(&dir, &fresh).unwrap());
        assert!(!save_newer_codex_auth(&dir, &stale).unwrap());
        let saved = fs::read_to_string(dir.join("auth.json")).unwrap();
        assert!(saved.contains("r-fresh"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn check_codex_config_store_accepts_file_and_rejects_keyring() {
        let dir = std::env::temp_dir().join(format!("aiminmax_codex_cfg_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        assert!(check_codex_config_store(&dir).is_ok());

        fs::write(dir.join("config.toml"), "cli_auth_credentials_store = \"file\"\n").unwrap();
        assert!(check_codex_config_store(&dir).is_ok());

        fs::write(
            dir.join("config.toml"),
            "cli_auth_credentials_store = \"keyring\"\n",
        )
        .unwrap();
        assert!(check_codex_config_store(&dir).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn codex_swap_backs_up_outgoing_and_writes_target_atomically() {
        let root = std::env::temp_dir().join(format!("aiminmax_codex_swap_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let codex_home = root.join("home");
        let backup_dir = root.join("backups");
        let data_dir = root.join("data");
        fs::create_dir_all(&codex_home).unwrap();

        let outgoing = make_codex_auth("a@example.com", "ws-a", "2026-12-15T10:00:00Z", "out");
        let target_raw = make_codex_auth("b@example.com", "ws-b", "2026-12-15T11:00:00Z", "tgt");
        write_atomic(&codex_home.join("auth.json"), outgoing.as_bytes()).unwrap();

        let iso_b = isolated_codex_profile_dir(&data_dir, "acc-b");
        let target = parse_codex_auth(&target_raw).unwrap();
        save_newer_codex_auth(&iso_b, &target).unwrap();

        let rec_b = dummy_codex_record("acc-b", "b@example.com", Some(&iso_b));
        let resolved =
            resolve_freshest_codex_auth_with_paths(&data_dir, Some(&codex_home), &[], &rec_b)
                .unwrap();
        swap_codex_auth_files(&codex_home, &backup_dir, &resolved).unwrap();

        let live = fs::read_to_string(codex_home.join("auth.json")).unwrap();
        assert_eq!(live, target_raw);
        assert_eq!(fs::read_dir(&backup_dir).unwrap().count(), 1);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn claude_desktop_config_auth_patch_preserves_non_auth_keys() {
        let mut live: Map<String, Value> = serde_json::from_str(
            r#"{
              "bootFrameLayout": {"width": 1200},
              "terminalCliPowerShellPath": "pwsh.exe",
              "lastKnownAccountUuid": "old-uuid",
              "lastActiveOrgUuid": "old-org",
              "oauth:tokenCache": {"k": "old"},
              "coworkTrustedDeviceToken:old-uuid": "old-dev",
              "windowSizeWasSignedIn": true
            }"#,
        )
        .unwrap();

        let incoming: Map<String, Value> = serde_json::from_str(
            r#"{
              "lastKnownAccountUuid": "new-uuid",
              "lastActiveOrgUuid": "new-org",
              "oauth:tokenCacheV2": {"k": "new"},
              "coworkTrustedDeviceToken:new-uuid": "new-dev"
            }"#,
        )
        .unwrap();

        apply_claude_desktop_auth_keys(&mut live, Some(&incoming));
        assert_eq!(live.get("bootFrameLayout").unwrap()["width"], 1200);
        assert_eq!(
            live.get("terminalCliPowerShellPath").unwrap().as_str(),
            Some("pwsh.exe")
        );
        assert_eq!(
            live.get("lastKnownAccountUuid").unwrap().as_str(),
            Some("new-uuid")
        );
        assert!(!live.contains_key("oauth:tokenCache"));
        assert!(!live.contains_key("coworkTrustedDeviceToken:old-uuid"));
        assert_eq!(
            live.get("coworkTrustedDeviceToken:new-uuid")
                .unwrap()
                .as_str(),
            Some("new-dev")
        );

        apply_claude_desktop_auth_keys(&mut live, None);
        assert!(!live.contains_key("lastKnownAccountUuid"));
        assert!(live.contains_key("bootFrameLayout"));
    }

    #[test]
    fn claude_desktop_snapshot_and_restore_preserves_local_state() {
        let root = std::env::temp_dir().join(format!("aiminmax_claude_snap_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let live = root.join("live");
        let vault_a = root.join("vault-a");
        let vault_b = root.join("vault-b");
        fs::create_dir_all(live.join("Network")).unwrap();
        fs::create_dir_all(live.join("Local Storage")).unwrap();

        fs::write(live.join("Local State"), r#"{"os_crypt":{"encrypted_key":"KEEP_ME"}}"#)
            .unwrap();
        fs::write(live.join("Network").join("Cookies"), b"cookies-a").unwrap();
        fs::write(live.join("Local Storage").join("data.ldb"), b"ls-a").unwrap();
        fs::write(
            live.join("config.json"),
            r#"{"locale":"en-US","lastKnownAccountUuid":"uuid-a","lastActiveOrgUuid":"org-a"}"#,
        )
        .unwrap();

        let captured = snapshot_claude_desktop_to(&live, &vault_a, Some("a@example.com")).unwrap();
        assert_eq!(captured.as_deref(), Some("uuid-a"));

        // Prepare vault-b directly and restore over live.
        fs::create_dir_all(vault_b.join("Network")).unwrap();
        fs::write(vault_b.join("Network").join("Cookies"), b"cookies-b").unwrap();
        fs::write(
            vault_b.join("auth_config.json"),
            r#"{"lastKnownAccountUuid":"uuid-b","lastActiveOrgUuid":"org-b"}"#,
        )
        .unwrap();

        restore_claude_desktop_from(&vault_b, &live).unwrap();
        assert_eq!(
            fs::read_to_string(live.join("Local State")).unwrap(),
            r#"{"os_crypt":{"encrypted_key":"KEEP_ME"}}"#
        );
        assert_eq!(
            fs::read(live.join("Network").join("Cookies")).unwrap(),
            b"cookies-b"
        );
        assert!(!live.join("Local Storage").exists());
        let cfg = read_json_map(&live.join("config.json")).unwrap();
        assert_eq!(cfg.get("locale").unwrap().as_str(), Some("en-US"));
        assert_eq!(
            cfg.get("lastKnownAccountUuid").unwrap().as_str(),
            Some("uuid-b")
        );

        // Restore vault-a back.
        restore_claude_desktop_from(&vault_a, &live).unwrap();
        assert_eq!(
            fs::read(live.join("Network").join("Cookies")).unwrap(),
            b"cookies-a"
        );
        assert_eq!(
            fs::read(live.join("Local Storage").join("data.ldb")).unwrap(),
            b"ls-a"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn claude_cli_patch_preserves_other_claude_json_keys() {
        let root = std::env::temp_dir().join(format!("aiminmax_claude_cli_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let data_dir = root.join("data");
        let claude_dir = root.join(".claude");
        let claude_json = root.join(".claude.json");
        fs::create_dir_all(&claude_dir).unwrap();

        fs::write(
            claude_dir.join(".credentials.json"),
            r#"{"claudeAiOauth":{"accessToken":"tok-a"}}"#,
        )
        .unwrap();
        fs::write(
            &claude_json,
            r#"{"projects":{"c:/x":{}},"mcpServers":{"demo":{}},"oauthAccount":{"accountUuid":"u-a","emailAddress":"a@example.invalid"}}"#,
        )
        .unwrap();

        let vault_b_cli = claude_vault_dir(&data_dir, "cl-b").join("cli");
        fs::create_dir_all(&vault_b_cli).unwrap();
        fs::write(
            vault_b_cli.join(".credentials.json"),
            r#"{"claudeAiOauth":{"accessToken":"tok-b"}}"#,
        )
        .unwrap();
        fs::write(
            vault_b_cli.join("oauth_account.json"),
            r#"{"accountUuid":"u-b","emailAddress":"b@example.invalid"}"#,
        )
        .unwrap();

        let rec_a = AccountRecord {
            view: db::AccountView {
                id: "cl-a".into(),
                provider: Provider::Claude,
                label: "A".into(),
                email: Some("a@example.invalid".into()),
                plan_tier: None,
                source_type: AccountSource::ClaudeDefault,
                profile_path: None,
                accent_color: None,
                sort_order: 0,
                used_5h: None,
                reset_5h_at: None,
                used_weekly: None,
                reset_weekly_at: None,
                extra_json: None,
                bell_5h: db::BellMode::Off,
                bell_weekly: db::BellMode::Off,
                last_notified_5h_reset: None,
                last_notified_weekly_reset: None,
                last_synced_at: None,
                sync_status: "ok".into(),
                sync_error: None,
                has_token: false,
                is_syncing: false,
                is_active: false,
                can_switch: false,
                has_desktop_session: false,
            },
            encrypted_token: None,
        };
        let mut rec_b = rec_a.clone();
        rec_b.view.id = "cl-b".into();
        rec_b.view.email = Some("b@example.invalid".into());

        let switched = switch_claude_cli_with_paths(
            &data_dir,
            &[rec_a, rec_b.clone()],
            &rec_b,
            &claude_dir,
            &claude_json,
        )
        .unwrap();
        assert!(switched);

        assert!(fs::read_to_string(claude_dir.join(".credentials.json"))
            .unwrap()
            .contains("tok-b"));
        let patched = read_json_map(&claude_json).unwrap();
        assert!(patched.contains_key("projects"));
        assert!(patched.contains_key("mcpServers"));
        assert_eq!(
            patched.get("oauthAccount").unwrap()["emailAddress"].as_str(),
            Some("b@example.invalid")
        );
        // Outgoing A was preserved in vault.
        assert!(claude_vault_dir(&data_dir, "cl-a")
            .join("cli")
            .join(".credentials.json")
            .exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn process_matchers_are_exact_and_safe() {
        assert!(is_codex_proc("codex.exe", None));
        assert!(is_codex_proc(
            "ChatGPT.exe",
            Some(r"C:\Program Files\WindowsApps\OpenAI.Codex_26.1.0_x64__2p2nqsd0c76g0\app\ChatGPT.exe")
        ));
        assert!(!is_codex_proc(
            "codex-windows-sandbox-service.exe",
            Some(r"C:\Program Files\WindowsApps\OpenAI.Codex_26.1.0_x64__2p2nqsd0c76g0\app\codex-windows-sandbox-service.exe")
        ));
        assert!(!is_codex_proc(
            "ChatGPT.exe",
            Some(r"C:\Program Files\WindowsApps\OpenAI.ChatGPT-Desktop_1\ChatGPT.exe")
        ));

        assert!(is_antigravity_proc("agy.exe", None));
        assert!(is_antigravity_proc(
            "Antigravity.exe",
            Some(r"C:\Demo\AppData\Local\Programs\antigravity\Antigravity.exe")
        ));
        assert!(is_antigravity_proc(
            "language_server.exe",
            Some(r"C:\Demo\AppData\Local\Programs\antigravity\resources\bin\language_server.exe")
        ));
        assert!(!is_antigravity_proc("notepad.exe", Some(r"C:\Windows\System32\notepad.exe")));

        assert!(is_claude_desktop_proc(
            "claude.exe",
            Some(r"C:\Program Files\WindowsApps\Claude_19.28495.1.0_x64__pzs8sxrjxfjjc\app\claude.exe")
        ));
        // Must NEVER terminate terminal Claude Code CLI
        assert!(!is_claude_desktop_proc(
            "claude.exe",
            Some(r"C:\Demo\.local\bin\claude.exe")
        ));
    }

    #[cfg(windows)]
    #[test]
    fn force_quit_where_terminates_only_synthetic_dummy_process() {
        let dir = std::env::temp_dir().join(format!("aiminmax_kill_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let fake = dir.join("fake-aiminmax-target.exe");
        fs::copy(r"C:\Windows\System32\PING.EXE", &fake).unwrap();
        let mut child = std::process::Command::new(&fake)
            .args(["-n", "60", "localhost"])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .unwrap();
        std::thread::sleep(Duration::from_millis(400));
        let want = fake.to_string_lossy().to_ascii_lowercase();
        let ended = force_quit_where(
            |p| p.path.as_deref().is_some_and(|x| x.eq_ignore_ascii_case(&want)),
            |_| false,
            Duration::from_secs(10),
        )
        .unwrap();
        assert_eq!(ended, 1);
        assert!(child.wait().is_ok());
        let _ = fs::remove_dir_all(&dir);
    }
}

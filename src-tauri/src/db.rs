use crate::crypto::{protect_secret, unprotect_secret};
use crate::error::{AppError, AppResult};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Provider {
    Gemini,
    Claude,
    Chatgpt,
}

impl Provider {
    pub fn as_str(&self) -> &'static str {
        match self {
            Provider::Gemini => "gemini",
            Provider::Claude => "claude",
            Provider::Chatgpt => "chatgpt",
        }
    }

    pub fn from_str(s: &str) -> AppResult<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "gemini" => Ok(Provider::Gemini),
            "claude" => Ok(Provider::Claude),
            "chatgpt" | "codex" | "openai" => Ok(Provider::Chatgpt),
            other => Err(AppError::Validation(format!("Unknown provider: {other}"))),
        }
    }

    pub fn display_name(&self) -> &'static str {
        match self {
            Provider::Gemini => "Gemini",
            Provider::Claude => "Claude",
            Provider::Chatgpt => "ChatGPT",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BellMode {
    Off,
    Always,
    Once,
}

impl BellMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            BellMode::Off => "off",
            BellMode::Always => "always",
            BellMode::Once => "once",
        }
    }

    pub fn from_str(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "always" => BellMode::Always,
            "once" => BellMode::Once,
            _ => BellMode::Off,
        }
    }

    pub fn cycle(self) -> Self {
        match self {
            BellMode::Off => BellMode::Always,
            BellMode::Always => BellMode::Once,
            BellMode::Once => BellMode::Off,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountSource {
    AgyDefault,
    AgyIsolated,
    CodexHome,
    ClaudeDefault,
    ClaudeIsolated,
    Manual,
}

impl AccountSource {
    pub fn as_str(&self) -> &'static str {
        match self {
            AccountSource::AgyDefault => "agy_default",
            AccountSource::AgyIsolated => "agy_isolated",
            AccountSource::CodexHome => "codex_home",
            AccountSource::ClaudeDefault => "claude_default",
            AccountSource::ClaudeIsolated => "claude_isolated",
            AccountSource::Manual => "manual",
        }
    }

    pub fn from_str(s: &str) -> Self {
        match s {
            "agy_default" => AccountSource::AgyDefault,
            "agy_isolated" => AccountSource::AgyIsolated,
            "codex_home" => AccountSource::CodexHome,
            "claude_default" => AccountSource::ClaudeDefault,
            "claude_isolated" => AccountSource::ClaudeIsolated,
            _ => AccountSource::Manual,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountView {
    pub id: String,
    pub provider: Provider,
    pub label: String,
    pub email: Option<String>,
    pub plan_tier: Option<String>,
    pub source_type: AccountSource,
    pub profile_path: Option<String>,
    pub accent_color: Option<String>,
    pub sort_order: i64,
    pub used_5h: Option<f64>,
    pub reset_5h_at: Option<i64>,
    pub used_weekly: Option<f64>,
    pub reset_weekly_at: Option<i64>,
    pub extra_json: Option<String>,
    pub bell_5h: BellMode,
    pub bell_weekly: BellMode,
    pub last_notified_5h_reset: Option<i64>,
    pub last_notified_weekly_reset: Option<i64>,
    pub last_synced_at: Option<i64>,
    pub sync_status: String,
    pub sync_error: Option<String>,
    pub has_token: bool,
    pub is_syncing: bool,
    #[serde(default)]
    pub is_active: bool,
    #[serde(default)]
    pub can_switch: bool,
    #[serde(default)]
    pub has_desktop_session: bool,
}

#[derive(Debug, Clone)]
pub struct AccountRecord {
    pub view: AccountView,
    pub encrypted_token: Option<Vec<u8>>,
}

impl AccountRecord {
    pub fn decrypt_token(&self) -> AppResult<Option<String>> {
        match &self.encrypted_token {
            Some(blob) if !blob.is_empty() => {
                let bytes = unprotect_secret(blob)?;
                let s = String::from_utf8(bytes)
                    .map_err(|_| AppError::Crypto("Stored token is not valid UTF-8".into()))?;
                Ok(Some(s))
            }
            _ => Ok(None),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppSettings {
    pub sound_5h_path: Option<String>,
    pub sound_weekly_path: Option<String>,
    pub volume: f64,
    pub muted: bool,
    pub toast_enabled: bool,
    pub start_with_windows: bool,
    pub close_to_tray: bool,
    #[serde(default = "fullscreen_default")]
    pub pause_on_fullscreen: bool,
    pub poll_open_secs: i64,
    pub poll_tray_secs: i64,
    pub display_mode: String, // "used" | "left"
}

fn fullscreen_default() -> bool {
    true
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            sound_5h_path: None,
            sound_weekly_path: None,
            volume: 0.78,
            muted: false,
            toast_enabled: true,
            start_with_windows: false,
            close_to_tray: true,
            pause_on_fullscreen: fullscreen_default(),
            poll_open_secs: 180,
            poll_tray_secs: 900,
            display_mode: "used".into(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResetEvent {
    pub id: i64,
    pub account_id: String,
    pub provider: Provider,
    pub account_label: String,
    pub window_kind: String, // "5h" | "weekly"
    pub reset_at: i64,
    pub fired_at: i64,
    pub acknowledged: bool,
}

pub fn resolve_data_dir() -> AppResult<PathBuf> {
    let dir = if let Ok(custom) = std::env::var("AI_MINMAX_DATA_DIR") {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            PathBuf::from(trimmed)
        } else {
            default_appdata_dir()?
        }
    } else {
        default_appdata_dir()?
    };
    std::fs::create_dir_all(&dir)?;
    std::fs::create_dir_all(dir.join("profiles").join("gemini"))?;
    std::fs::create_dir_all(dir.join("profiles").join("codex"))?;
    std::fs::create_dir_all(dir.join("profiles").join("claude"))?;
    std::fs::create_dir_all(dir.join("telemetry"))?;
    Ok(dir)
}

fn default_appdata_dir() -> AppResult<PathBuf> {
    if let Ok(appdata) = std::env::var("APPDATA") {
        if !appdata.trim().is_empty() {
            return Ok(PathBuf::from(appdata).join("com.aiminmax.app"));
        }
    }
    if let Ok(profile) = std::env::var("USERPROFILE") {
        if !profile.trim().is_empty() {
            return Ok(PathBuf::from(profile)
                .join("AppData")
                .join("Roaming")
                .join("com.aiminmax.app"));
        }
    }
    Err(AppError::Internal(
        "Unable to resolve APPDATA or USERPROFILE directory".into(),
    ))
}

pub fn open_db(data_dir: &Path) -> AppResult<Connection> {
    let db_path = data_dir.join("aiminmax.db");
    let conn = Connection::open(db_path)?;
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;
         PRAGMA foreign_keys = ON;
         PRAGMA wal_checkpoint(TRUNCATE);",
    )?;
    migrate(&conn)?;
    Ok(conn)
}

fn migrate(conn: &Connection) -> AppResult<()> {
    let version: i64 = conn.query_row("PRAGMA user_version;", [], |row| row.get(0))?;
    if version < 1 {
        conn.execute_batch(
            r#"
            CREATE TABLE IF NOT EXISTS accounts (
                id TEXT PRIMARY KEY,
                provider TEXT NOT NULL,
                label TEXT NOT NULL,
                email TEXT,
                plan_tier TEXT,
                source_type TEXT NOT NULL,
                profile_path TEXT,
                encrypted_token BLOB,
                accent_color TEXT,
                sort_order INTEGER NOT NULL DEFAULT 0,
                used_5h REAL,
                reset_5h_at INTEGER,
                used_weekly REAL,
                reset_weekly_at INTEGER,
                extra_json TEXT,
                bell_5h TEXT NOT NULL DEFAULT 'off',
                bell_weekly TEXT NOT NULL DEFAULT 'off',
                last_notified_5h_reset INTEGER,
                last_notified_weekly_reset INTEGER,
                last_synced_at INTEGER,
                sync_status TEXT NOT NULL DEFAULT 'idle',
                sync_error TEXT
            );

            CREATE TABLE IF NOT EXISTS settings (
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS reset_events (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                account_id TEXT NOT NULL,
                provider TEXT NOT NULL,
                account_label TEXT NOT NULL,
                window_kind TEXT NOT NULL,
                reset_at INTEGER NOT NULL,
                fired_at INTEGER NOT NULL,
                acknowledged INTEGER NOT NULL DEFAULT 0
            );

            CREATE INDEX IF NOT EXISTS idx_reset_events_fired ON reset_events(fired_at DESC);
            PRAGMA user_version = 1;
            "#,
        )?;
    }
    if version < 2 {
        conn.execute_batch(
            r#"
            UPDATE accounts
            SET used_5h = NULL,
                reset_5h_at = NULL,
                used_weekly = NULL,
                reset_weekly_at = NULL,
                extra_json = NULL,
                sync_status = 'needs_auth',
                sync_error = 'Reconnect to isolate this Gemini account'
            WHERE provider = 'gemini'
              AND source_type = 'agy_isolated'
              AND (encrypted_token IS NULL OR length(encrypted_token) = 0);
            PRAGMA user_version = 2;
            "#,
        )?;
    }
    Ok(())
}

fn row_to_record(row: &rusqlite::Row<'_>) -> rusqlite::Result<AccountRecord> {
    let provider_str: String = row.get(1)?;
    let source_str: String = row.get(5)?;
    let bell_5h_str: String = row.get(15)?;
    let bell_wk_str: String = row.get(16)?;
    let encrypted_token: Option<Vec<u8>> = row.get(7)?;
    let has_token = encrypted_token.as_ref().is_some_and(|v| !v.is_empty());

    let provider = Provider::from_str(&provider_str).unwrap_or(Provider::Gemini);

    Ok(AccountRecord {
        view: AccountView {
            id: row.get(0)?,
            provider,
            label: row.get(2)?,
            email: row.get(3)?,
            plan_tier: row.get(4)?,
            source_type: AccountSource::from_str(&source_str),
            profile_path: row.get(6)?,
            accent_color: row.get(8)?,
            sort_order: row.get(9)?,
            used_5h: row.get(10)?,
            reset_5h_at: row.get(11)?,
            used_weekly: row.get(12)?,
            reset_weekly_at: row.get(13)?,
            extra_json: row.get(14)?,
            bell_5h: BellMode::from_str(&bell_5h_str),
            bell_weekly: BellMode::from_str(&bell_wk_str),
            last_notified_5h_reset: row.get(17)?,
            last_notified_weekly_reset: row.get(18)?,
            last_synced_at: row.get(19)?,
            sync_status: row.get(20)?,
            sync_error: row.get(21)?,
            has_token,
            is_syncing: false,
            is_active: false,
            can_switch: false,
            has_desktop_session: false,
        },
        encrypted_token,
    })
}

const ACCOUNT_COLS: &str = "id, provider, label, email, plan_tier, source_type, profile_path, encrypted_token, accent_color, sort_order, used_5h, reset_5h_at, used_weekly, reset_weekly_at, extra_json, bell_5h, bell_weekly, last_notified_5h_reset, last_notified_weekly_reset, last_synced_at, sync_status, sync_error";

pub fn list_accounts(conn: &Connection) -> AppResult<Vec<AccountRecord>> {
    let sql = format!(
        "SELECT {ACCOUNT_COLS} FROM accounts ORDER BY sort_order ASC, label COLLATE NOCASE ASC"
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([], row_to_record)?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r?);
    }
    Ok(out)
}

pub fn get_account(conn: &Connection, id: &str) -> AppResult<Option<AccountRecord>> {
    let sql = format!("SELECT {ACCOUNT_COLS} FROM accounts WHERE id = ?1");
    conn.query_row(&sql, params![id], row_to_record)
        .optional()
        .map_err(Into::into)
}

pub fn next_sort_order(conn: &Connection) -> AppResult<i64> {
    let max: Option<i64> = conn.query_row("SELECT MAX(sort_order) FROM accounts", [], |r| r.get(0))?;
    Ok(max.unwrap_or(-1) + 1)
}

pub struct NewAccountInput {
    pub id: String,
    pub provider: Provider,
    pub label: String,
    pub email: Option<String>,
    pub plan_tier: Option<String>,
    pub source_type: AccountSource,
    pub profile_path: Option<String>,
    pub accent_color: Option<String>,
    pub used_5h: Option<f64>,
    pub reset_5h_at: Option<i64>,
    pub used_weekly: Option<f64>,
    pub reset_weekly_at: Option<i64>,
    pub extra_json: Option<String>,
    pub sync_status: String,
    pub sync_error: Option<String>,
}

pub fn insert_account(conn: &Connection, input: &NewAccountInput) -> AppResult<()> {
    let sort_order = next_sort_order(conn)?;
    conn.execute(
        r#"
        INSERT INTO accounts (
            id, provider, label, email, plan_tier, source_type, profile_path,
            accent_color, sort_order, used_5h, reset_5h_at, used_weekly, reset_weekly_at,
            extra_json, bell_5h, bell_weekly, sync_status, sync_error
        ) VALUES (
            ?1, ?2, ?3, ?4, ?5, ?6, ?7,
            ?8, ?9, ?10, ?11, ?12, ?13,
            ?14, 'off', 'off', ?15, ?16
        )
        "#,
        params![
            input.id,
            input.provider.as_str(),
            input.label,
            input.email,
            input.plan_tier,
            input.source_type.as_str(),
            input.profile_path,
            input.accent_color,
            sort_order,
            input.used_5h,
            input.reset_5h_at,
            input.used_weekly,
            input.reset_weekly_at,
            input.extra_json,
            input.sync_status,
            input.sync_error,
        ],
    )?;
    Ok(())
}

pub fn find_existing_source(
    conn: &Connection,
    provider: Provider,
    source_type: AccountSource,
    profile_path: Option<&str>,
) -> AppResult<Option<String>> {
    let id: Option<String> = match profile_path {
        Some(p) => conn
            .query_row(
                "SELECT id FROM accounts WHERE provider = ?1 AND source_type = ?2 AND LOWER(COALESCE(profile_path, '')) = LOWER(?3) LIMIT 1",
                params![provider.as_str(), source_type.as_str(), p],
                |r| r.get(0),
            )
            .optional()?,
        None => conn
            .query_row(
                "SELECT id FROM accounts WHERE provider = ?1 AND source_type = ?2 LIMIT 1",
                params![provider.as_str(), source_type.as_str()],
                |r| r.get(0),
            )
            .optional()?,
    };
    Ok(id)
}

pub fn find_account_by_provider_email(
    conn: &Connection,
    provider: Provider,
    email: &str,
) -> AppResult<Option<String>> {
    let trimmed = email.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let id: Option<String> = conn
        .query_row(
            "SELECT id FROM accounts WHERE provider = ?1 AND LOWER(COALESCE(email, '')) = LOWER(?2) LIMIT 1",
            params![provider.as_str(), trimmed],
            |r| r.get(0),
        )
        .optional()?;
    Ok(id)
}

pub fn cleanup_orphaned_profiles(data_dir: &Path, conn: &Connection) -> AppResult<usize> {
    let referenced: std::collections::HashSet<String> = list_accounts(conn)?
        .into_iter()
        .filter_map(|r| r.view.profile_path)
        .map(|p| p.to_ascii_lowercase())
        .collect();

    let mut removed = 0usize;
    let profiles_root = data_dir.join("profiles");
    for sub in ["gemini", "codex", "claude"] {
        let dir = profiles_root.join(sub);
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let key = path.to_string_lossy().to_ascii_lowercase();
            if referenced.contains(&key) {
                continue;
            }
            // Only remove unreferenced directories older than 1 hour so in-flight logins stay safe
            let old_enough = entry
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.elapsed().ok())
                .is_some_and(|age| age.as_secs() >= 3600);
            if old_enough && std::fs::remove_dir_all(&path).is_ok() {
                removed += 1;
            }
        }
    }
    Ok(removed)
}

pub struct UsageUpdate {
    pub email: Option<String>,
    pub plan_tier: Option<String>,
    pub used_5h: Option<f64>,
    pub reset_5h_at: Option<i64>,
    pub used_weekly: Option<f64>,
    pub reset_weekly_at: Option<i64>,
    pub extra_json: Option<String>,
    pub sync_status: String,
    pub sync_error: Option<String>,
    pub synced_at: i64,
    pub update_label_if_default: Option<String>,
}

pub fn apply_usage_update(conn: &Connection, id: &str, u: &UsageUpdate) -> AppResult<()> {
    conn.execute(
        r#"
        UPDATE accounts
        SET
            email = COALESCE(?2, email),
            plan_tier = COALESCE(?3, plan_tier),
            used_5h = ?4,
            reset_5h_at = ?5,
            used_weekly = ?6,
            reset_weekly_at = ?7,
            extra_json = COALESCE(?8, extra_json),
            sync_status = ?9,
            sync_error = ?10,
            last_synced_at = ?11
        WHERE id = ?1
        "#,
        params![
            id,
            u.email,
            u.plan_tier,
            u.used_5h,
            u.reset_5h_at,
            u.used_weekly,
            u.reset_weekly_at,
            u.extra_json,
            u.sync_status,
            u.sync_error,
            u.synced_at,
        ],
    )?;

    if let Some(ref smart_label) = u.update_label_if_default {
        conn.execute(
            "UPDATE accounts SET label = ?2 WHERE id = ?1 AND (label = 'Default' OR label = 'Gemini' OR label = 'Claude' OR label = 'ChatGPT')",
            params![id, smart_label],
        )?;
    }
    Ok(())
}

pub fn apply_sync_failure(conn: &Connection, id: &str, status: &str, error: &str, synced_at: i64) -> AppResult<()> {
    conn.execute(
        "UPDATE accounts SET sync_status = ?2, sync_error = ?3, last_synced_at = ?4 WHERE id = ?1",
        params![id, status, error, synced_at],
    )?;
    Ok(())
}

pub fn cycle_bell(conn: &Connection, id: &str, window: &str) -> AppResult<BellMode> {
    let col = match window {
        "5h" => "bell_5h",
        "weekly" => "bell_weekly",
        _ => return Err(AppError::Validation(format!("Invalid bell window: {window}"))),
    };
    let sql = format!("SELECT {col} FROM accounts WHERE id = ?1");
    let current: String = conn
        .query_row(&sql, params![id], |r| r.get(0))
        .optional()?
        .ok_or_else(|| AppError::NotFound(format!("Account {id} not found")))?;
    let next = BellMode::from_str(&current).cycle();
    let update = format!("UPDATE accounts SET {col} = ?2 WHERE id = ?1");
    conn.execute(&update, params![id, next.as_str()])?;
    Ok(next)
}

pub fn set_bell(conn: &Connection, id: &str, window: &str, mode: BellMode) -> AppResult<()> {
    let col = match window {
        "5h" => "bell_5h",
        "weekly" => "bell_weekly",
        _ => return Err(AppError::Validation(format!("Invalid bell window: {window}"))),
    };
    let update = format!("UPDATE accounts SET {col} = ?2 WHERE id = ?1");
    let changed = conn.execute(&update, params![id, mode.as_str()])?;
    if changed == 0 {
        return Err(AppError::NotFound(format!("Account {id} not found")));
    }
    Ok(())
}

pub fn set_account_token(conn: &Connection, id: &str, raw_token: Option<&str>) -> AppResult<()> {
    let blob: Option<Vec<u8>> = match raw_token.map(str::trim).filter(|s| !s.is_empty()) {
        Some(tok) => Some(protect_secret(tok.as_bytes())?),
        None => None,
    };
    let changed = conn.execute(
        "UPDATE accounts SET encrypted_token = ?2 WHERE id = ?1",
        params![id, blob],
    )?;
    if changed == 0 {
        return Err(AppError::NotFound(format!("Account {id} not found")));
    }
    Ok(())
}

pub fn update_reconnected_account(
    conn: &Connection,
    id: &str,
    email: Option<&str>,
    plan_tier: Option<&str>,
    source_type: AccountSource,
    profile_path: Option<&str>,
    raw_token: Option<&str>,
) -> AppResult<()> {
    let blob: Option<Vec<u8>> = match raw_token.map(str::trim).filter(|s| !s.is_empty()) {
        Some(tok) => Some(protect_secret(tok.as_bytes())?),
        None => None,
    };
    let changed = conn.execute(
        r#"
        UPDATE accounts
        SET email = COALESCE(?2, email),
            plan_tier = COALESCE(?3, plan_tier),
            source_type = ?4,
            profile_path = COALESCE(?5, profile_path),
            encrypted_token = COALESCE(?6, encrypted_token),
            sync_status = 'idle',
            sync_error = NULL
        WHERE id = ?1
        "#,
        params![
            id,
            email,
            plan_tier,
            source_type.as_str(),
            profile_path,
            blob
        ],
    )?;
    if changed == 0 {
        return Err(AppError::NotFound(format!("Account {id} not found")));
    }
    Ok(())
}

pub fn update_account_profile_path(
    conn: &Connection,
    id: &str,
    profile_path: &str,
) -> AppResult<()> {
    let changed = conn.execute(
        "UPDATE accounts SET profile_path = ?2 WHERE id = ?1",
        params![id, profile_path],
    )?;
    if changed == 0 {
        return Err(AppError::NotFound(format!("Account {id} not found")));
    }
    Ok(())
}

pub struct AccountMetaPatch {
    pub label: Option<String>,
    pub accent_color: Option<String>,
    pub plan_tier: Option<String>,
    pub used_5h: Option<Option<f64>>,
    pub reset_5h_at: Option<Option<i64>>,
    pub used_weekly: Option<Option<f64>>,
    pub reset_weekly_at: Option<Option<i64>>,
}

pub fn update_account_meta(conn: &Connection, id: &str, patch: &AccountMetaPatch) -> AppResult<()> {
    let existing = get_account(conn, id)?
        .ok_or_else(|| AppError::NotFound(format!("Account {id} not found")))?;

    let label = patch
        .label
        .as_ref()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or(existing.view.label);

    let accent = match &patch.accent_color {
        Some(s) if s.trim().is_empty() => None,
        Some(s) => Some(s.trim().to_string()),
        None => existing.view.accent_color,
    };
    let plan = match &patch.plan_tier {
        Some(s) if s.trim().is_empty() => None,
        Some(s) => Some(s.trim().to_string()),
        None => existing.view.plan_tier,
    };
    let u5 = patch.used_5h.unwrap_or(existing.view.used_5h).map(|v| v.clamp(0.0, 100.0));
    let r5 = patch.reset_5h_at.unwrap_or(existing.view.reset_5h_at);
    let uw = patch.used_weekly.unwrap_or(existing.view.used_weekly).map(|v| v.clamp(0.0, 100.0));
    let rw = patch.reset_weekly_at.unwrap_or(existing.view.reset_weekly_at);

    conn.execute(
        "UPDATE accounts SET label = ?2, accent_color = ?3, plan_tier = ?4, used_5h = ?5, reset_5h_at = ?6, used_weekly = ?7, reset_weekly_at = ?8 WHERE id = ?1",
        params![id, label, accent, plan, u5, r5, uw, rw],
    )?;
    Ok(())
}

pub fn delete_account(conn: &Connection, id: &str) -> AppResult<Option<AccountRecord>> {
    let existing = get_account(conn, id)?;
    if existing.is_some() {
        conn.execute("DELETE FROM accounts WHERE id = ?1", params![id])?;
    }
    Ok(existing)
}

pub fn reorder_accounts(conn: &Connection, ordered_ids: &[String]) -> AppResult<()> {
    let tx = conn.unchecked_transaction()?;
    for (idx, id) in ordered_ids.iter().enumerate() {
        tx.execute(
            "UPDATE accounts SET sort_order = ?2 WHERE id = ?1",
            params![id, idx as i64],
        )?;
    }
    tx.commit()?;
    Ok(())
}

pub fn mark_reset_fired(
    conn: &Connection,
    account: &AccountView,
    window: &str,
    reset_at: i64,
    fired_at: i64,
    consume_once: bool,
    record_event: bool,
    clear_reset_timestamp: bool,
) -> AppResult<()> {
    let tx = conn.unchecked_transaction()?;
    match window {
        "5h" => {
            let next_reset = if clear_reset_timestamp { None } else { account.reset_5h_at };
            if consume_once {
                tx.execute(
                    "UPDATE accounts SET last_notified_5h_reset = ?2, bell_5h = 'off', used_5h = 0.0, reset_5h_at = ?3 WHERE id = ?1",
                    params![account.id, reset_at, next_reset],
                )?;
            } else {
                tx.execute(
                    "UPDATE accounts SET last_notified_5h_reset = ?2, used_5h = 0.0, reset_5h_at = ?3 WHERE id = ?1",
                    params![account.id, reset_at, next_reset],
                )?;
            }
        }
        "weekly" => {
            let next_reset = if clear_reset_timestamp { None } else { account.reset_weekly_at };
            if consume_once {
                tx.execute(
                    "UPDATE accounts SET last_notified_weekly_reset = ?2, bell_weekly = 'off', used_weekly = 0.0, reset_weekly_at = ?3 WHERE id = ?1",
                    params![account.id, reset_at, next_reset],
                )?;
            } else {
                tx.execute(
                    "UPDATE accounts SET last_notified_weekly_reset = ?2, used_weekly = 0.0, reset_weekly_at = ?3 WHERE id = ?1",
                    params![account.id, reset_at, next_reset],
                )?;
            }
        }
        _ => return Err(AppError::Validation("Invalid window".into())),
    }

    if record_event {
        tx.execute(
            "INSERT INTO reset_events (account_id, provider, account_label, window_kind, reset_at, fired_at, acknowledged) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0)",
            params![
                account.id,
                account.provider.as_str(),
                account.label,
                window,
                reset_at,
                fired_at
            ],
        )?;

        // Keep last 60 reset events
        tx.execute(
            "DELETE FROM reset_events WHERE id NOT IN (SELECT id FROM reset_events ORDER BY id DESC LIMIT 60)",
            [],
        )?;
    }

    tx.commit()?;
    Ok(())
}

pub fn list_reset_events(conn: &Connection, limit: i64) -> AppResult<Vec<ResetEvent>> {
    let mut stmt = conn.prepare(
        "SELECT id, account_id, provider, account_label, window_kind, reset_at, fired_at, acknowledged FROM reset_events ORDER BY id DESC LIMIT ?1",
    )?;
    let rows = stmt.query_map(params![limit.clamp(1, 100)], |r| {
        let p_str: String = r.get(2)?;
        let ack_int: i64 = r.get(7)?;
        Ok(ResetEvent {
            id: r.get(0)?,
            account_id: r.get(1)?,
            provider: Provider::from_str(&p_str).unwrap_or(Provider::Gemini),
            account_label: r.get(3)?,
            window_kind: r.get(4)?,
            reset_at: r.get(5)?,
            fired_at: r.get(6)?,
            acknowledged: ack_int != 0,
        })
    })?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

pub fn acknowledge_events(conn: &Connection) -> AppResult<()> {
    conn.execute("UPDATE reset_events SET acknowledged = 1 WHERE acknowledged = 0", [])?;
    Ok(())
}

pub fn get_settings(conn: &Connection) -> AppResult<AppSettings> {
    let raw: Option<String> = conn
        .query_row(
            "SELECT value FROM settings WHERE key = 'app_settings'",
            [],
            |r| r.get(0),
        )
        .optional()?;
    let mut s = match raw {
        Some(json) => serde_json::from_str::<AppSettings>(&json).unwrap_or_default(),
        None => AppSettings::default(),
    };
    s.volume = s.volume.clamp(0.0, 1.0);
    s.poll_open_secs = s.poll_open_secs.clamp(30, 3600);
    s.poll_tray_secs = s.poll_tray_secs.clamp(60, 7200);
    if s.display_mode != "left" {
        s.display_mode = "used".into();
    }
    Ok(s)
}

pub fn save_settings(conn: &Connection, settings: &AppSettings) -> AppResult<()> {
    let json = serde_json::to_string(settings)?;
    conn.execute(
        "INSERT INTO settings (key, value) VALUES ('app_settings', ?1) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![json],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mem_db() -> Connection {
        let conn = Connection::open_in_memory().expect("mem db");
        migrate(&conn).expect("migrate");
        conn
    }

    #[test]
    fn fullscreen_default_preserves_existing_settings() {
        let conn = mem_db();
        let mut old = serde_json::to_value(AppSettings::default()).unwrap();
        old.as_object_mut().unwrap().remove("pauseOnFullscreen");
        old["muted"] = true.into();
        conn.execute("INSERT OR REPLACE INTO settings (key, value) VALUES ('app_settings', ?1)", [old.to_string()]).unwrap();
        let mut settings = get_settings(&conn).unwrap();
        assert!(settings.muted && settings.pause_on_fullscreen);
        settings.pause_on_fullscreen = false;
        save_settings(&conn, &settings).unwrap();
        assert!(!get_settings(&conn).unwrap().pause_on_fullscreen);
    }

    #[test]
    fn dashboard_releases_sqlite_before_reading_sync_status() {
        let db = std::sync::Mutex::new(mem_db());
        crate::read_dashboard(&db, std::path::Path::new("."), || {
            let _worker = db.try_lock().expect("sync worker must be able to read SQLite");
            Ok(Default::default())
        }).expect("dashboard read");
    }

    #[test]
    fn bell_cycle_and_once_consumption() {
        let conn = mem_db();
        insert_account(
            &conn,
            &NewAccountInput {
                id: "acc-1".into(),
                provider: Provider::Gemini,
                label: "Main Gemini".into(),
                email: Some("me@example.com".into()),
                plan_tier: Some("Pro".into()),
                source_type: AccountSource::AgyDefault,
                profile_path: None,
                accent_color: None,
                used_5h: Some(42.0),
                reset_5h_at: Some(1_800_000_000),
                used_weekly: Some(10.0),
                reset_weekly_at: Some(1_800_500_000),
                extra_json: None,
                sync_status: "ok".into(),
                sync_error: None,
            },
        )
        .expect("insert");

        assert_eq!(cycle_bell(&conn, "acc-1", "5h").unwrap(), BellMode::Always);
        assert_eq!(cycle_bell(&conn, "acc-1", "5h").unwrap(), BellMode::Once);

        let rec = get_account(&conn, "acc-1").unwrap().unwrap();
        // Bell off on weekly should NOT record a reset_event
        mark_reset_fired(&conn, &rec.view, "weekly", 1_800_500_000, 1_800_500_005, false, false, false).unwrap();
        assert_eq!(list_reset_events(&conn, 10).unwrap().len(), 0);

        mark_reset_fired(&conn, &rec.view, "5h", 1_800_000_000, 1_800_000_005, true, true, false).unwrap();

        let after = get_account(&conn, "acc-1").unwrap().unwrap();
        assert_eq!(after.view.bell_5h, BellMode::Off);
        assert_eq!(after.view.used_5h, Some(0.0));
        assert_eq!(after.view.last_notified_5h_reset, Some(1_800_000_000));
        assert_eq!(after.view.last_notified_weekly_reset, Some(1_800_500_000));

        let events = list_reset_events(&conn, 10).unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].window_kind, "5h");
        assert!(!events[0].acknowledged);

        acknowledge_events(&conn).unwrap();
        let events2 = list_reset_events(&conn, 10).unwrap();
        assert!(events2[0].acknowledged);
    }

    #[test]
    fn dpapi_token_never_leaks_to_view() {
        let conn = mem_db();
        insert_account(
            &conn,
            &NewAccountInput {
                id: "cl-1".into(),
                provider: Provider::Claude,
                label: "Claude Pro".into(),
                email: None,
                plan_tier: Some("Pro".into()),
                source_type: AccountSource::ClaudeDefault,
                profile_path: None,
                accent_color: None,
                used_5h: None,
                reset_5h_at: None,
                used_weekly: None,
                reset_weekly_at: None,
                extra_json: None,
                sync_status: "needs_auth".into(),
                sync_error: None,
            },
        )
        .unwrap();

        set_account_token(&conn, "cl-1", Some("synthetic-round-trip")).unwrap();
        let rec = get_account(&conn, "cl-1").unwrap().unwrap();
        assert!(rec.view.has_token);
        assert_eq!(rec.decrypt_token().unwrap().as_deref(), Some("synthetic-round-trip"));
        let view_json = serde_json::to_string(&rec.view).unwrap();
        assert!(!view_json.contains("synthetic-round-trip"));
    }

    #[test]
    fn migration_v2_resets_unisolated_gemini_only() {
        let conn = Connection::open_in_memory().expect("mem db");
        conn.execute_batch(
            r#"
            CREATE TABLE accounts (
                id TEXT PRIMARY KEY,
                provider TEXT NOT NULL,
                label TEXT NOT NULL,
                email TEXT,
                plan_tier TEXT,
                source_type TEXT NOT NULL,
                profile_path TEXT,
                encrypted_token BLOB,
                accent_color TEXT,
                sort_order INTEGER NOT NULL DEFAULT 0,
                used_5h REAL,
                reset_5h_at INTEGER,
                used_weekly REAL,
                reset_weekly_at INTEGER,
                extra_json TEXT,
                bell_5h TEXT NOT NULL DEFAULT 'off',
                bell_weekly TEXT NOT NULL DEFAULT 'off',
                last_notified_5h_reset INTEGER,
                last_notified_weekly_reset INTEGER,
                last_synced_at INTEGER,
                sync_status TEXT NOT NULL DEFAULT 'idle',
                sync_error TEXT
            );
            CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
            CREATE TABLE reset_events (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                account_id TEXT NOT NULL,
                provider TEXT NOT NULL,
                account_label TEXT NOT NULL,
                window_kind TEXT NOT NULL,
                reset_at INTEGER NOT NULL,
                fired_at INTEGER NOT NULL,
                acknowledged INTEGER NOT NULL DEFAULT 0
            );
            PRAGMA user_version = 1;
            "#,
        )
        .unwrap();

        insert_account(
            &conn,
            &NewAccountInput {
                id: "gem-def".into(),
                provider: Provider::Gemini,
                label: "studio".into(),
                email: Some("studio@example.invalid".into()),
                plan_tier: Some("Google".into()),
                source_type: AccountSource::AgyDefault,
                profile_path: None,
                accent_color: None,
                used_5h: Some(15.0),
                reset_5h_at: Some(1_800_000_000),
                used_weekly: Some(29.0),
                reset_weekly_at: Some(1_800_500_000),
                extra_json: None,
                sync_status: "ok".into(),
                sync_error: None,
            },
        )
        .unwrap();

        insert_account(
            &conn,
            &NewAccountInput {
                id: "gem-iso".into(),
                provider: Provider::Gemini,
                label: "writing".into(),
                email: Some("writing@example.invalid".into()),
                plan_tier: Some("Google".into()),
                source_type: AccountSource::AgyIsolated,
                profile_path: Some("C:\\tmp\\gem".into()),
                accent_color: None,
                used_5h: Some(15.0),
                reset_5h_at: Some(1_800_000_000),
                used_weekly: Some(29.0),
                reset_weekly_at: Some(1_800_500_000),
                extra_json: None,
                sync_status: "ok".into(),
                sync_error: None,
            },
        )
        .unwrap();

        insert_account(
            &conn,
            &NewAccountInput {
                id: "gpt-1".into(),
                provider: Provider::Chatgpt,
                label: "research".into(),
                email: Some("research@example.invalid".into()),
                plan_tier: Some("Plus".into()),
                source_type: AccountSource::CodexHome,
                profile_path: Some("C:\\tmp\\codex".into()),
                accent_color: None,
                used_5h: Some(50.0),
                reset_5h_at: Some(1_800_000_000),
                used_weekly: Some(20.0),
                reset_weekly_at: Some(1_800_500_000),
                extra_json: None,
                sync_status: "ok".into(),
                sync_error: None,
            },
        )
        .unwrap();

        migrate(&conn).expect("migrate to v2");

        let g_def = get_account(&conn, "gem-def").unwrap().unwrap();
        assert_eq!(g_def.view.used_5h, Some(15.0));
        assert_eq!(g_def.view.sync_status, "ok");

        let g_iso = get_account(&conn, "gem-iso").unwrap().unwrap();
        assert_eq!(g_iso.view.used_5h, None);
        assert_eq!(g_iso.view.used_weekly, None);
        assert_eq!(g_iso.view.reset_5h_at, None);
        assert_eq!(g_iso.view.reset_weekly_at, None);
        assert_eq!(g_iso.view.sync_status, "needs_auth");

        let gpt = get_account(&conn, "gpt-1").unwrap().unwrap();
        assert_eq!(gpt.view.used_5h, Some(50.0));
        assert_eq!(gpt.view.sync_status, "ok");
    }

    #[test]
    fn update_reconnected_account_preserves_existing_token_when_none() {
        let conn = mem_db();
        insert_account(
            &conn,
            &NewAccountInput {
                id: "cl-reconn".into(),
                provider: Provider::Claude,
                label: "Claude".into(),
                email: Some("me@example.com".into()),
                plan_tier: Some("Pro".into()),
                source_type: AccountSource::ClaudeDefault,
                profile_path: None,
                accent_color: None,
                used_5h: None,
                reset_5h_at: None,
                used_weekly: None,
                reset_weekly_at: None,
                extra_json: None,
                sync_status: "ok".into(),
                sync_error: None,
            },
        )
        .unwrap();

        set_account_token(&conn, "cl-reconn", Some("setup-tok-1")).unwrap();
        update_reconnected_account(
            &conn,
            "cl-reconn",
            Some("me@example.com"),
            Some("Max"),
            AccountSource::ClaudeIsolated,
            Some("C:\\profiles\\cl"),
            None,
        )
        .unwrap();

        let rec = get_account(&conn, "cl-reconn").unwrap().unwrap();
        assert!(rec.view.has_token);
        assert_eq!(rec.decrypt_token().unwrap().as_deref(), Some("setup-tok-1"));
        assert_eq!(rec.view.plan_tier.as_deref(), Some("Max"));

        update_reconnected_account(
            &conn,
            "cl-reconn",
            None,
            None,
            AccountSource::ClaudeIsolated,
            None,
            Some("setup-tok-2"),
        )
        .unwrap();
        let rec2 = get_account(&conn, "cl-reconn").unwrap().unwrap();
        assert_eq!(rec2.decrypt_token().unwrap().as_deref(), Some("setup-tok-2"));
    }
}

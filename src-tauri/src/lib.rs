pub mod audio;
pub mod crypto;
pub mod db;
mod desktop;
pub mod error;
mod fullscreen;
pub mod keyring;
pub mod providers;
pub mod scheduler;
pub mod startup;
pub mod state;
pub mod switcher;
pub mod tray;

use crate::audio::{play_reset_cue, ResetKind};
use crate::db::{
    AccountMetaPatch, AccountSource, AccountView, AppSettings, BellMode, NewAccountInput,
    Provider, ResetEvent,
};
use crate::error::{AppError, AppResult};
use crate::providers::claude;
use crate::providers::codex;
use crate::providers::gemini;
use crate::providers::{discover_local_profiles, label_from_email_or_fallback, DiscoveryReport};
use crate::scheduler::spawn_background_runtime;
use crate::state::{AppState, LockExt, SchedulerSignal};
use crate::tray::{
    build_tray, hibernate_main_window, show_or_recreate_main_window, update_tray_tooltip,
};
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::Mutex;
use tauri::{AppHandle, Emitter, Manager, RunEvent, State, WindowEvent};
use tokio::sync::mpsc;

fn deserialize_double_option<'de, T, D>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    Deserialize::deserialize(deserializer).map(Some)
}

fn normalize_win_path(raw: &str) -> String {
    raw.trim()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_ascii_lowercase()
}

fn is_path_inside_dir(child: &str, parent: &Path) -> bool {
    let child_norm = normalize_win_path(child);
    let parent_norm = normalize_win_path(&parent.to_string_lossy());
    if child_norm.is_empty() || parent_norm.is_empty() {
        return false;
    }
    child_norm == parent_norm
        || child_norm
            .strip_prefix(&parent_norm)
            .is_some_and(|rest| rest.starts_with('\\'))
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BootstrapPayload {
    pub fullscreen_paused: bool,
    pub accounts: Vec<AccountView>,
    pub settings: AppSettings,
    pub reset_events: Vec<ResetEvent>,
    pub version: String,
    pub data_dir: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct LoginProgressPayload {
    login_id: String,
    provider: Provider,
    stage: String,
    auth_url: Option<String>,
    message: Option<String>,
    account_id: Option<String>,
}

fn build_bootstrap_inner(state: &AppState) -> AppResult<BootstrapPayload> {
    let mut data = read_dashboard(&state.db, &state.data_dir, || Ok(state.syncing_ids.guard()?.clone()))?;
    data.fullscreen_paused = state.fullscreen.paused();
    let switch_meta = switcher::compute_switch_meta(state, &data.accounts);
    for acc in &mut data.accounts {
        if let Some(meta) = switch_meta.get(&acc.id) {
            acc.is_active = meta.is_active;
            acc.can_switch = meta.can_switch;
            acc.has_desktop_session = meta.has_desktop_session;
        }
    }
    Ok(data)
}

fn read_dashboard(
    db: &Mutex<rusqlite::Connection>,
    data_dir: &std::path::Path,
    syncing_snapshot: impl FnOnce() -> AppResult<HashSet<String>>,
) -> AppResult<BootstrapPayload> {
    let (records, mut settings, reset_events) = {
        let conn = db.guard()?;
        (
            db::list_accounts(&conn)?,
            db::get_settings(&conn)?,
            db::list_reset_events(&conn, 30)?,
        )
    };
    // Never hold SQLite while waiting for the scheduler's in-flight set.
    let syncing = syncing_snapshot()?;
    let mut accounts: Vec<AccountView> = records
        .into_iter()
        .map(|mut r| {
            r.view.is_syncing = syncing.contains(&r.view.id);
            r.view
        })
        .collect();
    settings.start_with_windows = startup::is_auto_start_enabled();
    accounts.sort_by_key(|a| a.sort_order);

    Ok(BootstrapPayload {
        fullscreen_paused: false,
        accounts,
        settings,
        reset_events,
        version: env!("CARGO_PKG_VERSION").to_string(),
        data_dir: data_dir.to_string_lossy().to_string(),
    })
}

#[tauri::command]
async fn get_bootstrap(state: State<'_, AppState>) -> AppResult<BootstrapPayload> {
    build_bootstrap_inner(&state)
}

#[tauri::command]
fn sync_all(state: State<'_, AppState>) -> AppResult<()> {
    state.signal(SchedulerSignal::SyncAll);
    Ok(())
}

#[tauri::command]
fn sync_account(state: State<'_, AppState>, account_id: String) -> AppResult<()> {
    state.signal(SchedulerSignal::SyncAccount(account_id));
    Ok(())
}

#[tauri::command]
async fn scan_local_profiles(
    app: AppHandle,
    state: State<'_, AppState>,
) -> AppResult<DiscoveryReport> {
    let discovered = discover_local_profiles(&state, &state.data_dir).await?;
    let mut added_count = 0usize;
    let mut skipped_count = 0usize;
    let mut notes = Vec::new();
    let mut added_ids = Vec::new();

    {
        let conn = state.db.guard()?;
        let existing_records = db::list_accounts(&conn)?;
        for item in discovered {
            let source_exists = db::find_existing_source(
                &conn,
                item.provider,
                item.source_type,
                item.profile_path.as_deref(),
            )?
            .is_some();
            let duplicate_codex = if item.provider == Provider::Chatgpt {
                let cand_auth = item
                    .profile_path
                    .as_deref()
                    .and_then(|p| switcher::read_codex_auth(&std::path::Path::new(p).join("auth.json")));
                match cand_auth {
                    Some(ref cand) => existing_records.iter().any(|r| {
                        r.view.provider == Provider::Chatgpt
                            && r.view
                                .profile_path
                                .as_deref()
                                .and_then(|p| switcher::read_codex_auth(&std::path::Path::new(p).join("auth.json")))
                                .is_some_and(|ex| ex.same_account(cand))
                    }),
                    None => item.email.as_deref().is_some_and(|em| {
                        db::find_account_by_provider_email(&conn, item.provider, em)
                            .ok()
                            .flatten()
                            .is_some()
                    }),
                }
            } else {
                item.email.as_deref().is_some_and(|em| {
                    db::find_account_by_provider_email(&conn, item.provider, em)
                        .ok()
                        .flatten()
                        .is_some()
                })
            };

            if source_exists || duplicate_codex {
                skipped_count += 1;
                if let Some(p) = item.profile_path.as_deref() {
                    if is_path_inside_dir(p, &state.data_dir) {
                        let _ = std::fs::remove_dir_all(p);
                    }
                }
            } else {
                notes.push(format!(
                    "Added {} ({})",
                    item.label,
                    item.provider.display_name()
                ));
                added_ids.push(item.id.clone());
                db::insert_account(&conn, &item)?;
                added_count += 1;
            }
        }
    }

    if !added_ids.is_empty() {
        state.signal(SchedulerSignal::RefreshWatchers);
    }
    for id in added_ids {
        state.signal(SchedulerSignal::SyncAccount(id));
    }

    let _ = app.emit("state-updated", ());
    update_tray_tooltip(&app);

    Ok(DiscoveryReport {
        added_count,
        updated_count: 0,
        skipped_count,
        notes,
    })
}

#[tauri::command]
fn cycle_bell(
    app: AppHandle,
    state: State<'_, AppState>,
    account_id: String,
    window_kind: String,
) -> AppResult<BellMode> {
    let next = {
        let conn = state.db.guard()?;
        db::cycle_bell(&conn, &account_id, &window_kind)?
    };
    let _ = app.emit("state-updated", ());
    Ok(next)
}

#[tauri::command]
fn set_bell(
    app: AppHandle,
    state: State<'_, AppState>,
    account_id: String,
    window_kind: String,
    mode: BellMode,
) -> AppResult<()> {
    {
        let conn = state.db.guard()?;
        db::set_bell(&conn, &account_id, &window_kind, mode)?;
    }
    let _ = app.emit("state-updated", ());
    Ok(())
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManualAccountRequest {
    pub provider: Provider,
    pub label: String,
    pub email: Option<String>,
    pub plan_tier: Option<String>,
    pub used_5h: Option<f64>,
    pub reset_5h_at: Option<i64>,
    pub used_weekly: Option<f64>,
    pub reset_weekly_at: Option<i64>,
    pub accent_color: Option<String>,
    pub raw_token: Option<String>,
}

#[tauri::command]
fn add_manual_account(
    app: AppHandle,
    state: State<'_, AppState>,
    req: ManualAccountRequest,
) -> AppResult<AccountView> {
    let label = req.label.trim().to_string();
    if label.is_empty() {
        return Err(AppError::Validation("Account name cannot be empty".into()));
    }

    let id = uuid::Uuid::new_v4().to_string();
    let has_tok = req
        .raw_token
        .as_deref()
        .map(str::trim)
        .is_some_and(|s| !s.is_empty());

    let source_type = if req.provider == Provider::Claude && has_tok {
        AccountSource::ClaudeIsolated
    } else {
        AccountSource::Manual
    };

    let input = NewAccountInput {
        id: id.clone(),
        provider: req.provider,
        label,
        email: req.email.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()),
        plan_tier: req
            .plan_tier
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty()),
        source_type,
        profile_path: None,
        accent_color: req.accent_color,
        used_5h: req.used_5h.map(|v| v.clamp(0.0, 100.0)),
        reset_5h_at: req.reset_5h_at,
        used_weekly: req.used_weekly.map(|v| v.clamp(0.0, 100.0)),
        reset_weekly_at: req.reset_weekly_at,
        extra_json: None,
        sync_status: if has_tok { "idle".into() } else { "manual".into() },
        sync_error: None,
    };

    let view = {
        let conn = state.db.guard()?;
        db::insert_account(&conn, &input)?;
        if has_tok {
            db::set_account_token(&conn, &id, req.raw_token.as_deref())?;
        }
        db::get_account(&conn, &id)?
            .ok_or_else(|| AppError::Internal("Failed to read inserted account".into()))?
            .view
    };

    if has_tok {
        state.signal(SchedulerSignal::SyncAccount(id));
    }
    let _ = app.emit("state-updated", ());
    update_tray_tooltip(&app);
    Ok(view)
}

#[tauri::command]
fn start_provider_login(
    app: AppHandle,
    state: State<'_, AppState>,
    provider: Provider,
    label: Option<String>,
    reconnect_account_id: Option<String>,
) -> AppResult<String> {
    let login_id = uuid::Uuid::new_v4().to_string();
    let login_id_clone = login_id.clone();
    let app_clone = app.clone();
    let custom_label = label
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let reconnect_id = reconnect_account_id
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let profile_dir = match provider {
        Provider::Gemini => state.data_dir.join("profiles").join("gemini").join(&login_id),
        Provider::Chatgpt => state.data_dir.join("profiles").join("codex").join(&login_id),
        Provider::Claude => state.data_dir.join("profiles").join("claude").join(&login_id),
    };

    let _ = app.emit(
        "login-progress",
        LoginProgressPayload {
            login_id: login_id.clone(),
            provider,
            stage: "started".into(),
            auth_url: None,
            message: Some(format!(
                "Opening {} sign-in flow in browser...",
                provider.display_name()
            )),
            account_id: None,
        },
    );

    tauri::async_runtime::spawn(async move {
        let st = app_clone.state::<AppState>();
        let emit_url = |url: String| {
            let _ = app_clone.emit(
                "login-progress",
                LoginProgressPayload {
                    login_id: login_id_clone.clone(),
                    provider,
                    stage: "url".into(),
                    auth_url: Some(url),
                    message: Some("Complete sign-in in your browser window.".into()),
                    account_id: None,
                },
            );
        };

        let result: AppResult<(Option<String>, Option<String>, AccountSource, Option<String>)> = match provider {
            Provider::Gemini => gemini::run_isolated_login(&st, &st.data_dir, &login_id_clone, &profile_dir, emit_url)
                .await
                .map(|(email, cred_json)| {
                    (
                        email,
                        Some("Google".into()),
                        AccountSource::AgyIsolated,
                        Some(cred_json),
                    )
                }),
            Provider::Chatgpt => codex::run_isolated_login(&st, &login_id_clone, &profile_dir, emit_url)
                .await
                .map(|(email, plan)| (email, plan, AccountSource::CodexHome, None)),
            Provider::Claude => claude::run_isolated_login(&st, &login_id_clone, &profile_dir, emit_url)
                .await
                .map(|(email, plan)| (email, plan, AccountSource::ClaudeIsolated, None)),
        };

        match result {
            Ok((email, plan, source_type, raw_token)) => {
                let profile_str = profile_dir.to_string_lossy().to_string();
                let resolved_target = if reconnect_id.is_some() {
                    reconnect_id.clone()
                } else if let Some(ref em) = email {
                    st.db
                        .guard()
                        .ok()
                        .and_then(|c| db::find_account_by_provider_email(&c, provider, em).ok())
                        .flatten()
                } else {
                    None
                };

                let saved_id_res: AppResult<String> = if let Some(ref existing_id) = resolved_target {
                    let old_profile = st.db.guard().ok().and_then(|c| {
                        db::get_account(&c, existing_id)
                            .ok()
                            .flatten()
                            .and_then(|r| r.view.profile_path)
                    });
                    let upd = st.db.guard().and_then(|conn| {
                        db::update_reconnected_account(
                            &conn,
                            existing_id,
                            email.as_deref(),
                            plan.as_deref(),
                            source_type,
                            Some(&profile_str),
                            raw_token.as_deref(),
                        )
                    });
                    if upd.is_ok() {
                        if let Some(old_p) = old_profile {
                            if !is_path_inside_dir(&old_p, Path::new(&profile_str))
                                && is_path_inside_dir(&old_p, &st.data_dir)
                            {
                                let _ = std::fs::remove_dir_all(old_p);
                            }
                        }
                    }
                    upd.map(|()| existing_id.clone())
                } else {
                    let final_label = custom_label.unwrap_or_else(|| {
                        label_from_email_or_fallback(email.as_deref(), provider.display_name())
                    });
                    let new_id = uuid::Uuid::new_v4().to_string();
                    st.db
                        .guard()
                        .and_then(|conn| {
                            db::insert_account(
                                &conn,
                                &NewAccountInput {
                                    id: new_id.clone(),
                                    provider,
                                    label: final_label,
                                    email,
                                    plan_tier: plan,
                                    source_type,
                                    profile_path: Some(profile_str),
                                    accent_color: None,
                                    used_5h: None,
                                    reset_5h_at: None,
                                    used_weekly: None,
                                    reset_weekly_at: None,
                                    extra_json: None,
                                    sync_status: "idle".into(),
                                    sync_error: None,
                                },
                            )?;
                            if let Some(ref tok) = raw_token {
                                db::set_account_token(&conn, &new_id, Some(tok))?;
                            }
                            Ok(new_id)
                        })
                };

                match saved_id_res {
                    Ok(target_id) => {
                        st.signal(SchedulerSignal::RefreshWatchers);
                        st.signal(SchedulerSignal::SyncAccount(target_id.clone()));
                        let _ = app_clone.emit("state-updated", ());
                        update_tray_tooltip(&app_clone);
                        let _ = app_clone.emit(
                            "login-progress",
                            LoginProgressPayload {
                                login_id: login_id_clone,
                                provider,
                                stage: "completed".into(),
                                auth_url: None,
                                message: Some(if reconnect_id.is_some() {
                                    "Account reconnected!".into()
                                } else {
                                    "Account connected!".into()
                                }),
                                account_id: Some(target_id),
                            },
                        );
                    }
                    Err(e) => {
                        let _ = app_clone.emit(
                            "login-progress",
                            LoginProgressPayload {
                                login_id: login_id_clone,
                                provider,
                                stage: "error".into(),
                                auth_url: None,
                                message: Some(e.to_string()),
                                account_id: None,
                            },
                        );
                    }
                }
            }
            Err(e) => {
                let _ = std::fs::remove_dir_all(&profile_dir);
                let _ = app_clone.emit(
                    "login-progress",
                    LoginProgressPayload {
                        login_id: login_id_clone,
                        provider,
                        stage: "error".into(),
                        auth_url: None,
                        message: Some(e.to_string()),
                        account_id: None,
                    },
                );
            }
        }
    });

    Ok(login_id)
}

#[tauri::command]
fn cancel_provider_login(state: State<'_, AppState>, login_id: String) -> AppResult<()> {
    let pid_opt = {
        let mut map = state.active_logins.guard()?;
        map.remove(&login_id)
    };
    #[cfg(windows)]
    if let Some(pid) = pid_opt {
        use std::os::windows::process::CommandExt;
        use std::process::Stdio;
        let _ = std::process::Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(crate::providers::CREATE_NO_WINDOW)
            .status();
    }
    #[cfg(not(windows))]
    let _ = pid_opt;
    Ok(())
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateAccountRequest {
    pub account_id: String,
    pub label: Option<String>,
    pub accent_color: Option<String>,
    pub plan_tier: Option<String>,
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub used_5h: Option<Option<f64>>,
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub reset_5h_at: Option<Option<i64>>,
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub used_weekly: Option<Option<f64>>,
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub reset_weekly_at: Option<Option<i64>>,
}

#[tauri::command]
fn update_account(
    app: AppHandle,
    state: State<'_, AppState>,
    req: UpdateAccountRequest,
) -> AppResult<()> {
    {
        let conn = state.db.guard()?;
        db::update_account_meta(
            &conn,
            &req.account_id,
            &AccountMetaPatch {
                label: req.label,
                accent_color: req.accent_color,
                plan_tier: req.plan_tier,
                used_5h: req.used_5h,
                reset_5h_at: req.reset_5h_at,
                used_weekly: req.used_weekly,
                reset_weekly_at: req.reset_weekly_at,
            },
        )?;
    }
    let _ = app.emit("state-updated", ());
    update_tray_tooltip(&app);
    state.signal(SchedulerSignal::Reschedule);
    Ok(())
}

#[tauri::command]
fn set_claude_token(
    app: AppHandle,
    state: State<'_, AppState>,
    account_id: String,
    token: Option<String>,
) -> AppResult<()> {
    {
        let conn = state.db.guard()?;
        db::set_account_token(&conn, &account_id, token.as_deref())?;
    }
    state.signal(SchedulerSignal::SyncAccount(account_id));
    let _ = app.emit("state-updated", ());
    Ok(())
}

#[tauri::command]
fn install_claude_telemetry_bridge(
    app: AppHandle,
    state: State<'_, AppState>,
    account_id: Option<String>,
) -> AppResult<String> {
    let msg = claude::install_statusline_bridge(&state.data_dir, account_id.as_deref())?;
    if let Some(id) = account_id {
        state.signal(SchedulerSignal::SyncAccount(id));
    }
    let _ = app.emit("state-updated", ());
    Ok(msg)
}

#[tauri::command]
async fn open_desktop_account(
    app: AppHandle,
    state: State<'_, AppState>,
    account_id: String,
) -> AppResult<switcher::SwitchAccountResult> {
    switcher::switch_account(&app, &state, &account_id).await
}

#[tauri::command]
async fn capture_claude_desktop_session(
    app: AppHandle,
    state: State<'_, AppState>,
    account_id: String,
) -> AppResult<String> {
    let msg = switcher::capture_claude_desktop_session(&state, &account_id).await?;
    let _ = app.emit("state-updated", ());
    Ok(msg)
}

#[tauri::command]
async fn prepare_new_claude_desktop_login(
    app: AppHandle,
    state: State<'_, AppState>,
) -> AppResult<String> {
    let msg = switcher::prepare_new_claude_desktop_login(&state).await?;
    let _ = app.emit("state-updated", ());
    Ok(msg)
}

#[tauri::command]
fn delete_account(
    app: AppHandle,
    state: State<'_, AppState>,
    account_id: String,
) -> AppResult<()> {
    let removed = {
        let conn = state.db.guard()?;
        db::delete_account(&conn, &account_id)?
    };
    if let Some(rec) = removed {
        // Only remove isolated profile folders inside AI MinMax's own data_dir
        if matches!(
            rec.view.source_type,
            AccountSource::AgyIsolated | AccountSource::ClaudeIsolated
        ) || (rec.view.source_type == AccountSource::CodexHome
            && rec
                .view
                .profile_path
                .as_deref()
                .is_some_and(|p| is_path_inside_dir(p, &state.data_dir)))
        {
            if let Some(p) = rec.view.profile_path {
                let _ = std::fs::remove_dir_all(p);
            }
        }
        let claude_vault = state.data_dir.join("vault").join("claude").join(&rec.view.id);
        if claude_vault.exists() {
            let _ = std::fs::remove_dir_all(claude_vault);
        }
        let telemetry_file = state
            .data_dir
            .join("telemetry")
            .join(format!("claude-{}.json", rec.view.id));
        if telemetry_file.exists() {
            let _ = std::fs::remove_file(telemetry_file);
        }
    }
    if let Ok(mut backoff) = state.error_backoff.guard() {
        backoff.remove(&account_id);
    }
    if let Ok(mut finished) = state.last_sync_finished.guard() {
        finished.remove(&account_id);
    }
    let _ = app.emit("state-updated", ());
    update_tray_tooltip(&app);
    Ok(())
}

#[tauri::command]
fn reorder_accounts(
    app: AppHandle,
    state: State<'_, AppState>,
    ordered_ids: Vec<String>,
) -> AppResult<()> {
    {
        let conn = state.db.guard()?;
        db::reorder_accounts(&conn, &ordered_ids)?;
    }
    let _ = app.emit("state-updated", ());
    Ok(())
}

#[tauri::command]
fn update_settings(
    app: AppHandle,
    state: State<'_, AppState>,
    patch: AppSettings,
) -> AppResult<AppSettings> {
    let current_autostart = startup::is_auto_start_enabled();
    if patch.start_with_windows != current_autostart {
        startup::set_auto_start_enabled(patch.start_with_windows)?;
    }
    let mut normalized = patch;
    normalized.volume = normalized.volume.clamp(0.0, 1.0);
    normalized.poll_open_secs = normalized.poll_open_secs.clamp(30, 3600);
    normalized.poll_tray_secs = normalized.poll_tray_secs.clamp(60, 7200);
    if normalized.display_mode != "left" {
        normalized.display_mode = "used".into();
    }
    normalized.start_with_windows = startup::is_auto_start_enabled();

    {
        let conn = state.db.guard()?;
        db::save_settings(&conn, &normalized)?;
    }
    state.fullscreen.enable(normalized.pause_on_fullscreen);
    let _ = app.emit("state-updated", ());
    update_tray_tooltip(&app);
    state.signal(SchedulerSignal::Reschedule);
    Ok(normalized)
}

#[tauri::command]
fn test_sound(state: State<'_, AppState>, kind: ResetKind) -> AppResult<()> {
    let settings = {
        let conn = state.db.guard()?;
        db::get_settings(&conn)?
    };
    let custom = match kind {
        ResetKind::FiveHour => settings.sound_5h_path.as_deref(),
        ResetKind::Weekly => settings.sound_weekly_path.as_deref(),
    };
    play_reset_cue(kind, settings.volume, custom)
}

#[tauri::command]
fn list_reset_events(state: State<'_, AppState>) -> AppResult<Vec<ResetEvent>> {
    let conn = state.db.guard()?;
    db::list_reset_events(&conn, 30)
}

#[tauri::command]
fn acknowledge_events(app: AppHandle, state: State<'_, AppState>) -> AppResult<()> {
    {
        let conn = state.db.guard()?;
        db::acknowledge_events(&conn)?;
    }
    let _ = app.emit("state-updated", ());
    Ok(())
}

#[tauri::command]
fn hide_to_tray(app: AppHandle, state: State<'_, AppState>) -> AppResult<()> {
    let close_to_tray = state
        .db
        .guard()
        .ok()
        .and_then(|c| db::get_settings(&c).ok())
        .map(|s| s.close_to_tray)
        .unwrap_or(true);
    if close_to_tray {
        hibernate_main_window(&app);
    } else {
        state.request_exit();
        app.exit(0);
    }
    Ok(())
}

#[tauri::command]
fn quit_app(app: AppHandle, state: State<'_, AppState>) -> AppResult<()> {
    state.request_exit();
    app.exit(0);
    Ok(())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let start_minimized = std::env::args().any(|a| a == "--minimized");

    let data_dir = match db::resolve_data_dir() {
        Ok(d) => d,
        Err(e) => {
            eprintln!("Failed to initialize AI MinMax data directory: {e}");
            return;
        }
    };
    if let Err(e) = keyring::restore_primary_backup_if_present(&data_dir) {
        eprintln!("Warning: failed to restore primary Gemini credential backup: {e}");
    }
    gemini::cleanup_stale_staging_dirs(&data_dir);

    let conn = match db::open_db(&data_dir) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("Failed to open AI MinMax SQLite DB: {e}");
            return;
        }
    };
    let _ = db::cleanup_orphaned_profiles(&data_dir, &conn);

    let (sync_tx, sync_rx) = mpsc::unbounded_channel();

    let fullscreen = fullscreen::Fullscreen::default();
    fullscreen.enable(db::get_settings(&conn).unwrap_or_default().pause_on_fullscreen);
    let app_state = AppState {
        fullscreen,
        data_dir,
        db: Mutex::new(conn),
        sync_tx,
        syncing_ids: Mutex::new(HashSet::new()),
        active_logins: Mutex::new(HashMap::new()),
        window_visible: AtomicBool::new(!start_minimized),
        allow_exit: AtomicBool::new(false),
        cached_codex_exe: Mutex::new(None),
        cached_agy_exe: Mutex::new(None),
        cached_claude_exe: Mutex::new(None),
        gemini_keyring_lock: tokio::sync::Mutex::new(()),
        switch_lock: tokio::sync::Mutex::new(()),
        active_gemini_email: Mutex::new(None),
        last_sync_finished: Mutex::new(HashMap::new()),
        error_backoff: Mutex::new(HashMap::new()),
    };

    let app = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            let _ = show_or_recreate_main_window(app);
        }))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_notification::init())
        .manage(app_state)
        .invoke_handler(tauri::generate_handler![
            get_bootstrap,
            sync_all,
            sync_account,
            scan_local_profiles,
            cycle_bell,
            set_bell,
            add_manual_account,
            start_provider_login,
            cancel_provider_login,
            update_account,
            set_claude_token,
            install_claude_telemetry_bridge,
            delete_account,
            open_desktop_account,
            capture_claude_desktop_session,
            prepare_new_claude_desktop_login,
            reorder_accounts,
            update_settings,
            test_sound,
            list_reset_events,
            acknowledge_events,
            hide_to_tray,
            quit_app,
        ])
        .setup(move |app| {
            build_tray(app.handle())?;

            if start_minimized {
                if let Some(win) = app.get_webview_window("main") {
                    let _ = win.destroy();
                }
            } else if let Some(win) = app.get_webview_window("main") {
                let _ = win.show();
                let _ = win.set_focus();
            }

            spawn_background_runtime(app.handle().clone(), sync_rx);
            Ok(())
        })
        .on_window_event(|window, event| {
            if window.label() == "main" {
                if let WindowEvent::CloseRequested { api, .. } = event {
                    let app = window.app_handle();
                    let state = app.state::<AppState>();
                    let close_to_tray = state
                        .db
                        .guard()
                        .ok()
                        .and_then(|c| db::get_settings(&c).ok())
                        .map(|s| s.close_to_tray)
                        .unwrap_or(true);
                    if close_to_tray && !state.should_exit() {
                        api.prevent_close();
                        hibernate_main_window(app);
                    } else {
                        state.request_exit();
                    }
                }
            }
        })
        .build(tauri::generate_context!());

    let app = match app {
        Ok(a) => a,
        Err(e) => {
            eprintln!("Failed to build Tauri application: {e}");
            return;
        }
    };

    app.run(|app_handle, event| {
        if let RunEvent::ExitRequested { api, .. } = event {
            let state = app_handle.state::<AppState>();
            if !state.should_exit() {
                api.prevent_exit();
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn update_account_request_distinguishes_omitted_and_explicit_null() {
        let omitted: UpdateAccountRequest =
            serde_json::from_str(r#"{"accountId":"a1"}"#).unwrap();
        assert_eq!(omitted.used_5h, None);
        assert_eq!(omitted.reset_5h_at, None);
        assert_eq!(omitted.used_weekly, None);
        assert_eq!(omitted.reset_weekly_at, None);

        let cleared: UpdateAccountRequest = serde_json::from_str(
            r#"{"accountId":"a1","used5h":null,"reset5hAt":null,"usedWeekly":42.5,"resetWeeklyAt":null}"#,
        )
        .unwrap();
        assert_eq!(cleared.used_5h, Some(None));
        assert_eq!(cleared.reset_5h_at, Some(None));
        assert_eq!(cleared.used_weekly, Some(Some(42.5)));
        assert_eq!(cleared.reset_weekly_at, Some(None));
    }

    #[test]
    fn is_path_inside_dir_handles_windows_case_slashes_and_boundaries() {
        let parent = Path::new(r"C:\Demo\AppData\com.aiminmax.app");
        assert!(is_path_inside_dir(
            r"c:/demo/appdata/com.aiminmax.app/profiles/gemini/123",
            parent
        ));
        assert!(is_path_inside_dir(
            r"C:\Demo\AppData\com.aiminmax.app\",
            parent
        ));
        assert!(!is_path_inside_dir(
            r"C:\Demo\AppData\com.aiminmax.app2\profiles",
            parent
        ));
        assert!(!is_path_inside_dir("", parent));
    }
}

pub mod claude;
pub mod codex;
pub mod gemini;

use crate::db::{AccountRecord, AccountSource, NewAccountInput, Provider, UsageUpdate};
use crate::error::{AppError, AppResult};
use crate::state::{AppState, LockExt};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::process::ExitStatus;
use std::sync::OnceLock;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::mpsc;

fn url_regex() -> Option<&'static Regex> {
    static RE: OnceLock<Option<Regex>> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"https://[^\s]+").ok())
        .as_ref()
}

#[cfg(windows)]
pub const CREATE_NO_WINDOW: u32 = 0x08000000;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveryReport {
    pub added_count: usize,
    pub updated_count: usize,
    pub skipped_count: usize,
    pub notes: Vec<String>,
}

pub fn now_unix() -> i64 {
    chrono::Utc::now().timestamp()
}

pub fn parse_rfc3339_unix(value: Option<&str>) -> Option<i64> {
    let raw = value?.trim();
    if raw.is_empty() {
        return None;
    }
    let dt = chrono::DateTime::parse_from_rfc3339(raw).ok()?;
    let ts = dt.timestamp();
    // Ignore sentinel 1970/1971 epoch dates
    if ts <= 63_072_000 {
        return None;
    }
    Some(ts)
}

pub fn label_from_email_or_fallback(email: Option<&str>, fallback: &str) -> String {
    match email.map(str::trim).filter(|s| !s.is_empty()) {
        Some(em) => em.split('@').next().unwrap_or(em).to_string(),
        None => fallback.to_string(),
    }
}

pub async fn sync_account_live(
    state: &AppState,
    data_dir: &Path,
    record: &AccountRecord,
) -> AppResult<UsageUpdate> {
    match record.view.source_type {
        AccountSource::AgyDefault | AccountSource::AgyIsolated => {
            gemini::sync_gemini(state, data_dir, record).await
        }
        AccountSource::CodexHome => codex::sync_codex(state, record).await,
        AccountSource::ClaudeDefault | AccountSource::ClaudeIsolated => {
            claude::sync_claude(state, data_dir, record).await
        }
        AccountSource::Manual => {
            let now = now_unix();
            // For manual accounts, keep stored percentages unless reset time already passed
            let mut u5 = record.view.used_5h;
            let mut r5 = record.view.reset_5h_at;
            if let Some(t5) = r5 {
                if now >= t5 {
                    u5 = Some(0.0);
                    r5 = None;
                }
            }
            let mut uw = record.view.used_weekly;
            let mut rw = record.view.reset_weekly_at;
            if let Some(tw) = rw {
                if now >= tw {
                    uw = Some(0.0);
                    rw = None;
                }
            }
            Ok(UsageUpdate {
                email: None,
                plan_tier: None,
                used_5h: u5,
                reset_5h_at: r5,
                used_weekly: uw,
                reset_weekly_at: rw,
                extra_json: None,
                sync_status: "manual".into(),
                sync_error: None,
                synced_at: now,
                update_label_if_default: None,
            })
        }
    }
}

pub async fn discover_local_profiles(
    state: &AppState,
    data_dir: &Path,
) -> AppResult<Vec<NewAccountInput>> {
    let mut found = Vec::new();

    if state.fullscreen.paused() {
        return Err(AppError::Paused);
    }
    if let Ok(Some(g)) = gemini::discover_default_gemini(state, data_dir).await {
        found.push(g);
    }
    if state.fullscreen.paused() {
        return Err(AppError::Paused);
    }
    if let Ok(codex_list) = codex::discover_local_codex(state, data_dir).await {
        found.extend(codex_list);
    }
    if state.fullscreen.paused() {
        return Err(AppError::Paused);
    }
    if let Ok(Some(cl)) = claude::discover_default_claude(state, data_dir).await {
        found.push(cl);
    }

    Ok(found)
}

pub fn format_provider_display(p: Provider) -> &'static str {
    p.display_name()
}

/// Spawn an interactive CLI login process, stream stdout/stderr concurrently for OAuth URLs,
/// and enforce a hard wall-clock timeout even if browser sub-processes inherit stdio handles.
pub async fn run_login_process<F>(
    state: &AppState,
    login_id: &str,
    mut cmd: Command,
    timeout_secs: u64,
    provider_label: &str,
    mut on_url: F,
) -> AppResult<ExitStatus>
where
    F: FnMut(String),
{
    cmd.kill_on_drop(true);
    let mut child = cmd.spawn()?;
    if let Some(pid) = child.id() {
        if let Ok(mut map) = state.active_logins.guard() {
            map.insert(login_id.to_string(), pid);
        }
    }

    let (url_tx, mut url_rx) = mpsc::unbounded_channel::<String>();

    let spawn_reader = |stream_opt: Option<tokio::process::ChildStdout>,
                        tx: mpsc::UnboundedSender<String>| {
        stream_opt.map(|out| {
            tokio::spawn(async move {
                let re = url_regex();
                let mut lines = BufReader::new(out).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    if let Some(rx_re) = re {
                        if let Some(m) = rx_re.find(&line) {
                            let _ = tx.send(m.as_str().to_string());
                        }
                    }
                }
            })
        })
    };

    let t_out = spawn_reader(child.stdout.take(), url_tx.clone());
    let t_err = child.stderr.take().map(|err| {
        let tx = url_tx.clone();
        tokio::spawn(async move {
            let re = url_regex();
            let mut lines = BufReader::new(err).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if let Some(rx_re) = re {
                    if let Some(m) = rx_re.find(&line) {
                        let _ = tx.send(m.as_str().to_string());
                    }
                }
            }
        })
    });
    drop(url_tx);

    let deadline = tokio::time::sleep(std::time::Duration::from_secs(timeout_secs));
    tokio::pin!(deadline);

    let wait_res: AppResult<ExitStatus> = loop {
        tokio::select! {
            res = child.wait() => {
                break res.map_err(Into::into);
            }
            maybe_url = url_rx.recv() => {
                if let Some(u) = maybe_url {
                    on_url(u);
                }
            }
            _ = &mut deadline => {
                let _ = child.kill().await;
                break Err(AppError::Provider(format!(
                    "{provider_label} sign-in timed out after {} minutes",
                    timeout_secs / 60
                )));
            }
        }
    };

    // Brief drain for any remaining URL lines before aborting pipe readers
    let drain_deadline = tokio::time::sleep(std::time::Duration::from_millis(150));
    tokio::pin!(drain_deadline);
    loop {
        tokio::select! {
            maybe_url = url_rx.recv() => {
                match maybe_url {
                    Some(u) => on_url(u),
                    None => break,
                }
            }
            _ = &mut drain_deadline => break,
        }
    }

    if let Some(h) = t_out {
        h.abort();
    }
    if let Some(h) = t_err {
        h.abort();
    }
    if let Ok(mut map) = state.active_logins.guard() {
        map.remove(login_id);
    }

    wait_res
}

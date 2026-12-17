use crate::db::{AccountRecord, AccountSource, NewAccountInput, Provider, UsageUpdate};
use crate::error::{AppError, AppResult};
use crate::providers::{
    label_from_email_or_fallback, now_unix, parse_rfc3339_unix, run_login_process,
};
use crate::state::{AppState, LockExt};
use serde::Deserialize;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use tokio::process::Command;

#[cfg(windows)]
use crate::providers::CREATE_NO_WINDOW;

pub fn resolve_claude_binary(state: &AppState) -> Option<PathBuf> {
    if let Ok(guard) = state.cached_claude_exe.guard() {
        if let Some(ref p) = *guard {
            if p.exists() {
                return Some(p.clone());
            }
        }
    }

    let mut candidates = Vec::new();
    if let Ok(p) = std::env::var("CLAUDE_PATH") {
        if !p.trim().is_empty() {
            candidates.push(PathBuf::from(p));
        }
    }
    if let Ok(prof) = std::env::var("USERPROFILE") {
        candidates.push(PathBuf::from(prof).join(".local").join("bin").join("claude.exe"));
    }

    let found = candidates
        .into_iter()
        .find(|p| p.exists())
        .or_else(|| Some(PathBuf::from("claude.exe")));

    if let Some(ref p) = found {
        if let Ok(mut guard) = state.cached_claude_exe.guard() {
            *guard = Some(p.clone());
        }
    }
    found
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClaudeAuthStatus {
    logged_in: Option<bool>,
    email: Option<String>,
    plan_tier: Option<String>,
    subscription_type: Option<String>,
}

pub async fn read_auth_status(
    state: &AppState,
    config_dir: Option<&str>,
) -> AppResult<Option<(String, Option<String>)>> {
    let Some(exe) = resolve_claude_binary(state) else {
        return Ok(None);
    };

    let mut cmd = Command::new(&exe);
    cmd.args(["auth", "status"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    if let Some(dir) = config_dir.map(str::trim).filter(|s| !s.is_empty()) {
        cmd.env("CLAUDE_CONFIG_DIR", dir);
    }

    let Ok(Ok(out)) = tokio::time::timeout(std::time::Duration::from_secs(10), cmd.output()).await
    else {
        return Ok(None);
    };

    let text = String::from_utf8_lossy(&out.stdout);
    let Ok(parsed) = serde_json::from_str::<ClaudeAuthStatus>(&text) else {
        return Ok(None);
    };
    if !parsed.logged_in.unwrap_or(false) {
        return Ok(None);
    }
    let Some(email) = parsed.email.filter(|s| !s.trim().is_empty()) else {
        return Ok(None);
    };
    let tier = parsed
        .plan_tier
        .or(parsed.subscription_type)
        .map(|s| capitalize(&s));
    Ok(Some((email, tier)))
}

fn capitalize(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        None => String::new(),
        Some(f) => f.to_uppercase().collect::<String>() + chars.as_str(),
    }
}

fn read_credentials_access_token(config_dir: &Path) -> Option<String> {
    let path = config_dir.join(".credentials.json");
    let raw = std::fs::read_to_string(path).ok()?;
    let val: Value = serde_json::from_str(&raw).ok()?;
    let tok = val
        .get("claudeAiOauth")
        .and_then(|o| o.get("accessToken"))
        .and_then(Value::as_str)?
        .trim()
        .to_string();
    if tok.is_empty() {
        None
    } else {
        Some(tok)
    }
}

#[derive(Debug, Deserialize)]
struct ClaudeOAuthUsageResp {
    five_hour: Option<ClaudeWindow>,
    seven_day: Option<ClaudeWindow>,
    seven_day_sonnet: Option<ClaudeWindow>,
    seven_day_opus: Option<ClaudeWindow>,
}

#[derive(Debug, Deserialize)]
struct ClaudeWindow {
    utilization: Option<f64>,
    resets_at: Option<String>,
}

async fn fetch_oauth_usage(token: &str) -> AppResult<ClaudeOAuthUsageResp> {
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(12))
        .build()?;

    let resp = client
        .get("https://api.anthropic.com/api/oauth/usage")
        .header("Authorization", format!("Bearer {token}"))
        .header("anthropic-beta", "oauth-2025-04-20")
        .header("User-Agent", "claude-code/2.1")
        .header("Content-Type", "application/json")
        .send()
        .await?;

    if !resp.status().is_success() {
        let code = resp.status();
        let body = resp.text().await.unwrap_or_default();
        if code.as_u16() == 401 || code.as_u16() == 403 {
            return Err(AppError::Provider(
                "Claude OAuth token expired or revoked — paste fresh token or link StatusLine".into(),
            ));
        }
        return Err(AppError::Provider(format!(
            "Claude usage API returned HTTP {code}: {}",
            body.chars().take(180).collect::<String>()
        )));
    }

    Ok(resp.json::<ClaudeOAuthUsageResp>().await?)
}

#[derive(Debug, Deserialize)]
struct TelemetryFile {
    rate_limits: Option<TelemetryLimits>,
    updated_at: Option<i64>,
    email: Option<String>,
}

#[derive(Debug, Deserialize)]
struct TelemetryLimits {
    five_hour: Option<TelemetryBucket>,
    seven_day: Option<TelemetryBucket>,
}

#[derive(Debug, Deserialize)]
struct TelemetryBucket {
    used_percentage: Option<f64>,
    resets_at: Option<Value>,
}

fn parse_resets_at_value(val: Option<&Value>) -> Option<i64> {
    let v = val?;
    if let Some(n) = v.as_i64() {
        return Some(if n > 10_000_000_000 { n / 1000 } else { n });
    }
    if let Some(s) = v.as_str() {
        return parse_rfc3339_unix(Some(s));
    }
    None
}

fn read_telemetry_snapshot(data_dir: &Path, account: &AccountRecord) -> Option<TelemetryFile> {
    let tel_dir = data_dir.join("telemetry");
    let specific = tel_dir.join(format!("claude-{}.json", account.view.id));
    let fallback = tel_dir.join("claude-default.json");

    let candidate = if specific.exists() {
        specific
    } else if account.view.source_type == AccountSource::ClaudeDefault && fallback.exists() {
        fallback
    } else {
        return None;
    };

    let raw = std::fs::read_to_string(candidate).ok()?;
    serde_json::from_str::<TelemetryFile>(&raw).ok()
}

pub async fn sync_claude(
    state: &AppState,
    data_dir: &Path,
    record: &AccountRecord,
) -> AppResult<UsageUpdate> {
    let default_dir = std::env::var("USERPROFILE")
        .ok()
        .map(|p| PathBuf::from(p).join(".claude"));
    let cfg_dir_opt = match record.view.source_type {
        AccountSource::ClaudeIsolated => record.view.profile_path.as_deref().map(PathBuf::from),
        _ => default_dir,
    };

    let live_cli_email = if record.view.source_type == AccountSource::ClaudeDefault {
        crate::switcher::read_claude_cli_active_email()
    } else {
        None
    };
    let live_mismatch_precheck = matches!(
        (record.view.email.as_deref(), live_cli_email.as_deref()),
        (Some(expected), Some(actual)) if !expected.eq_ignore_ascii_case(actual)
    );

    // Refresh metadata from claude auth status only when the profile belongs to this card
    let auth_meta = if live_mismatch_precheck {
        None
    } else {
        read_auth_status(
            state,
            cfg_dir_opt.as_ref().map(|p| p.to_string_lossy()).as_deref(),
        )
        .await
        .ok()
        .flatten()
    };

    let mut email_meta = auth_meta.as_ref().map(|(e, _)| e.clone());
    let mut plan_meta = auth_meta.and_then(|(_, t)| t);
    let live_matches_card = !live_mismatch_precheck
        && !matches!(
            (record.view.email.as_deref(), email_meta.as_deref()),
            (Some(expected), Some(actual)) if !expected.eq_ignore_ascii_case(actual)
        );
    if !live_matches_card {
        email_meta = None;
        plan_meta = None;
    }

    let update_email = if record.view.email.is_none() {
        email_meta.clone()
    } else {
        None
    };

    // Priority 1: DPAPI-encrypted token, matching live .credentials.json, or vault CLI token
    let stored_token = record.decrypt_token().ok().flatten();
    let file_token = if live_matches_card {
        cfg_dir_opt
            .as_ref()
            .and_then(|d| read_credentials_access_token(d))
    } else {
        None
    };
    let vault_token = read_credentials_access_token(&crate::switcher::claude_cli_vault_dir(
        data_dir,
        &record.view.id,
    ));
    let active_token = stored_token.or(file_token).or(vault_token);

    let mut oauth_err: Option<String> = None;
    if let Some(tok) = active_token {
        match fetch_oauth_usage(&tok).await {
            Ok(usage) => {
                let u5 = usage.five_hour.as_ref().and_then(|w| w.utilization);
                let r5 = usage
                    .five_hour
                    .as_ref()
                    .and_then(|w| parse_rfc3339_unix(w.resets_at.as_deref()));
                let uw = usage.seven_day.as_ref().and_then(|w| w.utilization);
                let rw = usage
                    .seven_day
                    .as_ref()
                    .and_then(|w| parse_rfc3339_unix(w.resets_at.as_deref()));
                let extra = json!({
                    "source": "oauth_api",
                    "sonnetWeekly": usage.seven_day_sonnet.as_ref().and_then(|w| w.utilization),
                    "opusWeekly": usage.seven_day_opus.as_ref().and_then(|w| w.utilization),
                })
                .to_string();

                let smart_label = update_email
                    .as_deref()
                    .or(record.view.email.as_deref())
                    .map(|e| label_from_email_or_fallback(Some(e), &record.view.label));

                return Ok(UsageUpdate {
                    email: update_email,
                    plan_tier: plan_meta,
                    used_5h: u5,
                    reset_5h_at: r5,
                    used_weekly: uw,
                    reset_weekly_at: rw,
                    extra_json: Some(extra),
                    sync_status: "ok".into(),
                    sync_error: None,
                    synced_at: now_unix(),
                    update_label_if_default: smart_label,
                });
            }
            Err(e) => {
                oauth_err = Some(e.to_string());
            }
        }
    }

    // Priority 2: Claude Code StatusLine Telemetry File
    if let Some(tel) = read_telemetry_snapshot(data_dir, record) {
        let telemetry_matches = !matches!(
            (record.view.email.as_deref(), tel.email.as_deref()),
            (Some(expected), Some(actual)) if !expected.eq_ignore_ascii_case(actual)
        );
        if telemetry_matches {
            if let Some(limits) = tel.rate_limits {
                let u5 = limits.five_hour.as_ref().and_then(|b| b.used_percentage);
                let r5 = limits
                    .five_hour
                    .as_ref()
                    .and_then(|b| parse_resets_at_value(b.resets_at.as_ref()));
                let uw = limits.seven_day.as_ref().and_then(|b| b.used_percentage);
                let rw = limits
                    .seven_day
                    .as_ref()
                    .and_then(|b| parse_resets_at_value(b.resets_at.as_ref()));

                if u5.is_some() || uw.is_some() {
                    let extra = json!({
                        "source": "statusline_telemetry",
                        "telemetryUpdatedAt": tel.updated_at,
                    })
                    .to_string();
                    return Ok(UsageUpdate {
                        email: update_email.or(tel.email.filter(|_| record.view.email.is_none())),
                        plan_tier: plan_meta,
                        used_5h: u5,
                        reset_5h_at: r5,
                        used_weekly: uw,
                        reset_weekly_at: rw,
                        extra_json: Some(extra),
                        sync_status: "ok".into(),
                        sync_error: None,
                        synced_at: now_unix(),
                        update_label_if_default: None,
                    });
                }
            }
        }
    }

    // Priority 3: Signed in via CLI, needs setup-token or StatusLine bridge
    let now = now_unix();
    let msg = oauth_err.unwrap_or_else(|| {
        "Link Claude setup-token or enable Live StatusLine sync to read 5H & Weekly limits".into()
    });
    Ok(UsageUpdate {
        email: update_email,
        plan_tier: plan_meta,
        used_5h: record.view.used_5h,
        reset_5h_at: record.view.reset_5h_at,
        used_weekly: record.view.used_weekly,
        reset_weekly_at: record.view.reset_weekly_at,
        extra_json: None,
        sync_status: "needs_auth".into(),
        sync_error: Some(msg),
        synced_at: now,
        update_label_if_default: None,
    })
}

pub async fn discover_default_claude(
    state: &AppState,
    data_dir: &Path,
) -> AppResult<Option<NewAccountInput>> {
    let default_dir = std::env::var("USERPROFILE")
        .ok()
        .map(|p| PathBuf::from(p).join(".claude"));
    let Some(dir) = default_dir.filter(|p| p.exists()) else {
        return Ok(None);
    };

    let auth = read_auth_status(state, None).await?;
    let Some((email, tier)) = auth else {
        return Ok(None);
    };

    let label = label_from_email_or_fallback(Some(&email), "Claude");
    let mut rec = NewAccountInput {
        id: uuid::Uuid::new_v4().to_string(),
        provider: Provider::Claude,
        label,
        email: Some(email),
        plan_tier: tier,
        source_type: AccountSource::ClaudeDefault,
        profile_path: Some(dir.to_string_lossy().to_string()),
        accent_color: None,
        used_5h: None,
        reset_5h_at: None,
        used_weekly: None,
        reset_weekly_at: None,
        extra_json: None,
        sync_status: "needs_auth".into(),
        sync_error: Some("Link setup-token or enable Live StatusLine sync".into()),
    };

    // If a token or telemetry file already exists, populate immediately
    let dummy = AccountRecord {
        view: crate::db::AccountView {
            id: rec.id.clone(),
            provider: Provider::Claude,
            label: rec.label.clone(),
            email: rec.email.clone(),
            plan_tier: rec.plan_tier.clone(),
            source_type: AccountSource::ClaudeDefault,
            profile_path: rec.profile_path.clone(),
            accent_color: None,
            sort_order: 0,
            used_5h: None,
            reset_5h_at: None,
            used_weekly: None,
            reset_weekly_at: None,
            extra_json: None,
            bell_5h: crate::db::BellMode::Off,
            bell_weekly: crate::db::BellMode::Off,
            last_notified_5h_reset: None,
            last_notified_weekly_reset: None,
            last_synced_at: None,
            sync_status: "idle".into(),
            sync_error: None,
            has_token: false,
            is_syncing: false,
            is_active: false,
            can_switch: false,
            has_desktop_session: false,
        },
        encrypted_token: None,
    };

    if let Ok(update) = sync_claude(state, data_dir, &dummy).await {
        rec.used_5h = update.used_5h;
        rec.reset_5h_at = update.reset_5h_at;
        rec.used_weekly = update.used_weekly;
        rec.reset_weekly_at = update.reset_weekly_at;
        rec.sync_status = update.sync_status;
        rec.sync_error = update.sync_error;
        rec.extra_json = update.extra_json;
    }

    Ok(Some(rec))
}

pub async fn run_isolated_login<F>(
    state: &AppState,
    login_id: &str,
    config_dir: &Path,
    on_url: F,
) -> AppResult<(Option<String>, Option<String>)>
where
    F: FnMut(String) + Send,
{
    let exe = resolve_claude_binary(state)
        .ok_or_else(|| AppError::Provider("Claude CLI (claude.exe) not found".into()))?;
    std::fs::create_dir_all(config_dir)?;

    let mut cmd = Command::new(&exe);
    cmd.args(["auth", "login", "--claudeai"])
        .env("CLAUDE_CONFIG_DIR", config_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);

    let status = run_login_process(state, login_id, cmd, 300, "Claude", on_url).await?;

    if !status.success() {
        return Err(AppError::Provider(
            "Claude sign-in was cancelled or failed".into(),
        ));
    }

    let meta = read_auth_status(state, Some(&config_dir.to_string_lossy())).await?;
    Ok(match meta {
        Some((e, t)) => (Some(e), t),
        None => (None, None),
    })
}

fn build_standalone_statusline_script(telemetry_file: &Path) -> String {
    let raw_path = telemetry_file.to_string_lossy();
    [
        "import json, os, sys, time",
        "try:",
        "    data = json.loads(sys.stdin.read() or '{}')",
        "    rl = data.get('rate_limits')",
        "    if isinstance(rl, dict):",
        &format!("        target = r\"{raw_path}\""),
        "        os.makedirs(os.path.dirname(target), exist_ok=True)",
        "        with open(target + '.tmp', 'w', encoding='utf-8') as f:",
        "            json.dump({'updated_at': int(time.time()), 'rate_limits': rl}, f)",
        "        os.replace(target + '.tmp', target)",
        "except Exception:",
        "    pass",
        "",
    ]
    .join("\n")
}

pub fn install_statusline_bridge(data_dir: &Path, account_id: Option<&str>) -> AppResult<String> {
    let prof = std::env::var("USERPROFILE")
        .map_err(|_| AppError::Internal("USERPROFILE not set".into()))?;
    let claude_dir = PathBuf::from(prof).join(".claude");
    if !claude_dir.exists() {
        return Err(AppError::NotFound(
            "~/.claude directory not found on this PC".into(),
        ));
    }

    let telemetry_dir = data_dir.join("telemetry");
    std::fs::create_dir_all(&telemetry_dir)?;
    let target_name = match account_id {
        Some(id) if !id.trim().is_empty() => format!("claude-{id}.json"),
        _ => "claude-default.json".into(),
    };
    let telemetry_file = telemetry_dir.join(target_name);

    let standalone = claude_dir.join("aiminmax-statusline.py");
    let script = build_standalone_statusline_script(&telemetry_file);
    std::fs::write(&standalone, script)?;
    Ok(format!(
        "Created standalone telemetry helper at {}",
        standalone.display()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standalone_statusline_has_zero_top_level_indent() {
        let script = build_standalone_statusline_script(Path::new("C:\\tmp\\tel.json"));
        let lines: Vec<&str> = script.lines().collect();
        assert!(lines[0].starts_with("import "));
        assert!(lines[1].starts_with("try:"));
        assert!(lines.last().unwrap().starts_with("    pass"));
    }
}

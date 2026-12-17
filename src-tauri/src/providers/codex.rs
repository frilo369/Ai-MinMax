use crate::db::{self, AccountRecord, AccountSource, NewAccountInput, Provider, UsageUpdate};
use crate::error::{AppError, AppResult};
use crate::providers::{label_from_email_or_fallback, now_unix, run_login_process};
use crate::state::{AppState, LockExt};
use crate::switcher;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;

#[cfg(windows)]
use crate::providers::CREATE_NO_WINDOW;

pub async fn resolve_codex_binary(state: &AppState) -> Option<PathBuf> {
    if let Ok(guard) = state.cached_codex_exe.guard() {
        if let Some(ref p) = *guard {
            if p.exists() {
                return Some(p.clone());
            }
        }
    }

    let mut found: Option<PathBuf> = None;

    // 1. Check Store AppxPackage via PowerShell without any flashing window
    #[cfg(windows)]
    {
        let mut ps = Command::new("powershell.exe");
        ps.args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "(Get-AppxPackage -Name 'OpenAI.Codex' | Select-Object -First 1 -ExpandProperty InstallLocation)",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .creation_flags(CREATE_NO_WINDOW);

        if let Ok(Ok(out)) = tokio::time::timeout(std::time::Duration::from_secs(8), ps.output()).await {
            if out.status.success() {
                let stdout = String::from_utf8_lossy(&out.stdout);
                let loc = stdout.lines().next().unwrap_or("").trim();
                if !loc.is_empty() {
                    let candidate = PathBuf::from(loc)
                        .join("app")
                        .join("resources")
                        .join("codex.exe");
                    if candidate.exists() {
                        found = Some(candidate);
                    }
                }
            }
        }
    }

    // 2. Fallback to PATH
    if found.is_none() {
        let candidate = PathBuf::from("codex.exe");
        found = Some(candidate);
    }

    if let Some(ref p) = found {
        if let Ok(mut guard) = state.cached_codex_exe.guard() {
            *guard = Some(p.clone());
        }
    }
    found
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AccountReadResult {
    account: Option<CodexAccountInfo>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CodexAccountInfo {
    email: Option<String>,
    plan_type: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RateLimitsResult {
    rate_limits: Option<RateLimitSnapshot>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RateLimitSnapshot {
    primary: Option<RateLimitWindow>,
    secondary: Option<RateLimitWindow>,
    credits: Option<CreditsSnapshot>,
    plan_type: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RateLimitWindow {
    used_percent: f64,
    window_duration_mins: Option<i64>,
    resets_at: Option<i64>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreditsSnapshot {
    balance: Option<String>,
    has_credits: Option<bool>,
    unlimited: Option<bool>,
}

struct CodexProbe {
    email: Option<String>,
    plan_type: Option<String>,
    used_5h: Option<f64>,
    reset_5h_at: Option<i64>,
    used_weekly: Option<f64>,
    reset_weekly_at: Option<i64>,
    extra_json: Option<String>,
}

async fn probe_codex_home(exe: &Path, codex_home: &Path) -> AppResult<CodexProbe> {
    if !codex_home.exists() {
        return Err(AppError::Provider(format!(
            "Codex profile directory missing: {}",
            codex_home.display()
        )));
    }

    let mut cmd = Command::new(exe);
    cmd.args(["app-server", "--stdio"])
        .env("CODEX_HOME", codex_home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);

    let mut child = cmd.spawn().map_err(|e| {
        AppError::Provider(format!("Failed to launch codex.exe app-server: {e}"))
    })?;

    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| AppError::Provider("Missing codex stdin".into()))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| AppError::Provider("Missing codex stdout".into()))?;

    let requests = concat!(
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"clientInfo":{"name":"ai-minmax","version":""#,
        env!("CARGO_PKG_VERSION"),
        r#""}}}"#,
        "\n",
        r#"{"jsonrpc":"2.0","method":"initialized","params":{}}"#,
        "\n",
        r#"{"jsonrpc":"2.0","id":2,"method":"account/read","params":{"refreshToken":false}}"#,
        "\n",
        r#"{"jsonrpc":"2.0","id":3,"method":"account/rateLimits/read","params":{}}"#,
        "\n"
    );

    stdin.write_all(requests.as_bytes()).await?;
    stdin.flush().await?;

    let mut lines = BufReader::new(stdout).lines();
    let mut resp2: Option<Value> = None;
    let mut resp3: Option<Value> = None;

    let read_fut = async {
        while let Ok(Some(line)) = lines.next_line().await {
            let Ok(obj) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            match obj.get("id").and_then(Value::as_i64) {
                Some(2) => resp2 = Some(obj),
                Some(3) => resp3 = Some(obj),
                _ => {}
            }
            if resp2.is_some() && resp3.is_some() {
                break;
            }
        }
    };

    let _ = tokio::time::timeout(std::time::Duration::from_secs(12), read_fut).await;
    let _ = child.kill().await;
    let _ = child.wait().await;

    let acc_res: Option<AccountReadResult> = resp2
        .as_ref()
        .and_then(|v| v.get("result"))
        .and_then(|r| serde_json::from_value(r.clone()).ok());

    let rl_err = resp3
        .as_ref()
        .and_then(|v| v.get("error"))
        .and_then(|e| e.get("message"))
        .and_then(Value::as_str)
        .map(str::to_string);

    let rl_res: Option<RateLimitsResult> = resp3
        .as_ref()
        .and_then(|v| v.get("result"))
        .and_then(|r| serde_json::from_value(r.clone()).ok());

    let email = acc_res.as_ref().and_then(|a| a.account.as_ref()).and_then(|x| x.email.clone());
    let plan_acc = acc_res
        .as_ref()
        .and_then(|a| a.account.as_ref())
        .and_then(|x| x.plan_type.clone());

    if resp2.is_none() && resp3.is_none() {
        return Err(AppError::Provider("Codex app-server did not respond in time".into()));
    }

    if let Some(err_msg) = rl_err {
        if email.is_none() {
            return Err(AppError::Provider("Not signed in — click Reconnect".into()));
        }
        return Err(AppError::Provider(err_msg));
    }

    let snapshot = rl_res.and_then(|r| r.rate_limits);
    let (used_5h, reset_5h_at, used_weekly, reset_weekly_at, plan_rl, credits) = match snapshot {
        Some(s) => {
            let (u5, r5, uw, rw) = map_windows(s.primary, s.secondary);
            (u5, r5, uw, rw, s.plan_type, s.credits)
        }
        None => (None, None, None, None, None, None),
    };

    let plan_type = plan_acc.or(plan_rl).map(|p| prettify_plan(&p));
    let extra_json = credits.map(|c| {
        json!({
            "creditsBalance": c.balance,
            "hasCredits": c.has_credits,
            "unlimitedCredits": c.unlimited,
        })
        .to_string()
    });

    Ok(CodexProbe {
        email,
        plan_type,
        used_5h,
        reset_5h_at,
        used_weekly,
        reset_weekly_at,
        extra_json,
    })
}

fn prettify_plan(raw: &str) -> String {
    match raw.to_ascii_lowercase().as_str() {
        "plus" => "Plus".into(),
        "pro" => "Pro".into(),
        "promax" => "Pro Max".into(),
        "free" => "Free".into(),
        "go" => "Go".into(),
        "team" => "Team".into(),
        "business" => "Business".into(),
        "enterprise" => "Enterprise".into(),
        other => other.to_string(),
    }
}

fn map_windows(
    primary: Option<RateLimitWindow>,
    secondary: Option<RateLimitWindow>,
) -> (Option<f64>, Option<i64>, Option<f64>, Option<i64>) {
    let mut u5 = None;
    let mut r5 = None;
    let mut uw = None;
    let mut rw = None;

    let windows = [primary, secondary];
    for (idx, w_opt) in windows.into_iter().enumerate() {
        let Some(w) = w_opt else { continue };
        let pct = w.used_percent.clamp(0.0, 100.0);
        let mins = w.window_duration_mins.unwrap_or(if idx == 0 { 300 } else { 10080 });
        if mins <= 1440 && u5.is_none() {
            u5 = Some(pct);
            r5 = w.resets_at;
        } else if mins >= 7200 && uw.is_none() {
            uw = Some(pct);
            rw = w.resets_at;
        } else if idx == 0 && u5.is_none() {
            u5 = Some(pct);
            r5 = w.resets_at;
        } else if uw.is_none() {
            uw = Some(pct);
            rw = w.resets_at;
        }
    }
    (u5, r5, uw, rw)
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

pub async fn sync_codex(state: &AppState, record: &AccountRecord) -> AppResult<UsageUpdate> {
    let exe = resolve_codex_binary(state)
        .await
        .ok_or_else(|| AppError::Provider("OpenAI Codex CLI (codex.exe) not found".into()))?;

    let default_home = switcher::default_codex_home();
    let live_auth = default_home
        .as_deref()
        .and_then(|d| switcher::read_codex_auth(&d.join("auth.json")));

    let raw_profile = record
        .view
        .profile_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let same_path_as_default = |p: &str| {
        default_home.as_deref().is_some_and(|def| {
            p.replace('/', "\\")
                .trim_end_matches('\\')
                .eq_ignore_ascii_case(
                    def.to_string_lossy()
                        .replace('/', "\\")
                        .trim_end_matches('\\'),
                )
        })
    };

    let own_non_default_dir = raw_profile
        .filter(|p| !same_path_as_default(p))
        .map(PathBuf::from);
    let own_auth = own_non_default_dir
        .as_deref()
        .and_then(|d| switcher::read_codex_auth(&d.join("auth.json")));

    // Check if the live ~/.codex/auth.json currently belongs to this card.
    let live_matches_card = match (&live_auth, &record.view.email) {
        (Some(live), Some(em)) if live.email.eq_ignore_ascii_case(em) => match &own_auth {
            Some(own) => live.same_account(own),
            None => true,
        },
        _ => false,
    };

    let probe_dir: PathBuf = if live_matches_card {
        let Some(def) = default_home.as_ref() else {
            return Ok(needs_auth_update("Missing CODEX_HOME profile path"));
        };
        def.clone()
    } else if let Some(dir) = own_non_default_dir {
        if let Some(freshest) = switcher::resolve_freshest_codex_auth(&state.data_dir, record) {
            let _ = switcher::save_newer_codex_auth(&dir, &freshest);
        }
        if !dir.join("auth.json").exists() {
            return Ok(needs_auth_update("Not signed in — click Reconnect"));
        }
        dir
    } else if let Some(freshest) = switcher::resolve_freshest_codex_auth(&state.data_dir, record) {
        let iso_dir = switcher::isolated_codex_profile_dir(&state.data_dir, &record.view.id);
        switcher::save_newer_codex_auth(&iso_dir, &freshest)?;
        let iso_str = iso_dir.to_string_lossy().to_string();
        if let Ok(conn) = state.db.guard() {
            let _ = db::update_account_profile_path(&conn, &record.view.id, &iso_str);
        }
        iso_dir
    } else {
        return Ok(needs_auth_update("Not signed in — click Reconnect or Scan PC"));
    };

    let probe = match probe_codex_home(&exe, &probe_dir).await {
        Ok(p) => p,
        Err(AppError::Provider(msg)) if msg.to_ascii_lowercase().contains("not signed in") => {
            return Ok(needs_auth_update(msg));
        }
        Err(e) => return Err(e),
    };
    if probe.email.is_none() && probe.used_5h.is_none() {
        return Ok(needs_auth_update("Not signed in — click Reconnect"));
    }
    if let (Some(expected), Some(actual)) = (record.view.email.as_deref(), probe.email.as_deref()) {
        if !expected.eq_ignore_ascii_case(actual) {
            return Ok(needs_auth_update(format!(
                "Profile signed into {actual} (expected {expected}) — click Reconnect"
            )));
        }
    }

    // If we probed live ~/.codex, mirror any refreshed tokens into this card's isolated profile.
    if live_matches_card {
        if let Some(ref def) = default_home {
            if let Some(after) = switcher::read_codex_auth(&def.join("auth.json")) {
                let target_iso = match raw_profile {
                    Some(p) if !same_path_as_default(p) => PathBuf::from(p),
                    _ => switcher::isolated_codex_profile_dir(&state.data_dir, &record.view.id),
                };
                let _ = switcher::save_newer_codex_auth(&target_iso, &after);
                if raw_profile.is_none_or(same_path_as_default) {
                    let iso_str = target_iso.to_string_lossy().to_string();
                    if let Ok(conn) = state.db.guard() {
                        let _ = db::update_account_profile_path(&conn, &record.view.id, &iso_str);
                    }
                }
            }
        }
    }

    let update_email = if record.view.email.is_none() {
        probe.email.clone()
    } else {
        None
    };

    let smart_label = probe
        .email
        .as_deref()
        .or(record.view.email.as_deref())
        .map(|e| label_from_email_or_fallback(Some(e), &record.view.label));

    Ok(UsageUpdate {
        email: update_email,
        plan_tier: probe.plan_type,
        used_5h: probe.used_5h,
        reset_5h_at: probe.reset_5h_at,
        used_weekly: probe.used_weekly,
        reset_weekly_at: probe.reset_weekly_at,
        extra_json: probe.extra_json,
        sync_status: "ok".into(),
        sync_error: None,
        synced_at: now_unix(),
        update_label_if_default: smart_label,
    })
}

pub async fn discover_local_codex(
    state: &AppState,
    data_dir: &Path,
) -> AppResult<Vec<NewAccountInput>> {
    let Some(exe) = resolve_codex_binary(state).await else {
        return Ok(Vec::new());
    };

    // Collect candidate auth sources and keep the freshest copy per (email, workspace).
    struct Candidate {
        fallback_name: String,
        auth_info: Option<switcher::CodexAuthInfo>,
        probe_dir: PathBuf,
        needs_isolation: bool,
    }

    let mut raw_candidates: Vec<Candidate> = Vec::new();
    if let Some(default_home) = switcher::default_codex_home() {
        let auth_file = default_home.join("auth.json");
        if auth_file.exists() {
            raw_candidates.push(Candidate {
                fallback_name: "Codex Main".into(),
                auth_info: switcher::read_codex_auth(&auth_file),
                probe_dir: default_home,
                needs_isolation: true,
            });
        }
    }

    if let Some(vault_dir) = switcher::codex_accounts_vault_dir() {
        if let Ok(entries) = std::fs::read_dir(&vault_dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if !path.is_file() {
                    continue;
                }
                let fname = entry.file_name().to_string_lossy().to_string();
                if !fname.to_ascii_lowercase().ends_with(".auth.json") {
                    continue;
                }
                if let Some(info) = switcher::read_codex_auth(&path) {
                    let label = info
                        .email
                        .split('@')
                        .next()
                        .unwrap_or("Codex")
                        .to_string();
                    raw_candidates.push(Candidate {
                        fallback_name: label,
                        auth_info: Some(info),
                        probe_dir: path,
                        needs_isolation: true,
                    });
                }
            }
        }
    }

    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        let profiles_root = PathBuf::from(local).join("Codex Desktop Profiles");
        if let Ok(entries) = std::fs::read_dir(&profiles_root) {
            for entry in entries.flatten() {
                let path = entry.path();
                if !path.is_dir() {
                    continue;
                }
                let codex_dir = path.join("Codex");
                let auth_file = codex_dir.join("auth.json");
                if auth_file.exists() {
                    let folder_name = entry.file_name().to_string_lossy().to_string();
                    raw_candidates.push(Candidate {
                        fallback_name: folder_name,
                        auth_info: switcher::read_codex_auth(&auth_file),
                        probe_dir: codex_dir,
                        needs_isolation: false,
                    });
                }
            }
        }
    }

    // Deduplicate by (email, account_id), keeping the freshest last_refresh.
    let mut best_by_key: std::collections::HashMap<String, Candidate> =
        std::collections::HashMap::new();
    let mut unparsed: Vec<Candidate> = Vec::new();
    for cand in raw_candidates {
        if let Some(ref info) = cand.auth_info {
            let key = format!(
                "{}::{}",
                info.email,
                info.account_id.as_deref().unwrap_or("")
            );
            let replace = match best_by_key.get(&key) {
                Some(prev) => prev
                    .auth_info
                    .as_ref()
                    .is_none_or(|p| info.refreshed_key() > p.refreshed_key()),
                None => true,
            };
            if replace {
                best_by_key.insert(key, cand);
            }
        } else {
            unparsed.push(cand);
        }
    }

    let deduped: Vec<Candidate> = best_by_key.into_values().chain(unparsed).collect();
    let mut seen_paths = HashSet::new();
    let mut results = Vec::new();

    for cand in deduped {
        if state.fullscreen.paused() {
            return Err(AppError::Paused);
        }
        let id = uuid::Uuid::new_v4().to_string();
        let profile_dir = if cand.needs_isolation {
            let Some(ref info) = cand.auth_info else {
                continue;
            };
            let iso = switcher::isolated_codex_profile_dir(data_dir, &id);
            if switcher::save_newer_codex_auth(&iso, info).is_err() {
                continue;
            }
            iso
        } else {
            let norm = cand.probe_dir.to_string_lossy().to_ascii_lowercase();
            if !seen_paths.insert(norm) {
                continue;
            }
            cand.probe_dir
        };

        let probe_res = probe_codex_home(&exe, &profile_dir).await;
        let Ok(probe) = probe_res else {
            if cand.needs_isolation {
                let _ = std::fs::remove_dir_all(&profile_dir);
            }
            continue;
        };
        if probe.email.is_none() && probe.used_5h.is_none() {
            if cand.needs_isolation {
                let _ = std::fs::remove_dir_all(&profile_dir);
            }
            continue;
        }
        let label = label_from_email_or_fallback(probe.email.as_deref(), &cand.fallback_name);
        results.push(NewAccountInput {
            id,
            provider: Provider::Chatgpt,
            label,
            email: probe.email,
            plan_tier: probe.plan_type,
            source_type: AccountSource::CodexHome,
            profile_path: Some(profile_dir.to_string_lossy().to_string()),
            accent_color: None,
            used_5h: probe.used_5h,
            reset_5h_at: probe.reset_5h_at,
            used_weekly: probe.used_weekly,
            reset_weekly_at: probe.reset_weekly_at,
            extra_json: probe.extra_json,
            sync_status: "ok".into(),
            sync_error: None,
        });
    }

    Ok(results)
}

pub async fn run_isolated_login<F>(
    state: &AppState,
    login_id: &str,
    codex_home: &Path,
    on_url: F,
) -> AppResult<(Option<String>, Option<String>)>
where
    F: FnMut(String) + Send,
{
    let exe = resolve_codex_binary(state)
        .await
        .ok_or_else(|| AppError::Provider("OpenAI Codex CLI (codex.exe) not found".into()))?;
    std::fs::create_dir_all(codex_home)?;

    let cfg_path = codex_home.join("config.toml");
    if !cfg_path.exists() {
        std::fs::write(&cfg_path, "cli_auth_credentials_store = \"file\"\n")?;
    }

    let mut cmd = Command::new(&exe);
    cmd.args(["login"])
        .env("CODEX_HOME", codex_home)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);

    let status = run_login_process(state, login_id, cmd, 300, "ChatGPT", on_url).await?;

    if !status.success() {
        return Err(AppError::Provider(
            "ChatGPT sign-in was cancelled or failed".into(),
        ));
    }

    let probe = probe_codex_home(&exe, codex_home).await?;
    Ok((probe.email, probe.plan_type))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_codex_windows_and_handles_free_null_weekly() {
        let p = RateLimitWindow {
            used_percent: 63.0,
            window_duration_mins: Some(300),
            resets_at: Some(1_797_327_522),
        };
        let (u5, r5, uw, rw) = map_windows(Some(p), None);
        assert_eq!(u5, Some(63.0));
        assert_eq!(r5, Some(1_797_327_522));
        assert_eq!(uw, None);
        assert_eq!(rw, None);
    }
}

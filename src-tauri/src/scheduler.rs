use crate::audio::{play_reset_cue, ResetKind};
use crate::db::{self, AccountRecord, AccountSource, BellMode};
use crate::providers::{now_unix, sync_account_live};
use crate::state::{AppState, LockExt, SchedulerSignal};
use crate::tray::update_tray_tooltip;
use notify::{Event, RecommendedWatcher, RecursiveMode, Watcher};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_notification::NotificationExt;
use tokio::sync::{mpsc, Semaphore};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ResetFiredPayload {
    account_id: String,
    account_label: String,
    provider: String,
    window_kind: String,
    reset_at: i64,
}

pub fn spawn_background_runtime(
    app: AppHandle,
    mut rx: mpsc::UnboundedReceiver<SchedulerSignal>,
) {
    crate::fullscreen::monitor(app.clone());
    tauri::async_runtime::spawn(async move {
        let state = app.state::<AppState>();
        let mut last_check = now_unix();
        // Initial startup delay so window renders instantaneously before discovery/sync
        tokio::time::sleep(Duration::from_millis(350)).await;
        let mut initial = true;
        let mut watcher_state = None;

        let sem = Arc::new(Semaphore::new(3));
        let mut last_full_poll = Instant::now();
        let mut delayed_resyncs: Vec<(String, Instant)> = Vec::new();

        loop {
            let resumed = state.fullscreen.paused();
            if resumed {
                watcher_state = None;
                delayed_resyncs.clear();
                let _ = app.emit("state-updated", ());
                update_tray_tooltip(&app);
                // Discard refresh requests while paused. One poll replaces them on resume.
                while state.fullscreen.paused() {
                    if rx.recv().await.is_none() {
                        return;
                    }
                }
            }
            let now = now_unix();
            if !check_due_resets(&app, &mut delayed_resyncs, resumed.then_some(last_check)) {
                continue;
            }
            last_check = now;
            if initial || resumed {
                if initial {
                    run_initial_bootstrap(&app).await;
                    if state.fullscreen.paused() {
                        continue;
                    }
                    initial = false;
                }
                watcher_state = start_file_watcher(app.clone());
                last_full_poll = Instant::now();
                spawn_sync_all(app.clone(), sem.clone(), true);
                let _ = app.emit("state-updated", ());
                update_tray_tooltip(&app);
            }

            let now_inst = Instant::now();
            // Run queued post-reset verification syncs
            let mut still_waiting = Vec::new();
            let mut due_single = Vec::new();
            for (acc_id, when) in delayed_resyncs.drain(..) {
                if now_inst >= when {
                    due_single.push(acc_id);
                } else {
                    still_waiting.push((acc_id, when));
                }
            }
            delayed_resyncs = still_waiting;

            for acc_id in due_single {
                spawn_sync_account(app.clone(), sem.clone(), acc_id, true);
            }

            // Compute adaptive poll deadline
            let (poll_interval, next_reset_wait) = compute_sleep_targets(&app);
            if last_full_poll.elapsed() >= poll_interval {
                last_full_poll = Instant::now();
                spawn_sync_all(app.clone(), sem.clone(), false);
            }

            let next_delayed_wait = delayed_resyncs
                .iter()
                .map(|(_, when)| when.saturating_duration_since(Instant::now()))
                .min()
                .unwrap_or(Duration::from_secs(30));

            let wake_duration = next_reset_wait
                .min(next_delayed_wait)
                .min(Duration::from_secs(30))
                .max(Duration::from_secs(1));

            tokio::select! {
                _ = tokio::time::sleep(wake_duration) => {}
                msg = rx.recv() => {
                    if state.fullscreen.paused() {
                        continue;
                    }
                    match msg {
                        Some(SchedulerSignal::SyncAll) => {
                            last_full_poll = Instant::now();
                            spawn_sync_all(app.clone(), sem.clone(), true);
                        }
                        Some(SchedulerSignal::SyncIfStale(max_age_secs)) => {
                            spawn_sync_if_stale(app.clone(), sem.clone(), max_age_secs);
                        }
                        Some(SchedulerSignal::SyncAccount(acc_id)) => {
                            spawn_sync_account(app.clone(), sem.clone(), acc_id, true);
                        }
                        Some(SchedulerSignal::RefreshWatchers) => {
                            refresh_codex_watchers(&app, &mut watcher_state);
                        }
                        Some(SchedulerSignal::Reschedule) => {
                            // Loop iterates and recalculates wake interval immediately
                        }
                        None => break,
                    }
                }
            }
        }
    });
}

async fn run_initial_bootstrap(app: &AppHandle) {
    let state = app.state::<AppState>();
    let existing_count = state
        .db
        .guard()
        .ok()
        .and_then(|c| db::list_accounts(&c).ok())
        .map(|v| v.len())
        .unwrap_or(0);

    // Auto-detect local PC profiles on first launch (or if empty)
    if existing_count == 0 {
        if let Ok(discovered) =
            crate::providers::discover_local_profiles(&state, &state.data_dir).await
        {
            if let Ok(conn) = state.db.guard() {
                for item in discovered {
                    let exists = db::find_existing_source(
                        &conn,
                        item.provider,
                        item.source_type,
                        item.profile_path.as_deref(),
                    )
                    .ok()
                    .flatten()
                    .is_some();
                    if !exists {
                        let _ = db::insert_account(&conn, &item);
                    }
                }
            }
        }
    }
}

fn compute_sleep_targets(app: &AppHandle) -> (Duration, Duration) {
    let state = app.state::<AppState>();
    let visible = state.is_window_visible();
    let Ok(conn) = state.db.guard() else {
        return (Duration::from_secs(180), Duration::from_secs(30));
    };
    let settings = db::get_settings(&conn).unwrap_or_default();
    let poll_secs = if visible {
        settings.poll_open_secs
    } else {
        settings.poll_tray_secs
    };
    let now = now_unix();
    let mut min_wait = 30_i64;
    if let Ok(accounts) = db::list_accounts(&conn) {
        for rec in accounts {
            for ts_opt in [rec.view.reset_5h_at, rec.view.reset_weekly_at] {
                if let Some(ts) = ts_opt {
                    let delta = ts - now;
                    if delta > 0 && delta < min_wait {
                        min_wait = delta;
                    }
                }
            }
        }
    }
    (
        Duration::from_secs(poll_secs.max(30) as u64),
        Duration::from_secs(min_wait.max(1) as u64),
    )
}

#[derive(PartialEq, Eq, Debug, Clone, Copy)]
enum ResetAction {
    Skip,
    CatchUp,
    Normal,
}

fn reset_action(reset: i64, now: i64, paused_since: Option<i64>) -> ResetAction {
    if reset > now {
        ResetAction::Skip
    } else if paused_since.is_some_and(|start| reset >= start) {
        ResetAction::CatchUp
    } else if now.saturating_sub(reset) > 900 {
        ResetAction::Skip
    } else {
        ResetAction::Normal
    }
}

fn select_alert_cue(kinds: &[ResetKind]) -> Option<ResetKind> {
    if kinds.contains(&ResetKind::Weekly) {
        Some(ResetKind::Weekly)
    } else if kinds.contains(&ResetKind::FiveHour) {
        Some(ResetKind::FiveHour)
    } else {
        None
    }
}

fn format_catchup_summary_body(items: &[(&str, &str, ResetKind)]) -> String {
    let mut parts: Vec<String> = items
        .iter()
        .take(4)
        .map(|(provider_name, label, kind)| {
            let win = match kind {
                ResetKind::FiveHour => "5h",
                ResetKind::Weekly => "Weekly",
            };
            format!("{provider_name} • {label} ({win})")
        })
        .collect();
    if items.len() > 4 {
        parts.push(format!("+{} more", items.len() - 4));
    }
    parts.join(", ")
}

#[test]
fn fullscreen_catchup_alerts_include_long_sessions() {
    assert_eq!(reset_action(150, 8000, Some(100)), ResetAction::CatchUp);
    assert_eq!(reset_action(7999, 8000, Some(100)), ResetAction::CatchUp);
    assert_eq!(reset_action(99, 8000, Some(100)), ResetAction::Skip);
    assert_eq!(reset_action(8001, 8000, Some(100)), ResetAction::Skip);
    assert_eq!(reset_action(8001, 8001, None), ResetAction::Normal);
}

#[test]
fn select_alert_cue_prefers_weekly_and_deduplicates() {
    assert_eq!(select_alert_cue(&[]), None);
    assert_eq!(select_alert_cue(&[ResetKind::FiveHour]), Some(ResetKind::FiveHour));
    assert_eq!(
        select_alert_cue(&[ResetKind::FiveHour, ResetKind::FiveHour]),
        Some(ResetKind::FiveHour)
    );
    assert_eq!(select_alert_cue(&[ResetKind::Weekly]), Some(ResetKind::Weekly));
    assert_eq!(
        select_alert_cue(&[ResetKind::FiveHour, ResetKind::Weekly]),
        Some(ResetKind::Weekly)
    );
    assert_eq!(
        select_alert_cue(&[ResetKind::Weekly, ResetKind::FiveHour]),
        Some(ResetKind::Weekly)
    );
}

#[test]
fn catchup_summary_body_lists_and_truncates() {
    let two = [
        ("Gemini", "Work", ResetKind::FiveHour),
        ("Claude", "Personal", ResetKind::Weekly),
    ];
    assert_eq!(
        format_catchup_summary_body(&two),
        "Gemini • Work (5h), Claude • Personal (Weekly)"
    );

    let five = [
        ("Gemini", "A", ResetKind::FiveHour),
        ("Claude", "B", ResetKind::Weekly),
        ("ChatGPT", "C", ResetKind::FiveHour),
        ("Gemini", "D", ResetKind::FiveHour),
        ("Claude", "E", ResetKind::Weekly),
    ];
    assert_eq!(
        format_catchup_summary_body(&five),
        "Gemini • A (5h), Claude • B (Weekly), ChatGPT • C (5h), Gemini • D (5h), +1 more"
    );
}

fn check_due_resets(
    app: &AppHandle,
    delayed_resyncs: &mut Vec<(String, Instant)>,
    paused_since: Option<i64>,
) -> bool {
    let state = app.state::<AppState>();
    if state.fullscreen.paused() {
        return false;
    }
    let now = now_unix();

    let (accounts, settings) = {
        let Ok(conn) = state.db.guard() else {
            return true;
        };
        let Ok(accs) = db::list_accounts(&conn) else {
            return true;
        };
        let s = db::get_settings(&conn).unwrap_or_default();
        (accs, s)
    };

    struct DueReset {
        view: crate::db::AccountView,
        win_key: &'static str,
        reset_kind: ResetKind,
        reset_at: i64,
        bell: BellMode,
        action: ResetAction,
    }

    let mut due_resets = Vec::new();
    for rec in accounts {
        let v = rec.view;
        let checks = [
            (
                "5h",
                ResetKind::FiveHour,
                v.reset_5h_at,
                v.last_notified_5h_reset,
                v.bell_5h,
            ),
            (
                "weekly",
                ResetKind::Weekly,
                v.reset_weekly_at,
                v.last_notified_weekly_reset,
                v.bell_weekly,
            ),
        ];

        for (win_key, reset_kind, reset_opt, last_notified_opt, bell) in checks {
            let Some(reset_at) = reset_opt else {
                continue;
            };
            let action = reset_action(reset_at, now, paused_since);
            if action == ResetAction::Skip || last_notified_opt == Some(reset_at) {
                continue;
            }
            due_resets.push(DueReset {
                view: v.clone(),
                win_key,
                reset_kind,
                reset_at,
                bell,
                action,
            });
        }
    }

    if due_resets.is_empty() {
        return true;
    }

    if state.fullscreen.paused() {
        return false;
    }

    struct AlertedReset {
        account_id: String,
        account_label: String,
        provider: db::Provider,
        win_key: &'static str,
        reset_kind: ResetKind,
        reset_at: i64,
        consume_once: bool,
        action: ResetAction,
    }

    let mut any_changed = false;
    let mut alerted = Vec::new();

    for due in due_resets {
        let consume_once = due.bell == BellMode::Once;
        let should_alert = due.bell == BellMode::Always || due.bell == BellMode::Once;
        let is_manual = due.view.source_type == AccountSource::Manual;
        let fired_at = if due.action == ResetAction::CatchUp {
            due.reset_at
        } else {
            now
        };

        if let Ok(conn) = state.db.guard() {
            if db::mark_reset_fired(
                &conn,
                &due.view,
                due.win_key,
                due.reset_at,
                fired_at,
                consume_once,
                should_alert,
                is_manual,
            )
            .is_ok()
            {
                any_changed = true;
            }
        }

        if should_alert {
            alerted.push(AlertedReset {
                account_id: due.view.id.clone(),
                account_label: due.view.label.clone(),
                provider: due.view.provider,
                win_key: due.win_key,
                reset_kind: due.reset_kind,
                reset_at: due.reset_at,
                consume_once,
                action: due.action,
            });
        }

        if (due.action == ResetAction::Normal || now.saturating_sub(due.reset_at) < 30)
            && !delayed_resyncs.iter().any(|(id, _)| id == &due.view.id)
        {
            delayed_resyncs.push((due.view.id, Instant::now() + Duration::from_secs(15)));
        }
    }

    if !alerted.is_empty() {
        if !settings.muted {
            let kinds: Vec<ResetKind> = alerted.iter().map(|a| a.reset_kind).collect();
            if let Some(cue_kind) = select_alert_cue(&kinds) {
                let custom_wav = match cue_kind {
                    ResetKind::FiveHour => settings.sound_5h_path.as_deref(),
                    ResetKind::Weekly => settings.sound_weekly_path.as_deref(),
                };
                let _ = play_reset_cue(cue_kind, settings.volume, custom_wav);
            }
        }

        if settings.toast_enabled {
            let mut catchup_alerts = Vec::new();
            for a in &alerted {
                if a.action == ResetAction::Normal {
                    let title = match a.reset_kind {
                        ResetKind::FiveHour => {
                            format!("{} • {} — 5-Hour Reset", a.provider.display_name(), a.account_label)
                        }
                        ResetKind::Weekly => {
                            format!("{} • {} — Weekly Reset", a.provider.display_name(), a.account_label)
                        }
                    };
                    let body = if a.consume_once {
                        "Quota refreshed and ready (1× alert cleared)."
                    } else {
                        "Quota refreshed and ready to use."
                    };
                    let _ = app.notification().builder().title(title).body(body).show();
                } else {
                    catchup_alerts.push(a);
                }
            }

            if catchup_alerts.len() == 1 {
                let a = catchup_alerts[0];
                let title = match a.reset_kind {
                    ResetKind::FiveHour => {
                        format!("{} • {} — 5-Hour Reset", a.provider.display_name(), a.account_label)
                    }
                    ResetKind::Weekly => {
                        format!("{} • {} — Weekly Reset", a.provider.display_name(), a.account_label)
                    }
                };
                let body = if a.consume_once {
                    "Reset while in fullscreen (1× alert cleared)."
                } else {
                    "Reset while in fullscreen — quota ready to use."
                };
                let _ = app.notification().builder().title(title).body(body).show();
            } else if catchup_alerts.len() > 1 {
                let items: Vec<(&str, &str, ResetKind)> = catchup_alerts
                    .iter()
                    .map(|a| (a.provider.display_name(), a.account_label.as_str(), a.reset_kind))
                    .collect();
                let title = format!("{} Quotas Reset While Fullscreen", catchup_alerts.len());
                let body = format_catchup_summary_body(&items);
                let _ = app.notification().builder().title(title).body(body).show();
            }
        }

        for a in &alerted {
            let _ = app.emit(
                "reset-fired",
                ResetFiredPayload {
                    account_id: a.account_id.clone(),
                    account_label: a.account_label.clone(),
                    provider: a.provider.as_str().to_string(),
                    window_kind: a.win_key.to_string(),
                    reset_at: a.reset_at,
                },
            );
        }
    }

    if any_changed {
        let _ = app.emit("state-updated", ());
        update_tray_tooltip(app);
    }
    true
}

fn spawn_sync_all(app: AppHandle, sem: Arc<Semaphore>, force: bool) {
    let state = app.state::<AppState>();
    let ids: Vec<String> = match state.db.guard() {
        Ok(conn) => db::list_accounts(&conn)
            .unwrap_or_default()
            .into_iter()
            .map(|r| r.view.id)
            .collect(),
        Err(_) => Vec::new(),
    };

    for id in ids {
        spawn_sync_account(app.clone(), sem.clone(), id, force);
    }
}

fn spawn_sync_if_stale(app: AppHandle, sem: Arc<Semaphore>, max_age_secs: i64) {
    let state = app.state::<AppState>();
    let now = now_unix();
    let ids: Vec<String> = match state.db.guard() {
        Ok(conn) => db::list_accounts(&conn)
            .unwrap_or_default()
            .into_iter()
            .filter(|r| {
                r.view
                    .last_synced_at
                    .is_none_or(|ts| now - ts >= max_age_secs)
            })
            .map(|r| r.view.id)
            .collect(),
        Err(_) => Vec::new(),
    };

    for id in ids {
        spawn_sync_account(app.clone(), sem.clone(), id, false);
    }
}

fn spawn_sync_account(app: AppHandle, sem: Arc<Semaphore>, account_id: String, force: bool) {
    let state = app.state::<AppState>();
    if state.fullscreen.paused() {
        return;
    }
    if !force {
        if let Ok(backoff) = state.error_backoff.guard() {
            if let Some((_, next_try)) = backoff.get(&account_id) {
                if Instant::now() < *next_try {
                    return;
                }
            }
        }
    }

    {
        let Ok(mut syncing) = state.syncing_ids.guard() else {
            return;
        };
        if !syncing.insert(account_id.clone()) {
            return;
        }
    }
    let record: Option<AccountRecord> = state
        .db
        .guard()
        .ok()
        .and_then(|conn| db::get_account(&conn, &account_id).ok().flatten());

    let Some(record) = record else {
        if let Ok(mut map) = state.last_sync_finished.guard() {
            map.insert(account_id.clone(), Instant::now());
        }
        if let Ok(mut syncing) = state.syncing_ids.guard() {
            syncing.remove(&account_id);
        }
        return;
    };

    let _ = app.emit("state-updated", ());

    tauri::async_runtime::spawn(async move {
        let _permit = sem.acquire_owned().await;
        let state = app.state::<AppState>();
        // Never cancel an active provider operation halfway through its cleanup.
        let res = if state.fullscreen.paused() {
            Err(crate::error::AppError::Paused)
        } else {
            sync_account_live(&state, &state.data_dir, &record).await
        };
        if state.fullscreen.paused() || matches!(res, Err(crate::error::AppError::Paused)) {
            if let Ok(mut syncing) = state.syncing_ids.guard() {
                syncing.remove(&account_id);
            }
            let _ = app.emit("state-updated", ());
            return;
        }

        let failed = match res {
            Ok(update) => {
                if let Ok(conn) = state.db.guard() {
                    let _ = db::apply_usage_update(&conn, &account_id, &update);
                }
                update.sync_status == "error"
            }
            Err(err) => {
                if let Ok(conn) = state.db.guard() {
                    let _ = db::apply_sync_failure(
                        &conn,
                        &account_id,
                        "error",
                        &err.to_string(),
                        now_unix(),
                    );
                }
                true
            }
        };

        if let Ok(mut backoff) = state.error_backoff.guard() {
            if failed {
                let next_count = backoff.get(&account_id).map(|(c, _)| c + 1).unwrap_or(1);
                let delay_secs = (60_u64.saturating_mul(1_u64 << (next_count - 1).min(4))).min(600);
                backoff.insert(
                    account_id.clone(),
                    (next_count, Instant::now() + Duration::from_secs(delay_secs)),
                );
            } else {
                backoff.remove(&account_id);
            }
        }

        if let Ok(mut map) = state.last_sync_finished.guard() {
            map.insert(account_id.clone(), Instant::now());
        }
        if let Ok(mut syncing) = state.syncing_ids.guard() {
            syncing.remove(&account_id);
        }
        let _ = app.emit("state-updated", ());
        update_tray_tooltip(&app);
        state.signal(SchedulerSignal::Reschedule);
    });
}

fn path_starts_with_dir(path_lower: &str, dir_str: &str) -> bool {
    let p = path_lower.replace('/', "\\");
    let d = dir_str
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_ascii_lowercase();
    !d.is_empty() && (p == d || p.strip_prefix(&d).is_some_and(|rest| rest.starts_with('\\')))
}

fn start_file_watcher(app: AppHandle) -> Option<(RecommendedWatcher, HashSet<PathBuf>)> {
    let state = app.state::<AppState>();
    let telemetry_dir = state.data_dir.join("telemetry");
    let agy_dirty = std::env::var("USERPROFILE")
        .ok()
        .map(|p| {
            PathBuf::from(p)
                .join(".gemini")
                .join("antigravity")
                .join("plugin_data")
                .join("gemini-usage")
        });

    let codex_paths: Vec<PathBuf> = state
        .db
        .guard()
        .ok()
        .and_then(|c| db::list_accounts(&c).ok())
        .unwrap_or_default()
        .into_iter()
        .filter(|r| r.view.source_type == AccountSource::CodexHome)
        .filter_map(|r| r.view.profile_path.map(PathBuf::from))
        .collect();

    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<PathBuf>();
    let mut watcher = notify::recommended_watcher(move |res: Result<Event, notify::Error>| {
        if let Ok(ev) = res {
            for p in ev.paths {
                let _ = ev_tx.send(p);
            }
        }
    })
    .ok()?;

    let _ = watcher.watch(&telemetry_dir, RecursiveMode::NonRecursive);
    if let Some(ref dirty) = agy_dirty {
        if dirty.exists() {
            let _ = watcher.watch(dirty, RecursiveMode::NonRecursive);
        }
    }
    let mut watched_dirs = HashSet::new();
    for dir in &codex_paths {
        if dir.exists() && watched_dirs.insert(dir.clone()) {
            let _ = watcher.watch(dir, RecursiveMode::NonRecursive);
        }
    }
    if let Some(def_codex) = crate::switcher::default_codex_home() {
        if def_codex.exists() && watched_dirs.insert(def_codex.clone()) {
            let _ = watcher.watch(&def_codex, RecursiveMode::NonRecursive);
        }
    }

    let app_clone = app.clone();
    tauri::async_runtime::spawn(async move {
        let mut last_trigger: HashMap<String, Instant> = HashMap::new();
        while let Some(changed_path) = ev_rx.recv().await {
            let state = app_clone.state::<AppState>();
            if state.fullscreen.paused() {
                continue;
            }
            let changed_lower = changed_path.to_string_lossy().to_ascii_lowercase();

            if changed_lower.ends_with(".tmp") || changed_lower.ends_with(".log") {
                continue;
            }

            // Determine matching accounts dynamically from DB
            let accounts = state
                .db
                .guard()
                .ok()
                .and_then(|c| db::list_accounts(&c).ok())
                .unwrap_or_default();

            let default_codex_dir = crate::switcher::default_codex_home();
            let active_codex_email = default_codex_dir
                .as_deref()
                .and_then(|d| crate::switcher::read_codex_auth(&d.join("auth.json")))
                .map(|a| a.email);
            let active_gemini_email = state
                .active_gemini_email
                .guard()
                .ok()
                .and_then(|g| g.clone());
            let has_matching_gemini = active_gemini_email.as_deref().is_some_and(|active| {
                accounts.iter().any(|r| {
                    matches!(
                        r.view.source_type,
                        AccountSource::AgyDefault | AccountSource::AgyIsolated
                    ) && r
                        .view
                        .email
                        .as_deref()
                        .is_some_and(|em| em.eq_ignore_ascii_case(active))
                })
            });

            for rec in accounts {
                let id = &rec.view.id;
                let matches = match rec.view.source_type {
                    AccountSource::CodexHome => {
                        let codex_event = changed_lower.contains("state_5.sqlite")
                            || changed_lower.contains("session_index.jsonl")
                            || changed_lower.contains("sessions")
                            || changed_lower.ends_with("auth.json");
                        let under_profile = rec
                            .view
                            .profile_path
                            .as_ref()
                            .is_some_and(|p| path_starts_with_dir(&changed_lower, p));
                        let under_default = default_codex_dir.as_ref().is_some_and(|def| {
                            path_starts_with_dir(&changed_lower, &def.to_string_lossy())
                                && rec.view.email.as_deref().is_some_and(|em| {
                                    active_codex_email
                                        .as_deref()
                                        .is_some_and(|a| a.eq_ignore_ascii_case(em))
                                })
                        });
                        (under_profile || under_default) && codex_event
                    }
                    AccountSource::AgyDefault | AccountSource::AgyIsolated => {
                        let is_agy_dirty = changed_lower.contains("gemini-usage")
                            && changed_lower.ends_with("dirty.json");
                        if !is_agy_dirty {
                            false
                        } else if has_matching_gemini {
                            active_gemini_email.as_deref().is_some_and(|active| {
                                rec.view
                                    .email
                                    .as_deref()
                                    .is_some_and(|em| em.eq_ignore_ascii_case(active))
                            })
                        } else {
                            rec.view.source_type == AccountSource::AgyDefault
                        }
                    }
                    AccountSource::ClaudeDefault | AccountSource::ClaudeIsolated => {
                        changed_lower.contains("telemetry")
                    }
                    _ => false,
                };

                if matches {
                    let cooled_down = state
                        .last_sync_finished
                        .guard()
                        .ok()
                        .is_none_or(|m| m.get(id).is_none_or(|t| t.elapsed() >= Duration::from_secs(30)));
                    let should_fire = cooled_down
                        && last_trigger
                            .get(id)
                            .is_none_or(|t| t.elapsed() >= Duration::from_secs(8));
                    if should_fire {
                        last_trigger.insert(id.clone(), Instant::now());
                        state.signal(SchedulerSignal::SyncAccount(id.clone()));
                    }
                }
            }
        }
    });

    Some((watcher, watched_dirs))
}

fn refresh_codex_watchers(
    app: &AppHandle,
    watcher_state: &mut Option<(RecommendedWatcher, HashSet<PathBuf>)>,
) {
    let Some((watcher, watched_dirs)) = watcher_state.as_mut() else {
        return;
    };
    let state = app.state::<AppState>();
    let codex_paths: Vec<PathBuf> = state
        .db
        .guard()
        .ok()
        .and_then(|c| db::list_accounts(&c).ok())
        .unwrap_or_default()
        .into_iter()
        .filter(|r| r.view.source_type == AccountSource::CodexHome)
        .filter_map(|r| r.view.profile_path.map(PathBuf::from))
        .collect();

    for dir in codex_paths {
        if dir.exists() && watched_dirs.insert(dir.clone()) {
            let _ = watcher.watch(&dir, RecursiveMode::NonRecursive);
        }
    }
    if let Some(def_codex) = crate::switcher::default_codex_home() {
        if def_codex.exists() && watched_dirs.insert(def_codex.clone()) {
            let _ = watcher.watch(&def_codex, RecursiveMode::NonRecursive);
        }
    }
}

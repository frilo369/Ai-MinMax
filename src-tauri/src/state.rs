use crate::error::{AppError, AppResult};
use rusqlite::Connection;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::time::Instant;
use tokio::sync::mpsc;

pub trait LockExt<T> {
    fn guard(&self) -> AppResult<MutexGuard<'_, T>>;
}

impl<T> LockExt<T> for Mutex<T> {
    fn guard(&self) -> AppResult<MutexGuard<'_, T>> {
        self.lock()
            .map_err(|e| AppError::Internal(format!("Mutex poisoned: {e}")))
    }
}

pub trait RwLockExt<T> {
    fn read_guard(&self) -> AppResult<RwLockReadGuard<'_, T>>;
    fn write_guard(&self) -> AppResult<RwLockWriteGuard<'_, T>>;
}

impl<T> RwLockExt<T> for RwLock<T> {
    fn read_guard(&self) -> AppResult<RwLockReadGuard<'_, T>> {
        self.read()
            .map_err(|e| AppError::Internal(format!("RwLock read poisoned: {e}")))
    }

    fn write_guard(&self) -> AppResult<RwLockWriteGuard<'_, T>> {
        self.write()
            .map_err(|e| AppError::Internal(format!("RwLock write poisoned: {e}")))
    }
}

#[derive(Debug, Clone)]
pub enum SchedulerSignal {
    SyncAll,
    SyncIfStale(i64),
    SyncAccount(String),
    RefreshWatchers,
    Reschedule,
}

pub struct AppState {
    pub fullscreen: crate::fullscreen::Fullscreen,
    pub data_dir: PathBuf,
    pub db: Mutex<Connection>,
    pub sync_tx: mpsc::UnboundedSender<SchedulerSignal>,
    pub syncing_ids: Mutex<HashSet<String>>,
    pub active_logins: Mutex<HashMap<String, u32>>,
    pub window_visible: AtomicBool,
    pub allow_exit: AtomicBool,
    pub cached_codex_exe: Mutex<Option<PathBuf>>,
    pub cached_agy_exe: Mutex<Option<PathBuf>>,
    pub cached_claude_exe: Mutex<Option<PathBuf>>,
    pub gemini_keyring_lock: tokio::sync::Mutex<()>,
    pub switch_lock: tokio::sync::Mutex<()>,
    pub active_gemini_email: Mutex<Option<String>>,
    pub last_sync_finished: Mutex<HashMap<String, Instant>>,
    pub error_backoff: Mutex<HashMap<String, (u32, Instant)>>,
}

impl AppState {
    pub fn is_window_visible(&self) -> bool {
        self.window_visible.load(Ordering::Relaxed)
    }

    pub fn set_window_visible(&self, visible: bool) {
        self.window_visible.store(visible, Ordering::Relaxed);
    }

    pub fn should_exit(&self) -> bool {
        self.allow_exit.load(Ordering::Relaxed)
    }

    pub fn request_exit(&self) {
        self.allow_exit.store(true, Ordering::Relaxed);
    }

    pub fn signal(&self, sig: SchedulerSignal) {
        let _ = self.sync_tx.send(sig);
    }
}

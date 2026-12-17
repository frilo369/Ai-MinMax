import { create } from "zustand";
import { api } from "../lib/api";
import type {
  Account,
  AppSettings,
  BellMode,
  LoginProgressPayload,
  ManualAccountRequest,
  Provider,
  ResetEvent,
  ResetFiredPayload,
  UpdateAccountRequest,
} from "../types";

export type ProviderFilter = "all" | Provider;

interface AppStore {
  accounts: Account[];
  settings: AppSettings;
  resetEvents: ResetEvent[];
  version: string;
  dataDir: string;
  loading: boolean;
  syncingAll: boolean;
  openingId: string | null;
  openDesktopAccount: (accountId: string) => Promise<void>;
  captureClaudeDesktopSession: (accountId: string) => Promise<void>;
  prepareNewClaudeDesktopLogin: () => Promise<void>;
  fullscreenPaused: boolean;
  filter: ProviderFilter;
  nowUnix: number;
  recentResetIds: Record<string, number>; // accountId -> expiresAtUnix
  toastBanner: string | null;
  loginProgress: LoginProgressPayload | null;
  showAddModal: boolean;
  addModalTab: Provider | "scan" | "manual";
  reconnectAccountId: string | null;
  editingAccountId: string | null;
  showAlertsPopover: boolean;

  init: () => Promise<() => void>;
  refreshBootstrap: () => Promise<void>;
  setFilter: (filter: ProviderFilter) => void;
  setShowAddModal: (
    open: boolean,
    tab?: Provider | "scan" | "manual",
    reconnectAccountId?: string | null
  ) => void;
  setEditingAccountId: (id: string | null) => void;
  setShowAlertsPopover: (open: boolean) => void;
  clearToast: () => void;

  cycleBell: (accountId: string, windowKind: "5h" | "weekly") => Promise<void>;
  toggleDisplayMode: () => Promise<void>;
  syncAll: () => Promise<void>;
  syncAccount: (accountId: string) => Promise<void>;
  scanLocalProfiles: () => Promise<string>;
  addManualAccount: (req: ManualAccountRequest) => Promise<void>;
  updateAccount: (req: UpdateAccountRequest) => Promise<void>;
  setClaudeToken: (accountId: string, token: string | null) => Promise<void>;
  installClaudeBridge: (accountId?: string | null) => Promise<string>;
  deleteAccount: (accountId: string) => Promise<void>;
  startLogin: (
    provider: Provider,
    label?: string | null,
    reconnectAccountId?: string | null
  ) => Promise<string>;
  cancelLogin: (loginId: string) => Promise<void>;
  clearLoginProgress: () => void;
  updateSettings: (patch: Partial<AppSettings>) => Promise<void>;
  testSound: (kind: "five_hour" | "weekly") => Promise<void>;
  acknowledgeEvents: () => Promise<void>;
}

const DEFAULT_SETTINGS: AppSettings = {
  sound5hPath: null,
  soundWeeklyPath: null,
  volume: 0.78,
  muted: false,
  toastEnabled: true,
  startWithWindows: false,
  closeToTray: true,
  pauseOnFullscreen: true,
  pollOpenSecs: 180,
  pollTraySecs: 900,
  displayMode: "used",
};

let toastTimerId: number | undefined;
let refreshing: Promise<void> | undefined;
let refreshQueued = false;

function showTimedToast(set: (fn: (s: AppStore) => Partial<AppStore>) => void, msg: string) {
  if (toastTimerId !== undefined) {
    window.clearTimeout(toastTimerId);
  }
  set(() => ({ toastBanner: msg }));
  toastTimerId = window.setTimeout(() => {
    toastTimerId = undefined;
    set(() => ({ toastBanner: null }));
  }, 6000);
}

export const useAppStore = create<AppStore>((set, get) => ({
  accounts: [],
  settings: DEFAULT_SETTINGS,
  resetEvents: [],
  version: "",
  dataDir: "",
  loading: true,
  syncingAll: false,
  openingId: null,
  openDesktopAccount: async (accountId) => {
    const account = get().accounts.find((a) => a.id === accountId);
    if (!account || get().openingId) return;
    set({ openingId: accountId });
    try {
      const result = await api.openDesktopAccount(accountId);
      showTimedToast(set, result.message);
      void get().refreshBootstrap();
    } catch (err) {
      showTimedToast(set, err instanceof Error ? err.message : String(err));
    } finally {
      set({ openingId: null });
    }
  },
  captureClaudeDesktopSession: async (accountId) => {
    if (get().openingId) return;
    set({ openingId: accountId });
    try {
      const msg = await api.captureClaudeDesktopSession(accountId);
      showTimedToast(set, msg);
      void get().refreshBootstrap();
    } catch (err) {
      showTimedToast(set, err instanceof Error ? err.message : String(err));
    } finally {
      set({ openingId: null });
    }
  },
  prepareNewClaudeDesktopLogin: async () => {
    if (get().openingId) return;
    set({ openingId: "__claude_new__" });
    try {
      const msg = await api.prepareNewClaudeDesktopLogin();
      showTimedToast(set, msg);
      void get().refreshBootstrap();
    } catch (err) {
      showTimedToast(set, err instanceof Error ? err.message : String(err));
    } finally {
      set({ openingId: null });
    }
  },
  fullscreenPaused: false,
  filter: "all",
  nowUnix: Math.floor(Date.now() / 1000),
  recentResetIds: {},
  toastBanner: null,
  loginProgress: null,
  showAddModal: false,
  addModalTab: "gemini",
  reconnectAccountId: null,
  editingAccountId: null,
  showAlertsPopover: false,

  init: async () => {
    const listenerFailed = () => {
      showTimedToast(set, "Live updates unavailable. Reopen AI MinMax to retry.");
      return () => {};
    };
    const ticker = window.setInterval(() => {
      if (get().fullscreenPaused) return;
      const now = Math.floor(Date.now() / 1000);
      const prevRecent = get().recentResetIds;
      let cleaned = prevRecent;
      for (const [k, exp] of Object.entries(prevRecent)) {
        if (now >= exp) {
          if (cleaned === prevRecent) cleaned = { ...prevRecent };
          delete cleaned[k];
        }
      }
      set({ nowUnix: now, recentResetIds: cleaned });
    }, 1000);

    const unlistenState = await api.onStateUpdated(() => {
      void get().refreshBootstrap();
    }).catch(listenerFailed);

    const unlistenLogin = await api.onLoginProgress((payload) => {
      const active = get().loginProgress;
      if (active && active.provider === payload.provider &&
          (active.loginId === "pending" || active.loginId === payload.loginId)) {
        set({ loginProgress: payload });
      }
      if (payload.stage === "completed") {
        void get().refreshBootstrap();
      }
    }).catch(listenerFailed);

    const unlistenReset = await api.onResetFired((payload: ResetFiredPayload) => {
      const exp = Math.floor(Date.now() / 1000) + 12;
      const label = payload.windowKind === "5h" ? "5-Hour" : "Weekly";
      set((s) => ({
        recentResetIds: { ...s.recentResetIds, [payload.accountId]: exp },
      }));
      showTimedToast(set, `${payload.accountLabel} • ${label} quota just reset!`);
      void get().refreshBootstrap();
    }).catch(listenerFailed);

    await get().refreshBootstrap();
    return () => {
      window.clearInterval(ticker);
      unlistenState();
      unlistenLogin();
      unlistenReset();
    };
  },

  refreshBootstrap: () => {
    // A sync batch emits multiple events. Keep one read running and one pending.
    refreshQueued = true;
    if (refreshing) return refreshing;
    refreshing = (async () => {
      try {
        while (refreshQueued) {
          refreshQueued = false;
          try {
            const data = await api.getBootstrap();
            set({
              accounts: data.accounts,
              settings: data.settings,
              resetEvents: data.resetEvents,
              version: data.version,
              dataDir: data.dataDir,
              fullscreenPaused: data.fullscreenPaused,
              loading: false,
              syncingAll: data.accounts.some((a) => a.isSyncing),
            });
          } catch (err) {
            set({ loading: false, syncingAll: false });
            showTimedToast(set, err instanceof Error ? err.message : String(err));
          }
        }
      } finally {
        refreshing = undefined;
      }
    })();
    return refreshing;
  },

  setFilter: (filter) => set({ filter }),

  setShowAddModal: (open, tab, reconnectAccountId) =>
    set((s) => ({
      showAddModal: open,
      addModalTab: tab ?? s.addModalTab,
      reconnectAccountId: open ? (reconnectAccountId ?? null) : null,
      loginProgress: open ? s.loginProgress : null,
    })),

  setEditingAccountId: (id) => set({ editingAccountId: id }),

  setShowAlertsPopover: (open) => set({ showAlertsPopover: open }),

  clearToast: () => {
    if (toastTimerId !== undefined) {
      window.clearTimeout(toastTimerId);
      toastTimerId = undefined;
    }
    set({ toastBanner: null });
  },

  cycleBell: async (accountId, windowKind) => {
    try {
      const next: BellMode = await api.cycleBell(accountId, windowKind);
      set((s) => ({
        accounts: s.accounts.map((a) =>
          a.id === accountId
            ? {
                ...a,
                bell5h: windowKind === "5h" ? next : a.bell5h,
                bellWeekly: windowKind === "weekly" ? next : a.bellWeekly,
              }
            : a
        ),
      }));
    } catch (err) {
      showTimedToast(set, err instanceof Error ? err.message : String(err));
    }
  },

  toggleDisplayMode: async () => {
    const current = get().settings;
    const nextMode = current.displayMode === "used" ? "left" : "used";
    await get().updateSettings({ displayMode: nextMode });
  },

  syncAll: async () => {
    set({ syncingAll: true });
    try {
      await api.syncAll();
    } catch (err) {
      set({ syncingAll: false });
      showTimedToast(set, err instanceof Error ? err.message : String(err));
      return;
    }
    window.setTimeout(() => {
      void get().refreshBootstrap();
    }, 600);
  },

  syncAccount: async (accountId) => {
    set((s) => ({
      accounts: s.accounts.map((a) => (a.id === accountId ? { ...a, isSyncing: true } : a)),
    }));
    try {
      await api.syncAccount(accountId);
    } catch (err) {
      set((s) => ({
        accounts: s.accounts.map((a) => (a.id === accountId ? { ...a, isSyncing: false } : a)),
      }));
      showTimedToast(set, err instanceof Error ? err.message : String(err));
    }
  },

  scanLocalProfiles: async () => {
    const report = await api.scanLocalProfiles();
    await get().refreshBootstrap();
    if (report.addedCount > 0) {
      showTimedToast(
        set,
        `Found & added ${report.addedCount} local account${report.addedCount === 1 ? "" : "s"}.`
      );
    } else {
      showTimedToast(set, "All detected local PC profiles are already connected.");
    }
    return `Added ${report.addedCount}, skipped ${report.skippedCount}`;
  },

  addManualAccount: async (req) => {
    await api.addManualAccount(req);
    await get().refreshBootstrap();
  },

  updateAccount: async (req) => {
    await api.updateAccount(req);
    await get().refreshBootstrap();
  },

  setClaudeToken: async (accountId, token) => {
    await api.setClaudeToken(accountId, token);
    await get().refreshBootstrap();
  },

  installClaudeBridge: async (accountId) => {
    const msg = await api.installClaudeTelemetryBridge(accountId);
    await get().refreshBootstrap();
    showTimedToast(set, msg);
    return msg;
  },

  deleteAccount: async (accountId) => {
    try {
      await api.deleteAccount(accountId);
      await get().refreshBootstrap();
    } catch (err) {
      showTimedToast(set, err instanceof Error ? err.message : String(err));
    }
  },

  startLogin: async (provider, label, reconnectAccountId) => {
    set({
      loginProgress: {
        loginId: "pending",
        provider,
        stage: "started",
        authUrl: null,
        message: "Starting sign-in flow...",
        accountId: null,
      },
    });
    try {
      const loginId = await api.startProviderLogin(provider, label, reconnectAccountId);
      const active = get().loginProgress;
      if (active?.loginId === "pending") set({ loginProgress: { ...active, loginId } });
      return loginId;
    } catch (err) {
      set({ loginProgress: null });
      throw err;
    }
  },

  cancelLogin: async (loginId) => {
    await api.cancelProviderLogin(loginId);
    set({ loginProgress: null });
  },

  clearLoginProgress: () => set({ loginProgress: null }),

  updateSettings: async (patch) => {
    const prev = get().settings;
    const merged: AppSettings = { ...prev, ...patch };
    set({ settings: merged });
    try {
      const saved = await api.updateSettings(merged);
      set({ settings: saved });
    } catch (err) {
      set({ settings: prev });
      showTimedToast(set, err instanceof Error ? err.message : String(err));
    }
  },

  testSound: async (kind) => {
    try {
      await api.testSound(kind);
    } catch (err) {
      showTimedToast(set, err instanceof Error ? err.message : String(err));
    }
  },

  acknowledgeEvents: async () => {
    try {
      await api.acknowledgeEvents();
      set((s) => ({
        resetEvents: s.resetEvents.map((e) => ({ ...e, acknowledged: true })),
      }));
    } catch (err) {
      showTimedToast(set, err instanceof Error ? err.message : String(err));
    }
  },
}));

import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import type {
  AppSettings,
  BellMode,
  BootstrapPayload,
  DiscoveryReport,
  LoginProgressPayload,
  ManualAccountRequest,
  Provider,
  ResetEvent,
  ResetFiredPayload,
  SwitchAccountResult,
  UpdateAccountRequest,
} from "../types";

interface MockBridge {
  openDesktopAccount: (accountId: string) => Promise<SwitchAccountResult>;
  captureClaudeDesktopSession?: (accountId: string) => Promise<string>;
  prepareNewClaudeDesktopLogin?: () => Promise<string>;
  onStateUpdated?: (cb: () => void) => UnlistenFn;
  getBootstrap: () => Promise<BootstrapPayload>;
  syncAll: () => Promise<void>;
  syncAccount: (accountId: string) => Promise<void>;
  scanLocalProfiles: () => Promise<DiscoveryReport>;
  cycleBell: (accountId: string, windowKind: "5h" | "weekly") => Promise<BellMode>;
  setBell: (accountId: string, windowKind: "5h" | "weekly", mode: BellMode) => Promise<void>;
  addManualAccount: (req: ManualAccountRequest) => Promise<unknown>;
  startProviderLogin: (
    provider: Provider,
    label?: string | null,
    reconnectAccountId?: string | null
  ) => Promise<string>;
  cancelProviderLogin: (loginId: string) => Promise<void>;
  updateAccount: (req: UpdateAccountRequest) => Promise<void>;
  setClaudeToken: (accountId: string, token: string | null) => Promise<void>;
  installClaudeTelemetryBridge: (accountId?: string | null) => Promise<string>;
  deleteAccount: (accountId: string) => Promise<void>;
  reorderAccounts: (orderedIds: string[]) => Promise<void>;
  updateSettings: (patch: AppSettings) => Promise<AppSettings>;
  testSound: (kind: "five_hour" | "weekly") => Promise<void>;
  listResetEvents: () => Promise<ResetEvent[]>;
  acknowledgeEvents: () => Promise<void>;
  hideToTray: () => Promise<void>;
  quitApp: () => Promise<void>;
}

declare global {
  interface Window {
    __TAURI_INTERNALS__?: unknown;
    __AI_MINMAX_MOCK__?: MockBridge;
  }
}

export function isTauriRuntime(): boolean {
  return typeof window !== "undefined" && Boolean(window.__TAURI_INTERNALS__);
}

function getMock(): MockBridge | undefined {
  return typeof window !== "undefined" ? window.__AI_MINMAX_MOCK__ : undefined;
}

export const api = {
  openDesktopAccount: (accountId: string): Promise<SwitchAccountResult> => {
    const mock = getMock();
    if (!isTauriRuntime() && mock) return mock.openDesktopAccount(accountId);
    return invoke<SwitchAccountResult>("open_desktop_account", { accountId });
  },
  captureClaudeDesktopSession: (accountId: string): Promise<string> => {
    const mock = getMock();
    if (!isTauriRuntime() && mock?.captureClaudeDesktopSession) {
      return mock.captureClaudeDesktopSession(accountId);
    }
    return invoke<string>("capture_claude_desktop_session", { accountId });
  },
  prepareNewClaudeDesktopLogin: (): Promise<string> => {
    const mock = getMock();
    if (!isTauriRuntime() && mock?.prepareNewClaudeDesktopLogin) {
      return mock.prepareNewClaudeDesktopLogin();
    }
    return invoke<string>("prepare_new_claude_desktop_login");
  },
  getBootstrap: (): Promise<BootstrapPayload> => {
    const mock = getMock();
    if (!isTauriRuntime() && mock) return mock.getBootstrap();
    return invoke<BootstrapPayload>("get_bootstrap");
  },

  syncAll: (): Promise<void> => {
    const mock = getMock();
    if (!isTauriRuntime() && mock) return mock.syncAll();
    return invoke("sync_all");
  },

  syncAccount: (accountId: string): Promise<void> => {
    const mock = getMock();
    if (!isTauriRuntime() && mock) return mock.syncAccount(accountId);
    return invoke("sync_account", { accountId });
  },

  scanLocalProfiles: (): Promise<DiscoveryReport> => {
    const mock = getMock();
    if (!isTauriRuntime() && mock) return mock.scanLocalProfiles();
    return invoke<DiscoveryReport>("scan_local_profiles");
  },

  cycleBell: (accountId: string, windowKind: "5h" | "weekly"): Promise<BellMode> => {
    const mock = getMock();
    if (!isTauriRuntime() && mock) return mock.cycleBell(accountId, windowKind);
    return invoke<BellMode>("cycle_bell", { accountId, windowKind });
  },

  setBell: (accountId: string, windowKind: "5h" | "weekly", mode: BellMode): Promise<void> => {
    const mock = getMock();
    if (!isTauriRuntime() && mock) return mock.setBell(accountId, windowKind, mode);
    return invoke("set_bell", { accountId, windowKind, mode });
  },

  addManualAccount: (req: ManualAccountRequest): Promise<unknown> => {
    const mock = getMock();
    if (!isTauriRuntime() && mock) return mock.addManualAccount(req);
    return invoke("add_manual_account", { req });
  },

  startProviderLogin: (
    provider: Provider,
    label?: string | null,
    reconnectAccountId?: string | null
  ): Promise<string> => {
    const mock = getMock();
    if (!isTauriRuntime() && mock) {
      return mock.startProviderLogin(provider, label, reconnectAccountId);
    }
    return invoke<string>("start_provider_login", {
      provider,
      label: label ?? null,
      reconnectAccountId: reconnectAccountId ?? null,
    });
  },

  cancelProviderLogin: (loginId: string): Promise<void> => {
    const mock = getMock();
    if (!isTauriRuntime() && mock) return mock.cancelProviderLogin(loginId);
    return invoke("cancel_provider_login", { loginId });
  },

  updateAccount: (req: UpdateAccountRequest): Promise<void> => {
    const mock = getMock();
    if (!isTauriRuntime() && mock) return mock.updateAccount(req);
    return invoke("update_account", { req });
  },

  setClaudeToken: (accountId: string, token: string | null): Promise<void> => {
    const mock = getMock();
    if (!isTauriRuntime() && mock) return mock.setClaudeToken(accountId, token);
    return invoke("set_claude_token", { accountId, token });
  },

  installClaudeTelemetryBridge: (accountId?: string | null): Promise<string> => {
    const mock = getMock();
    if (!isTauriRuntime() && mock) return mock.installClaudeTelemetryBridge(accountId);
    return invoke<string>("install_claude_telemetry_bridge", { accountId: accountId ?? null });
  },

  deleteAccount: (accountId: string): Promise<void> => {
    const mock = getMock();
    if (!isTauriRuntime() && mock) return mock.deleteAccount(accountId);
    return invoke("delete_account", { accountId });
  },

  reorderAccounts: (orderedIds: string[]): Promise<void> => {
    const mock = getMock();
    if (!isTauriRuntime() && mock) return mock.reorderAccounts(orderedIds);
    return invoke("reorder_accounts", { orderedIds });
  },

  updateSettings: (patch: AppSettings): Promise<AppSettings> => {
    const mock = getMock();
    if (!isTauriRuntime() && mock) return mock.updateSettings(patch);
    return invoke<AppSettings>("update_settings", { patch });
  },

  testSound: (kind: "five_hour" | "weekly"): Promise<void> => {
    const mock = getMock();
    if (!isTauriRuntime() && mock) return mock.testSound(kind);
    return invoke("test_sound", { kind });
  },

  listResetEvents: (): Promise<ResetEvent[]> => {
    const mock = getMock();
    if (!isTauriRuntime() && mock) return mock.listResetEvents();
    return invoke<ResetEvent[]>("list_reset_events");
  },

  acknowledgeEvents: (): Promise<void> => {
    const mock = getMock();
    if (!isTauriRuntime() && mock) return mock.acknowledgeEvents();
    return invoke("acknowledge_events");
  },

  hideToTray: (): Promise<void> => {
    const mock = getMock();
    if (!isTauriRuntime() && mock) return mock.hideToTray();
    return invoke("hide_to_tray");
  },

  quitApp: (): Promise<void> => {
    const mock = getMock();
    if (!isTauriRuntime() && mock) return mock.quitApp();
    return invoke("quit_app");
  },

  minimizeWindow: async (): Promise<void> => {
    if (!isTauriRuntime()) return;
    await getCurrentWindow().minimize();
  },

  openExternalUrl: async (url: string): Promise<void> => {
    if (!isTauriRuntime()) {
      window.open(url, "_blank", "noopener,noreferrer");
      return;
    }
    const { openUrl } = await import("@tauri-apps/plugin-opener");
    await openUrl(url);
  },

  pickWavFile: async (): Promise<string | null> => {
    if (!isTauriRuntime()) return null;
    const { open } = await import("@tauri-apps/plugin-dialog");
    const picked = await open({
      multiple: false,
      filters: [{ name: "WAV Audio", extensions: ["wav"] }],
    });
    return typeof picked === "string" ? picked : null;
  },

  onStateUpdated: async (cb: () => void): Promise<UnlistenFn> => {
    if (!isTauriRuntime()) return getMock()?.onStateUpdated?.(cb) ?? (() => {});
    return listen("state-updated", () => cb());
  },

  onLoginProgress: async (cb: (payload: LoginProgressPayload) => void): Promise<UnlistenFn> => {
    if (!isTauriRuntime()) return () => {};
    return listen<LoginProgressPayload>("login-progress", (e) => cb(e.payload));
  },

  onResetFired: async (cb: (payload: ResetFiredPayload) => void): Promise<UnlistenFn> => {
    if (!isTauriRuntime()) return () => {};
    return listen<ResetFiredPayload>("reset-fired", (e) => cb(e.payload));
  },
};

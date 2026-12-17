export type Provider = "gemini" | "claude" | "chatgpt";

export type BellMode = "off" | "always" | "once";

export type AccountSource =
  | "agy_default"
  | "agy_isolated"
  | "codex_home"
  | "claude_default"
  | "claude_isolated"
  | "manual";

export interface Account {
  id: string;
  provider: Provider;
  label: string;
  email: string | null;
  planTier: string | null;
  sourceType: AccountSource;
  profilePath: string | null;
  accentColor: string | null;
  sortOrder: number;
  used5h: number | null;
  reset5hAt: number | null;
  usedWeekly: number | null;
  resetWeeklyAt: number | null;
  extraJson: string | null;
  bell5h: BellMode;
  bellWeekly: BellMode;
  lastNotified5hReset: number | null;
  lastNotifiedWeeklyReset: number | null;
  lastSyncedAt: number | null;
  syncStatus: string;
  syncError: string | null;
  hasToken: boolean;
  isSyncing: boolean;
  isActive?: boolean;
  canSwitch?: boolean;
  hasDesktopSession?: boolean;
}

export interface SwitchAccountResult {
  status: "active" | "switched" | "cli_only" | "manual" | "signin";
  message: string;
}

export interface AppSettings {
  sound5hPath: string | null;
  soundWeeklyPath: string | null;
  volume: number;
  muted: boolean;
  toastEnabled: boolean;
  startWithWindows: boolean;
  closeToTray: boolean;
  pauseOnFullscreen: boolean;
  pollOpenSecs: number;
  pollTraySecs: number;
  displayMode: "used" | "left";
}

export interface ResetEvent {
  id: number;
  accountId: string;
  provider: Provider;
  accountLabel: string;
  windowKind: "5h" | "weekly";
  resetAt: number;
  firedAt: number;
  acknowledged: boolean;
}

export interface BootstrapPayload {
  fullscreenPaused: boolean;
  accounts: Account[];
  settings: AppSettings;
  resetEvents: ResetEvent[];
  version: string;
  dataDir: string;
}

export interface DiscoveryReport {
  addedCount: number;
  updatedCount: number;
  skippedCount: number;
  notes: string[];
}

export interface LoginProgressPayload {
  loginId: string;
  provider: Provider;
  stage: "started" | "url" | "completed" | "error";
  authUrl: string | null;
  message: string | null;
  accountId: string | null;
}

export interface ResetFiredPayload {
  accountId: string;
  accountLabel: string;
  provider: Provider;
  windowKind: "5h" | "weekly";
  resetAt: number;
}

export interface ManualAccountRequest {
  provider: Provider;
  label: string;
  email?: string | null;
  planTier?: string | null;
  used5h?: number | null;
  reset5hAt?: number | null;
  usedWeekly?: number | null;
  resetWeeklyAt?: number | null;
  accentColor?: string | null;
  rawToken?: string | null;
}

export interface UpdateAccountRequest {
  accountId: string;
  label?: string | null;
  accentColor?: string | null;
  planTier?: string | null;
  used5h?: number | null;
  reset5hAt?: number | null;
  usedWeekly?: number | null;
  resetWeeklyAt?: number | null;
}

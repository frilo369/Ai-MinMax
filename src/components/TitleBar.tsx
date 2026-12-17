import {
  Bell,
  Minus,
  Plus,
  RefreshCw,
  VolumeX,
  X,
} from "lucide-react";
import { api } from "../lib/api";
import { findNextReset, formatCountdown, PROVIDER_META } from "../lib/format";
import { type ProviderFilter, useAppStore } from "../store/useAppStore";

const FILTERS: Array<{ id: ProviderFilter; label: string }> = [
  { id: "all", label: "All" },
  { id: "gemini", label: "Gemini" },
  { id: "claude", label: "Claude" },
  { id: "chatgpt", label: "ChatGPT" },
];

export function TitleBar() {
  const accounts = useAppStore((s) => s.accounts);
  const settings = useAppStore((s) => s.settings);
  const resetEvents = useAppStore((s) => s.resetEvents);
  const filter = useAppStore((s) => s.filter);
  const nowUnix = useAppStore((s) => s.nowUnix);
  const syncingAll = useAppStore((s) => s.syncingAll);
  const paused = useAppStore((s) => s.fullscreenPaused);
  const showAlertsPopover = useAppStore((s) => s.showAlertsPopover);

  const setFilter = useAppStore((s) => s.setFilter);
  const toggleDisplayMode = useAppStore((s) => s.toggleDisplayMode);
  const syncAll = useAppStore((s) => s.syncAll);
  const setShowAddModal = useAppStore((s) => s.setShowAddModal);
  const setShowAlertsPopover = useAppStore((s) => s.setShowAlertsPopover);
  const acknowledgeEvents = useAppStore((s) => s.acknowledgeEvents);

  const nextReset = findNextReset(accounts, nowUnix);
  const unreadCount = resetEvents.filter((e) => !e.acknowledged).length;

  const handleToggleAlerts = () => {
    const opening = !showAlertsPopover;
    setShowAlertsPopover(opening);
    if (opening && unreadCount > 0) {
      void acknowledgeEvents();
    }
  };

  return (
    <header className="titlebar" data-tauri-drag-region>
      <div className="titlebar-left" data-tauri-drag-region>
        <div className="brand-mark" aria-hidden="true">
          <span className="brand-ring" />
          <span className="brand-core" />
        </div>
        <span className="brand-name">AI MinMax</span>

        {paused && <span className="next-reset-pill" role="status">Paused · Fullscreen</span>}
        {!paused && nextReset && (
          <div
            className="next-reset-pill"
            title={`${PROVIDER_META[nextReset.account.provider].name} • ${nextReset.account.label} (${nextReset.windowKind === "5h" ? "5-Hour" : "Weekly"})`}
          >
            <span
              className="next-dot"
              style={{ backgroundColor: PROVIDER_META[nextReset.account.provider].accent }}
            />
            <span className="next-label">
              Next: {nextReset.account.label} · {nextReset.windowKind === "5h" ? "5H" : "WK"}
            </span>
            <span className="next-time mono">
              {formatCountdown(nextReset.resetAt, nowUnix, null)}
            </span>
          </div>
        )}
      </div>

      <div className="titlebar-center">
        <div className="segmented-pills" role="tablist" aria-label="Filter provider">
          {FILTERS.map((f) => (
            <button
              key={f.id}
              type="button"
              role="tab"
              aria-selected={filter === f.id}
              className={`seg-btn ${filter === f.id ? "active" : ""} ${f.id !== "all" ? `accent-${f.id}` : ""}`}
              onClick={() => setFilter(f.id)}
            >
              {f.label}
            </button>
          ))}
        </div>

        <button
          type="button"
          className="mode-toggle-btn"
          onClick={() => void toggleDisplayMode()}
          title="Switch percentage view between Used % and Remaining %"
        >
          <span className={settings.displayMode === "used" ? "active" : ""}>Used</span>
          <span className="sep">/</span>
          <span className={settings.displayMode === "left" ? "active" : ""}>Left</span>
        </button>
      </div>

      <div className="titlebar-right">
        <button
          type="button"
          className={`icon-pill-btn ${showAlertsPopover ? "active" : ""} ${settings.muted ? "muted" : ""}`}
          onClick={handleToggleAlerts}
          title="Sounds, reset alerts, and background settings"
          aria-label="Sounds and alerts"
        >
          {settings.muted ? <VolumeX size={14} /> : <Bell size={14} />}
          {unreadCount > 0 && <span className="unread-dot">{unreadCount}</span>}
        </button>

        <button
          type="button"
          className={`icon-pill-btn ${syncingAll ? "spinning" : ""}`}
          disabled={paused}
          onClick={() => void syncAll()}
          title="Refresh all connected accounts now"
          aria-label="Sync all accounts"
        >
          <RefreshCw size={14} />
        </button>

        <button
          type="button"
          className="add-btn"
          onClick={() => setShowAddModal(true)}
          title="Add or sign into another AI account"
        >
          <Plus size={14} />
          <span>Add</span>
        </button>

        <div className="win-controls">
          <button
            type="button"
            className="win-btn"
            onClick={() => void api.minimizeWindow()}
            title="Minimize"
            aria-label="Minimize window"
          >
            <Minus size={13} />
          </button>
          <button
            type="button"
            className="win-btn close"
            onClick={() => void api.hideToTray()}
            title={
              settings.closeToTray
                ? "Hide to system tray (keeps reset alerts active)"
                : "Close AI MinMax"
            }
            aria-label="Close to tray"
          >
            <X size={14} />
          </button>
        </div>
      </div>
    </header>
  );
}

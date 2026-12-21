import { AlertCircle, ArrowLeftRight, Camera, ExternalLink, KeyRound, LoaderCircle, LogIn, MoreHorizontal, RefreshCw, SlidersHorizontal, Trash2 } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import {
  displayPct,
  formatCountdown,
  formatExactResetClock,
  formatRelativeAge,
  parseExtraJson,
  PROVIDER_META,
  usageTone,
} from "../lib/format";
import { useAppStore } from "../store/useAppStore";
import type { Account } from "../types";
import { BellButton } from "./BellButton";

interface AccountCardProps {
  account: Account;
  isBestInGroup?: boolean;
  compact?: boolean;
}

export function AccountCard({ account, isBestInGroup = false, compact = false }: AccountCardProps) {
  const settings = useAppStore((s) => s.settings);
  const nowUnix = useAppStore((s) => s.nowUnix);
  const recentResetIds = useAppStore((s) => s.recentResetIds);
  const cycleBell = useAppStore((s) => s.cycleBell);
  const syncAccount = useAppStore((s) => s.syncAccount);
  const openDesktopAccount = useAppStore((s) => s.openDesktopAccount);
  const captureClaudeDesktopSession = useAppStore((s) => s.captureClaudeDesktopSession);
  const prepareNewClaudeDesktopLogin = useAppStore((s) => s.prepareNewClaudeDesktopLogin);
  const openingId = useAppStore((s) => s.openingId);
  const setEditingAccountId = useAppStore((s) => s.setEditingAccountId);
  const setShowAddModal = useAppStore((s) => s.setShowAddModal);
  const deleteAccount = useAppStore((s) => s.deleteAccount);

  const canReconnect =
    account.sourceType === "agy_default" ||
    account.sourceType === "agy_isolated" ||
    account.sourceType === "claude_default" ||
    account.sourceType === "claude_isolated" ||
    account.sourceType === "codex_home";

  const [menuOpen, setMenuOpen] = useState(false);
  const [confirmRemove, setConfirmRemove] = useState(false);
  const menuWrapRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (!menuOpen) {
      setConfirmRemove(false);
      return;
    }
    const onPointerDown = (e: PointerEvent) => {
      if (menuWrapRef.current && !menuWrapRef.current.contains(e.target as Node)) {
        setMenuOpen(false);
      }
    };
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") setMenuOpen(false);
    };
    document.addEventListener("pointerdown", onPointerDown);
    window.addEventListener("keydown", onKeyDown);
    return () => {
      document.removeEventListener("pointerdown", onPointerDown);
      window.removeEventListener("keydown", onKeyDown);
    };
  }, [menuOpen]);

  const meta = PROVIDER_META[account.provider];
  const desktopName = account.provider === "gemini" ? "Antigravity" : meta.name;
  const isActive = Boolean(account.isActive);
  const canSwitch = Boolean(account.canSwitch);
  const accent = account.accentColor || meta.accent;
  const justReset = Boolean(recentResetIds[account.id]);
  const extra = parseExtraJson(account.extraJson);

  const pct5h = displayPct(account.used5h, settings.displayMode);
  const pctWk = displayPct(account.usedWeekly, settings.displayMode);
  const tone5h = usageTone(account.used5h);
  const toneWk = usageTone(account.usedWeekly);

  const countdown5h = formatCountdown(account.reset5hAt, nowUnix, account.used5h);
  const countdownWk = formatCountdown(account.resetWeeklyAt, nowUnix, account.usedWeekly);
  const weeklySeconds = (account.resetWeeklyAt ?? nowUnix) - nowUnix;
  const weeklyFrame = weeklySeconds > 0 && weeklySeconds <= 48 * 3600
    ? (weeklySeconds <= 24 * 3600 ? "red" : "orange")
    : undefined;

  const partnerPct =
    account.provider === "gemini" && extra && typeof extra.partnerUsed5h === "number"
      ? displayPct(extra.partnerUsed5h, settings.displayMode)
      : null;
  const partnerPool = partnerPct != null ? `3P ${partnerPct}%` : null;

  const creditsText =
    account.provider === "chatgpt" && extra
      ? extra.unlimitedCredits === true
        ? "∞ cr"
        : extra.hasCredits === true &&
            typeof extra.creditsBalance === "string" &&
            Number.isFinite(Number(extra.creditsBalance))
          ? `${Math.round(Number(extra.creditsBalance))} cr`
          : null
      : null;

  const showEmailSub =
    account.email &&
    account.email.toLowerCase() !== account.label.toLowerCase() &&
    !account.email.toLowerCase().startsWith(account.label.toLowerCase() + "@");

  const statusClass = account.isSyncing
    ? "syncing"
    : account.syncStatus === "error"
      ? "error"
      : account.syncStatus === "needs_auth"
        ? "warn"
        : account.syncStatus === "manual" || account.syncStatus === "idle"
          ? "manual"
          : "live";

  return (
    <article
      className={`account-card ${compact ? "compact" : ""} ${justReset ? "just-reset" : ""} ${isBestInGroup ? "best-in-group" : ""} ${isActive ? "active-desktop" : ""}`}
      style={{ "--card-accent": accent } as React.CSSProperties}
      data-account-id={account.id}
      data-weekly-frame={weeklyFrame}
    >
      <div className="card-header">
        <div className="card-identity">
          <span
            className={`status-dot ${statusClass}`}
            title={
              account.syncError ||
              `Synced ${formatRelativeAge(account.lastSyncedAt, nowUnix)}`
            }
          />
          <div className="card-titles">
            <div className="card-name-row">
              <span className="card-label" title={account.email || account.label}>
                {account.label}
              </span>
              {account.planTier && (
                <span className="plan-badge" style={{ backgroundColor: meta.badgeBg, color: accent }}>
                  {account.planTier}
                </span>
              )}
              {isActive && <span className="active-tag">ACTIVE</span>}
              {isBestInGroup && <span className="best-tag">BEST</span>}
            </div>
            {showEmailSub && (
              <span className="card-email" title={account.email || ""}>
                {account.email}
              </span>
            )}
          </div>
        </div>

        <div className="card-actions-wrap" ref={menuWrapRef}>
          {partnerPool && (
            <span
              className="meta-chip"
              title={`Secondary Gemini quota pool (Claude/GPT, ${settings.displayMode === "left" ? "left" : "used"})`}
            >
              {partnerPool}
            </span>
          )}
          {creditsText && (
            <span className="meta-chip" title="OpenAI Codex credit balance">
              {creditsText}
            </span>
          )}

          <button
            type="button"
            className="desktop-open-btn"
            disabled={openingId !== null}
            aria-label={
              isActive
                ? `Open ${account.label} in ${desktopName} desktop`
                : `Switch ${desktopName} to ${account.label}`
            }
            title={
              isActive
                ? `Open ${desktopName} · ${account.email || account.label} (currently active)`
                : canSwitch
                  ? `Switch ${desktopName} to ${account.email || account.label}\nSaves current login, swaps credentials, and restarts ${desktopName}.`
                  : `Switch ${desktopName} to ${account.email || account.label}\n${account.provider === "claude" ? "Capture Desktop login from the ⋯ menu first." : "Reconnect this account first to enable 1-click switching."}`
            }
            onClick={() => void openDesktopAccount(account.id)}
          >
            {openingId === account.id ? (
              <LoaderCircle className="spin" size={13} />
            ) : isActive ? (
              <ExternalLink size={13} />
            ) : (
              <ArrowLeftRight size={13} />
            )}
          </button>
          <button
            type="button"
            className="card-menu-btn"
            onClick={() => setMenuOpen((o) => !o)}
            title="Account actions"
            aria-label={`Actions for ${account.label}`}
          >
            <MoreHorizontal size={14} />
          </button>

          {menuOpen && (
            <div className="card-dropdown">
              {!isActive && (
                <button
                  type="button"
                  disabled={openingId !== null}
                  onClick={() => {
                    setMenuOpen(false);
                    void openDesktopAccount(account.id);
                  }}
                >
                  <ArrowLeftRight size={12} />
                  <span>Switch to this account</span>
                </button>
              )}
              {account.provider === "claude" && (
                <>
                  <button
                    type="button"
                    disabled={openingId !== null}
                    onClick={() => {
                      setMenuOpen(false);
                      void captureClaudeDesktopSession(account.id);
                    }}
                  >
                    <Camera size={12} />
                    <span>Capture Desktop login</span>
                  </button>
                  <button
                    type="button"
                    disabled={openingId !== null}
                    onClick={() => {
                      setMenuOpen(false);
                      void prepareNewClaudeDesktopLogin();
                    }}
                  >
                    <LogIn size={12} />
                    <span>Sign in new Claude Desktop</span>
                  </button>
                </>
              )}
              <button
                type="button"
                onClick={() => {
                  setMenuOpen(false);
                  void syncAccount(account.id);
                }}
              >
                <RefreshCw size={12} />
                <span>Refresh now</span>
              </button>
              <button
                type="button"
                onClick={() => {
                  setMenuOpen(false);
                  setEditingAccountId(account.id);
                }}
              >
                <SlidersHorizontal size={12} />
                <span>Edit / Calibrate</span>
              </button>
              {canReconnect && (
                <button
                  type="button"
                  onClick={() => {
                    setMenuOpen(false);
                    setShowAddModal(true, account.provider, account.id);
                  }}
                >
                  <KeyRound size={12} />
                  <span>Reconnect</span>
                </button>
              )}
              <button
                type="button"
                className="danger"
                onClick={() => {
                  if (!confirmRemove) {
                    setConfirmRemove(true);
                    return;
                  }
                  setMenuOpen(false);
                  void deleteAccount(account.id);
                }}
              >
                <Trash2 size={12} />
                <span>{confirmRemove ? "Confirm remove?" : "Remove"}</span>
              </button>
            </div>
          )}
        </div>
      </div>

      {/* 5-Hour Usage Window */}
      <div className="window-row">
        <span className="win-tag">5H</span>
        <div className="bar-track" title={formatExactResetClock(account.reset5hAt)}>
          <div
            className={`bar-fill tone-${tone5h}`}
            style={{ width: `${Math.max(0, Math.min(100, account.used5h ?? 0))}%` }}
          />
        </div>
        <span className={`win-pct mono tone-${tone5h}`}>
          {pct5h == null ? "—" : `${pct5h}%`}
        </span>
        <span
          className={`win-timer mono ${countdown5h === "Ready" ? "ready" : ""}`}
          title={formatExactResetClock(account.reset5hAt)}
        >
          {countdown5h}
        </span>
        <BellButton
          mode={account.bell5h}
          windowKind="5h"
          accountLabel={account.label}
          onCycle={() => void cycleBell(account.id, "5h")}
        />
      </div>

      {/* Weekly Usage Window */}
      <div className="window-row">
        <span className="win-tag">WK</span>
        <div className="bar-track" title={formatExactResetClock(account.resetWeeklyAt)}>
          <div
            className={`bar-fill tone-${toneWk}`}
            style={{ width: `${Math.max(0, Math.min(100, account.usedWeekly ?? 0))}%` }}
          />
        </div>
        <span className={`win-pct mono tone-${toneWk}`}>
          {pctWk == null ? "—" : `${pctWk}%`}
        </span>
        <span
          className={`win-timer mono ${countdownWk === "Ready" ? "ready" : ""}`}
          title={formatExactResetClock(account.resetWeeklyAt)}
        >
          {countdownWk}
        </span>
        <BellButton
          mode={account.bellWeekly}
          windowKind="weekly"
          accountLabel={account.label}
          onCycle={() => void cycleBell(account.id, "weekly")}
        />
      </div>

      {/* Subtle inline notice only when action is needed */}
      {account.syncStatus === "needs_auth" && (
        <button
          type="button"
          className="card-inline-cta warn"
          onClick={() =>
            account.provider === "gemini" || account.provider === "chatgpt"
              ? setShowAddModal(true, account.provider, account.id)
              : setEditingAccountId(account.id)
          }
          title={account.syncError || undefined}
        >
          <KeyRound size={11} />
          <span>
            {account.provider === "gemini" || account.provider === "chatgpt"
              ? account.syncError || "Reconnect account"
              : account.syncError || "Link token or StatusLine bridge"}
          </span>
        </button>
      )}
      {account.syncStatus === "error" && account.syncError && (
        <button
          type="button"
          className="card-inline-cta error"
          onClick={() => setEditingAccountId(account.id)}
          title={account.syncError}
        >
          <AlertCircle size={11} />
          <span>{account.syncError}</span>
        </button>
      )}
    </article>
  );
}

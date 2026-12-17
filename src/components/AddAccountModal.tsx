import { ExternalLink, KeyRound, Radar, Timer, UserPlus, X } from "lucide-react";
import { useEffect, useState } from "react";
import { api } from "../lib/api";
import { useAppStore } from "../store/useAppStore";
import type { Provider } from "../types";

type ModalTab = Provider | "scan" | "manual";
const tabs: [ModalTab, string][] = [
  ["gemini", "Gemini"], ["claude", "Claude"], ["chatgpt", "ChatGPT"],
  ["scan", "Scan PC"], ["manual", "Manual Timer"],
];

export function AddAccountModal() {
  const show = useAppStore((s) => s.showAddModal);
  const tab = useAppStore((s) => s.addModalTab);
  const reconnectAccountId = useAppStore((s) => s.reconnectAccountId);
  const accounts = useAppStore((s) => s.accounts);
  const loginProgress = useAppStore((s) => s.loginProgress);
  const setShowAddModal = useAppStore((s) => s.setShowAddModal);
  const startLogin = useAppStore((s) => s.startLogin);
  const cancelLogin = useAppStore((s) => s.cancelLogin);
  const clearLoginProgress = useAppStore((s) => s.clearLoginProgress);
  const scanLocalProfiles = useAppStore((s) => s.scanLocalProfiles);
  const addManualAccount = useAppStore((s) => s.addManualAccount);
  const updateClaudeToken = useAppStore((s) => s.setClaudeToken);
  const installClaudeBridge = useAppStore((s) => s.installClaudeBridge);
  const prepareNewClaudeDesktopLogin = useAppStore((s) => s.prepareNewClaudeDesktopLogin);
  const openingId = useAppStore((s) => s.openingId);

  const [label, setLabel] = useState("");
  const [claudeToken, setClaudeToken] = useState("");
  const [manualProvider, setManualProvider] = useState<Provider>("gemini");
  const [manualUsed5h, setManualUsed5h] = useState("0");
  const [manualHrs5h, setManualHrs5h] = useState("5");
  const [manualUsedWk, setManualUsedWk] = useState("0");
  const [manualDaysWk, setManualDaysWk] = useState("7");
  const [busyMsg, setBusyMsg] = useState<string | null>(null);
  const [errMsg, setErrMsg] = useState<string | null>(null);

  const isLoggingIn =
    loginProgress != null &&
    (loginProgress.stage === "started" || loginProgress.stage === "url");

  useEffect(() => {
    if (!show) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape" && !isLoggingIn) {
        setShowAddModal(false);
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [show, isLoggingIn, setShowAddModal]);

  useEffect(() => {
    if (!show) {
      setClaudeToken("");
      setLabel("");
      setErrMsg(null);
      setBusyMsg(null);
    }
  }, [show]);

  if (!show) return null;

  const reconnectTarget = reconnectAccountId
    ? accounts.find((a) => a.id === reconnectAccountId) || null
    : null;

  const handleOAuthConnect = async (provider: Provider) => {
    setErrMsg(null);
    setBusyMsg(null);
    try {
      await startLogin(
        provider,
        reconnectTarget ? null : label.trim() || null,
        reconnectTarget ? reconnectTarget.id : null
      );
    } catch (err) {
      setErrMsg(err instanceof Error ? err.message : String(err));
    }
  };

  const handleClaudeTokenSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    setErrMsg(null);
    const tok = claudeToken.trim();
    if (!tok) {
      setErrMsg("Paste a Claude setup-token or OAuth token first.");
      return;
    }
    try {
      if (reconnectTarget && reconnectTarget.provider === "claude") {
        await updateClaudeToken(reconnectTarget.id, tok);
      } else {
        await addManualAccount({
          provider: "claude",
          label: label.trim() || "Claude Account",
          planTier: "Pro",
          rawToken: tok,
        });
      }
      setLabel("");
      setClaudeToken("");
      setShowAddModal(false);
    } catch (err) {
      setErrMsg(err instanceof Error ? err.message : String(err));
    }
  };

  const handleManualSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    setErrMsg(null);
    const now = Math.floor(Date.now() / 1000);
    const hrs5 = Number(manualHrs5h);
    const daysW = Number(manualDaysWk);
    const r5 = Number.isFinite(hrs5) && hrs5 > 0 ? now + Math.round(hrs5 * 3600) : null;
    const rw = Number.isFinite(daysW) && daysW > 0 ? now + Math.round(daysW * 86400) : null;

    const u5 =
      manualUsed5h.trim() === "" && r5 === null
        ? null
        : Math.max(0, Math.min(100, Number(manualUsed5h) || 0));
    const uw =
      manualUsedWk.trim() === "" && rw === null
        ? null
        : Math.max(0, Math.min(100, Number(manualUsedWk) || 0));

    try {
      await addManualAccount({
        provider: manualProvider,
        label: label.trim() || `${manualProvider.toUpperCase()} Timer`,
        planTier: "Manual",
        used5h: u5,
        reset5hAt: r5,
        usedWeekly: uw,
        resetWeeklyAt: rw,
      });
      setLabel("");
      setShowAddModal(false);
    } catch (err) {
      setErrMsg(err instanceof Error ? err.message : String(err));
    }
  };

  const handleScan = async () => {
    setErrMsg(null);
    setBusyMsg("Scanning PC profiles...");
    try {
      const msg = await scanLocalProfiles();
      setBusyMsg(msg);
    } catch (err) {
      setErrMsg(err instanceof Error ? err.message : String(err));
      setBusyMsg(null);
    }
  };

  const handleBridge = async () => {
    setErrMsg(null);
    try {
      const msg = await installClaudeBridge(null);
      setBusyMsg(msg);
    } catch (err) {
      setErrMsg(err instanceof Error ? err.message : String(err));
    }
  };

  const handleNewClaudeDesktop = async () => {
    setErrMsg(null);
    setBusyMsg(null);
    try {
      await prepareNewClaudeDesktopLogin();
      setShowAddModal(false);
    } catch (err) {
      setErrMsg(err instanceof Error ? err.message : String(err));
    }
  };

  const switchTab = (next: ModalTab) => {
    if (next === tab || isLoggingIn) return;
    setClaudeToken("");
    setErrMsg(null);
    setBusyMsg(null);
    clearLoginProgress();
    setShowAddModal(true, next);
  };

  return (
    <div className="modal-backdrop" onClick={() => !isLoggingIn && setShowAddModal(false)}>
      <div
        className="modal-panel"
        onClick={(e) => e.stopPropagation()}
        role="dialog"
        aria-modal="true"
        aria-label="Add AI Account"
      >
        <div className="modal-header">
          <div className="modal-title-group">
            <UserPlus size={16} />
            <h2>
              {reconnectTarget ? `Reconnect ${reconnectTarget.label}` : "Connect Account"}
            </h2>
          </div>
          <button
            type="button"
            className="modal-close-btn"
            disabled={isLoggingIn}
            onClick={() => setShowAddModal(false)}
            aria-label="Close modal"
          >
            <X size={15} />
          </button>
        </div>

        <div className="modal-tabs" role="tablist">
          {tabs.map(([id, name]) => (
            <button
              key={id}
              type="button"
              role="tab"
              aria-selected={tab === id}
              disabled={isLoggingIn}
              className={tab === id ? `active accent-${id}` : ""}
              onClick={() => switchTab(id)}
            >
              {name}
            </button>
          ))}
        </div>

        <div className="modal-body">
          {(tab === "gemini" || tab === "chatgpt" || (tab === "claude" && loginProgress)) && (
            <div className="connect-stack">
              {tab !== "claude" && (
                <p className="modal-desc">
                  {reconnectTarget && tab === "gemini"
                    ? `Sign in again as ${reconnectTarget.email || reconnectTarget.label}. AI MinMax will store an isolated, DPAPI-encrypted Google OAuth credential for this card without altering your main Antigravity login.`
                    : reconnectTarget && tab === "chatgpt"
                      ? `Sign in again as ${reconnectTarget.email || reconnectTarget.label}. AI MinMax will refresh the isolated Codex OAuth profile for this card without altering your active Codex login.`
                      : tab === "gemini"
                        ? "Signs into an isolated Antigravity Google OAuth slot inside AI MinMax. Zero tokens are spent when reading 5-hour & weekly quotas."
                        : "Signs into an isolated Codex OAuth profile inside AI MinMax. Reads live 5-hour & weekly limits directly with zero tokens spent."}
                </p>
              )}
              {!reconnectTarget && tab !== "claude" && (
                <label className="field-label">
                  <span>Nickname (optional)</span>
                  <input
                    type="text"
                    value={label}
                    onChange={(e) => setLabel(e.target.value)}
                    placeholder={tab === "gemini" ? "e.g. Gemini Work" : "e.g. ChatGPT Spare"}
                  />
                </label>
              )}

              {loginProgress && loginProgress.provider === tab && (
                <div className={`login-status-box stage-${loginProgress.stage}`}>
                  <div className="login-status-text">
                    {loginProgress.message || "Waiting for browser sign-in..."}
                  </div>
                  {loginProgress.authUrl && (
                    <button
                      type="button"
                      className="link-btn"
                      onClick={() => void api.openExternalUrl(loginProgress.authUrl!)}
                    >
                      <ExternalLink size={12} />
                      <span>Open Sign-In URL</span>
                    </button>
                  )}
                  {loginProgress.stage === "completed" && (
                    <button
                      type="button"
                      className="primary-btn"
                      onClick={() => setShowAddModal(false)}
                    >
                      Done
                    </button>
                  )}
                </div>
              )}

              <div className="modal-footer-actions">
                {isLoggingIn && loginProgress ? (
                  <button
                    type="button"
                    className="secondary-btn"
                    disabled={loginProgress.loginId === "pending"}
                    onClick={() => void cancelLogin(loginProgress.loginId).catch((err) => setErrMsg(String(err)))}
                  >
                    Cancel Sign-In
                  </button>
                ) : tab === "claude" ? (
                  <button type="button" className="secondary-btn" onClick={clearLoginProgress}>
                    Back to Claude
                  </button>
                ) : (
                  <button
                    type="button"
                    className="primary-btn"
                    onClick={() => void handleOAuthConnect(tab)}
                  >
                    {reconnectTarget
                      ? `Reconnect ${reconnectTarget.label}`
                      : `Sign in with ${tab === "gemini" ? "Google (Gemini)" : "ChatGPT"}`}
                  </button>
                )}
              </div>
            </div>
          )}

          {tab === "claude" && !loginProgress && (
            <div className="connect-stack">
              <p className="modal-desc">
                {reconnectTarget && reconnectTarget.provider === "claude" ? (
                  <>
                    Update the Claude OAuth / <code>setup-token</code> for{" "}
                    <strong>{reconnectTarget.email || reconnectTarget.label}</strong> (stored
                    encrypted with Windows DPAPI) or sign in via Browser Login.
                  </>
                ) : (
                  <>
                    Connect an Anthropic Claude subscription using a long-lived{" "}
                    <code>claude setup-token</code> (stored encrypted with Windows DPAPI) or sign
                    in via isolated browser profile.
                  </>
                )}
              </p>

              <form onSubmit={handleClaudeTokenSubmit} className="connect-stack">
                {!(reconnectTarget && reconnectTarget.provider === "claude") && (
                  <label className="field-label">
                    <span>Account Name</span>
                    <input
                      type="text"
                      value={label}
                      onChange={(e) => setLabel(e.target.value)}
                      placeholder="e.g. Claude Main or Claude #2"
                    />
                  </label>
                )}

                <label className="field-label">
                  <span>Claude OAuth / setup-token</span>
                  <input
                    type="password"
                    value={claudeToken}
                    onChange={(e) => setClaudeToken(e.target.value)}
                    placeholder="Paste token from `claude setup-token`"
                  />
                </label>

                <div className="modal-footer-actions space-between">
                  <button
                    type="button"
                    className="secondary-btn"
                    onClick={() => void handleBridge()}
                    title="Creates ~/.claude/aiminmax-statusline.py for local usage updates"
                  >
                    <KeyRound size={13} />
                    <span>Enable Live StatusLine Sync</span>
                  </button>
                  <div className="btn-row">
                    <button
                      type="button"
                      className="secondary-btn"
                      onClick={() => void handleOAuthConnect("claude")}
                    >
                      Browser Login
                    </button>
                    <button
                      type="button"
                      className="secondary-btn"
                      disabled={openingId !== null}
                      onClick={() => void handleNewClaudeDesktop()}
                      title="Saves current Claude Desktop session and opens a fresh sign-in screen"
                    >
                      New Desktop Login
                    </button>
                    <button type="submit" className="primary-btn">
                      {reconnectTarget && reconnectTarget.provider === "claude"
                        ? "Update Token"
                        : "Save Token"}
                    </button>
                  </div>
                </div>
              </form>
            </div>
          )}

          {tab === "scan" && (
            <div className="connect-stack">
              <p className="modal-desc">
                Scans your PC for existing Antigravity (<code>~/.gemini</code>), Codex Desktop
                Profiles (<code>%LOCALAPPDATA%\Codex Desktop Profiles</code>, <code>~/.codex</code>
                , and <code>~/CodexAccounts/vault</code>), and Claude Code (<code>~/.claude</code>)
                logins without duplicating existing cards.
              </p>
              <div className="modal-footer-actions">
                <button type="button" className="primary-btn" onClick={() => void handleScan()}>
                  <Radar size={14} />
                  <span>Scan Local PC Profiles</span>
                </button>
              </div>
            </div>
          )}

          {tab === "manual" && (
            <form onSubmit={handleManualSubmit} className="connect-stack">
              <p className="modal-desc">
                Track a web-only account by entering its current percentage and when its 5-hour or
                weekly window resets.
              </p>
              <div className="form-grid-2">
                <label className="field-label">
                  <span>Provider</span>
                  <select
                    value={manualProvider}
                    onChange={(e) => setManualProvider(e.target.value as Provider)}
                  >
                    <option value="gemini">Gemini</option>
                    <option value="claude">Claude</option>
                    <option value="chatgpt">ChatGPT</option>
                  </select>
                </label>
                <label className="field-label">
                  <span>Account Name</span>
                  <input
                    type="text"
                    value={label}
                    onChange={(e) => setLabel(e.target.value)}
                    placeholder="e.g. Web Spare"
                    required
                  />
                </label>
                <label className="field-label">
                  <span>5H Used (%)</span>
                  <input
                    type="number"
                    min={0}
                    max={100}
                    value={manualUsed5h}
                    onChange={(e) => setManualUsed5h(e.target.value)}
                  />
                </label>
                <label className="field-label">
                  <span>5H Resets in (hours)</span>
                  <input
                    type="number"
                    min={0}
                    max={24}
                    step="0.25"
                    value={manualHrs5h}
                    onChange={(e) => setManualHrs5h(e.target.value)}
                  />
                </label>
                <label className="field-label">
                  <span>Weekly Used (%)</span>
                  <input
                    type="number"
                    min={0}
                    max={100}
                    value={manualUsedWk}
                    onChange={(e) => setManualUsedWk(e.target.value)}
                  />
                </label>
                <label className="field-label">
                  <span>Weekly Resets in (days)</span>
                  <input
                    type="number"
                    min={0}
                    max={14}
                    step="0.5"
                    value={manualDaysWk}
                    onChange={(e) => setManualDaysWk(e.target.value)}
                  />
                </label>
              </div>
              <div className="modal-footer-actions">
                <button type="submit" className="primary-btn">
                  <Timer size={14} />
                  <span>Add Manual Tracker</span>
                </button>
              </div>
            </form>
          )}

          {busyMsg && <div className="feedback-box ok">{busyMsg}</div>}
          {errMsg && <div className="feedback-box error">{errMsg}</div>}
        </div>
      </div>
    </div>
  );
}

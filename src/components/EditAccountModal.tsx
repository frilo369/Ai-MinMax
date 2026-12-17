import { KeyRound, SlidersHorizontal, Trash2, X } from "lucide-react";
import { useEffect, useState } from "react";
import { useAppStore } from "../store/useAppStore";

const ACCENT_SWATCHES = ["", "#5B9BFF", "#F29966", "#3EE0A8", "#B084F8", "#F5C98A", "#F58AA0"];

export function EditAccountModal() {
  const accounts = useAppStore((s) => s.accounts);
  const editingId = useAppStore((s) => s.editingAccountId);
  const setEditingId = useAppStore((s) => s.setEditingAccountId);
  const updateAccount = useAppStore((s) => s.updateAccount);
  const setClaudeToken = useAppStore((s) => s.setClaudeToken);
  const installClaudeBridge = useAppStore((s) => s.installClaudeBridge);
  const deleteAccount = useAppStore((s) => s.deleteAccount);

  const account = accounts.find((a) => a.id === editingId) || null;

  const [label, setLabel] = useState("");
  const [planTier, setPlanTier] = useState("");
  const [accentColor, setAccentColor] = useState("");
  const [used5h, setUsed5h] = useState("");
  const [hrs5h, setHrs5h] = useState("");
  const [usedWk, setUsedWk] = useState("");
  const [daysWk, setDaysWk] = useState("");
  const [used5hDirty, setUsed5hDirty] = useState(false);
  const [hrs5hDirty, setHrs5hDirty] = useState(false);
  const [usedWkDirty, setUsedWkDirty] = useState(false);
  const [daysWkDirty, setDaysWkDirty] = useState(false);
  const [confirmDelete, setConfirmDelete] = useState(false);
  const [claudeTok, setClaudeTok] = useState("");
  const [msg, setMsg] = useState<string | null>(null);
  const [errMsg, setErrMsg] = useState<string | null>(null);

  useEffect(() => {
    if (!editingId) return;
    const acc = useAppStore.getState().accounts.find((a) => a.id === editingId);
    if (!acc) return;
    const now = Math.floor(Date.now() / 1000);
    setLabel(acc.label);
    setPlanTier(acc.planTier ?? "");
    setAccentColor(acc.accentColor ?? "");
    setUsed5h(acc.used5h != null ? String(Math.round(acc.used5h)) : "");
    setHrs5h(
      acc.reset5hAt && acc.reset5hAt > now ? ((acc.reset5hAt - now) / 3600).toFixed(2) : ""
    );
    setUsedWk(acc.usedWeekly != null ? String(Math.round(acc.usedWeekly)) : "");
    setDaysWk(
      acc.resetWeeklyAt && acc.resetWeeklyAt > now
        ? ((acc.resetWeeklyAt - now) / 86400).toFixed(2)
        : ""
    );
    setUsed5hDirty(false);
    setHrs5hDirty(false);
    setUsedWkDirty(false);
    setDaysWkDirty(false);
    setConfirmDelete(false);
    setClaudeTok("");
    setMsg(null);
    setErrMsg(null);
  }, [editingId]);

  useEffect(() => {
    if (!editingId) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setEditingId(null);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [editingId, setEditingId]);

  if (!account) return null;

  const handleSave = async (e: React.FormEvent) => {
    e.preventDefault();
    setErrMsg(null);
    try {
      const now = Math.floor(Date.now() / 1000);
      const parsed5 = hrs5h.trim() ? Number(hrs5h) : NaN;
      const parsedW = daysWk.trim() ? Number(daysWk) : NaN;

      await updateAccount({
        accountId: account.id,
        label: label.trim() || account.label,
        planTier: planTier.trim(),
        accentColor,
        ...(used5hDirty
          ? {
              used5h: used5h.trim()
                ? Math.max(0, Math.min(100, Number(used5h)))
                : null,
            }
          : {}),
        ...(hrs5hDirty
          ? {
              reset5hAt:
                Number.isFinite(parsed5) && parsed5 > 0
                  ? now + Math.round(parsed5 * 3600)
                  : null,
            }
          : {}),
        ...(usedWkDirty
          ? {
              usedWeekly: usedWk.trim()
                ? Math.max(0, Math.min(100, Number(usedWk)))
                : null,
            }
          : {}),
        ...(daysWkDirty
          ? {
              resetWeeklyAt:
                Number.isFinite(parsedW) && parsedW > 0
                  ? now + Math.round(parsedW * 86400)
                  : null,
            }
          : {}),
      });

      if (account.provider === "claude" && claudeTok.trim()) {
        await setClaudeToken(account.id, claudeTok.trim());
      }
      setEditingId(null);
    } catch (err) {
      setErrMsg(err instanceof Error ? err.message : String(err));
    }
  };

  const handleBridge = async () => {
    setErrMsg(null);
    try {
      const res = await installClaudeBridge(account.id);
      setMsg(res);
    } catch (err) {
      setErrMsg(err instanceof Error ? err.message : String(err));
    }
  };

  return (
    <div className="modal-backdrop" onClick={() => setEditingId(null)}>
      <div
        className="modal-panel"
        onClick={(e) => e.stopPropagation()}
        role="dialog"
        aria-modal="true"
        aria-label={`Edit ${account.label}`}
      >
        <div className="modal-header">
          <div className="modal-title-group">
            <SlidersHorizontal size={15} />
            <h2>Edit {account.label}</h2>
          </div>
          <button
            type="button"
            className="modal-close-btn"
            onClick={() => setEditingId(null)}
            aria-label="Close edit modal"
          >
            <X size={15} />
          </button>
        </div>

        <form onSubmit={handleSave} className="modal-body connect-stack">
          <div className="form-grid-2">
            <label className="field-label">
              <span>Display Name</span>
              <input
                type="text"
                value={label}
                onChange={(e) => setLabel(e.target.value)}
                required
              />
            </label>
            <label className="field-label">
              <span>Plan Badge</span>
              <input
                type="text"
                value={planTier}
                onChange={(e) => setPlanTier(e.target.value)}
                placeholder="Pro / Plus / Max"
              />
            </label>
          </div>

          <div className="field-label">
            <span>Card Accent</span>
            <div className="swatch-row">
              {ACCENT_SWATCHES.map((sw) => (
                <button
                  key={sw || "default"}
                  type="button"
                  className={`swatch-btn ${accentColor === sw ? "active" : ""}`}
                  style={{ backgroundColor: sw || "#2a3346" }}
                  onClick={() => setAccentColor(sw)}
                  title={sw || "Provider default"}
                />
              ))}
            </div>
          </div>

          <div className="form-grid-2">
            <label className="field-label">
              <span>5H Used (%)</span>
              <input
                type="number"
                min={0}
                max={100}
                value={used5h}
                onChange={(e) => {
                  setUsed5h(e.target.value);
                  setUsed5hDirty(true);
                }}
              />
            </label>
            <label className="field-label">
              <span>5H Resets in (hours)</span>
              <input
                type="number"
                min={0}
                max={24}
                step="0.1"
                value={hrs5h}
                onChange={(e) => {
                  setHrs5h(e.target.value);
                  setHrs5hDirty(true);
                }}
              />
            </label>
            <label className="field-label">
              <span>Weekly Used (%)</span>
              <input
                type="number"
                min={0}
                max={100}
                value={usedWk}
                onChange={(e) => {
                  setUsedWk(e.target.value);
                  setUsedWkDirty(true);
                }}
              />
            </label>
            <label className="field-label">
              <span>Weekly Resets in (days)</span>
              <input
                type="number"
                min={0}
                max={14}
                step="0.1"
                value={daysWk}
                onChange={(e) => {
                  setDaysWk(e.target.value);
                  setDaysWkDirty(true);
                }}
              />
            </label>
          </div>

          {account.provider === "claude" && (
            <div className="claude-auth-box">
              <label className="field-label">
                <span>
                  Claude OAuth / setup-token{" "}
                  {account.hasToken ? "(DPAPI token saved)" : "(not saved)"}
                </span>
                <input
                  type="password"
                  value={claudeTok}
                  onChange={(e) => setClaudeTok(e.target.value)}
                  placeholder="Paste new token to replace/save"
                />
              </label>
              <button type="button" className="secondary-btn" onClick={() => void handleBridge()}>
                <KeyRound size={12} />
                <span>Install Claude Live StatusLine Bridge</span>
              </button>
            </div>
          )}

          {msg && <div className="feedback-box ok">{msg}</div>}
          {errMsg && <div className="feedback-box error">{errMsg}</div>}

          <div className="modal-footer-actions space-between">
            <button
              type="button"
              className="secondary-btn danger"
              onClick={() => {
                if (!confirmDelete) {
                  setConfirmDelete(true);
                  return;
                }
                void deleteAccount(account.id);
                setEditingId(null);
              }}
            >
              <Trash2 size={13} />
              <span>{confirmDelete ? "Confirm Remove" : "Remove Account"}</span>
            </button>
            <div className="btn-row">
              <button type="button" className="secondary-btn" onClick={() => setEditingId(null)}>
                Cancel
              </button>
              <button type="submit" className="primary-btn">
                Save Changes
              </button>
            </div>
          </div>
        </form>
      </div>
    </div>
  );
}

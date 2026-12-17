import { Sparkles } from "lucide-react";
import { displayPct, isAccountReady, pickBestAccount, PROVIDER_META } from "../lib/format";
import { useAppStore } from "../store/useAppStore";
import type { Provider } from "../types";

const PROVIDERS: Provider[] = ["gemini", "claude", "chatgpt"];

export function SummaryStrip() {
  const accounts = useAppStore((s) => s.accounts);
  const filter = useAppStore((s) => s.filter);
  const setFilter = useAppStore((s) => s.setFilter);

  const bestOverall = pickBestAccount(accounts);
  const bestOverall5hLeft = displayPct(bestOverall?.used5h ?? null, "left");
  const bestOverallWkLeft = displayPct(bestOverall?.usedWeekly ?? null, "left");
  const bestOverallFree =
    bestOverall5hLeft != null
      ? `${bestOverall5hLeft}% 5H free`
      : bestOverallWkLeft != null
        ? `${bestOverallWkLeft}% WK free`
        : null;

  return (
    <section className="summary-strip" aria-label="Provider readiness summary">
      <div className="provider-summary-pills">
        {PROVIDERS.map((p) => {
          const meta = PROVIDER_META[p];
          const group = accounts.filter((a) => a.provider === p);
          const readyCount = group.filter(isAccountReady).length;
          const bestForProvider = pickBestAccount(accounts, p);
          const bestFreePct =
            displayPct(bestForProvider?.used5h ?? null, "left") ??
            displayPct(bestForProvider?.usedWeekly ?? null, "left");
          const active = filter === p;

          return (
            <button
              key={p}
              type="button"
              className={`summary-chip ${active ? "active" : ""}`}
              style={{ "--provider-accent": meta.accent } as React.CSSProperties}
              onClick={() => setFilter(active ? "all" : p)}
              title={`Filter ${meta.name} accounts`}
            >
              <span className="summary-dot" />
              <span className="summary-name">{meta.name}</span>
              <span className="summary-count mono">
                {group.length === 0 ? "0" : `${readyCount}/${group.length} ready`}
              </span>
              {bestFreePct != null && (
                <span className="summary-best mono">· {bestFreePct}% free</span>
              )}
            </button>
          );
        })}
      </div>

      {bestOverall && (
        <div
          className="best-pick-pill"
          title="Account with the most 5-hour and weekly headroom right now"
        >
          <Sparkles size={12} />
          <span className="best-label">Best now:</span>
          <span
            className="best-account"
            style={{ color: PROVIDER_META[bestOverall.provider].accent }}
          >
            {PROVIDER_META[bestOverall.provider].short} · {bestOverall.label}
          </span>
          {bestOverallFree && <span className="best-free mono">({bestOverallFree})</span>}
        </div>
      )}
    </section>
  );
}

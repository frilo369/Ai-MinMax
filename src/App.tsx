import { Plus, Radar, X } from "lucide-react";
import { useEffect } from "react";
import { AccountCard } from "./components/AccountCard";
import { AddAccountModal } from "./components/AddAccountModal";
import { AlertsPopover } from "./components/AlertsPopover";
import { EditAccountModal } from "./components/EditAccountModal";
import { SummaryStrip } from "./components/SummaryStrip";
import { TitleBar } from "./components/TitleBar";
import { pickBestAccount, PROVIDER_META } from "./lib/format";
import { useAppStore } from "./store/useAppStore";
import type { Provider } from "./types";

const PROVIDER_ORDER: Provider[] = ["gemini", "claude", "chatgpt"];

export default function App() {
  const accounts = useAppStore((s) => s.accounts);
  const filter = useAppStore((s) => s.filter);
  const loading = useAppStore((s) => s.loading);
  const paused = useAppStore((s) => s.fullscreenPaused);
  const toastBanner = useAppStore((s) => s.toastBanner);
  const init = useAppStore((s) => s.init);
  const clearToast = useAppStore((s) => s.clearToast);
  const setShowAddModal = useAppStore((s) => s.setShowAddModal);
  const scanLocalProfiles = useAppStore((s) => s.scanLocalProfiles);

  useEffect(() => {
    const ready = init();
    return () => {
      void ready.then((cleanup) => cleanup());
    };
  }, [init]);

  const visibleProviders = filter === "all" ? PROVIDER_ORDER : [filter];
  const isDense = accounts.length > 6;

  return (
    <div className="app-shell" data-paused={paused}>
      <div className="ambient-glow" aria-hidden="true" />
      <TitleBar />
      <SummaryStrip />

      {toastBanner && (
        <div className="toast-banner" role="status">
          <span>{toastBanner}</span>
          <button type="button" onClick={clearToast} aria-label="Dismiss message">
            <X size={12} />
          </button>
        </div>
      )}

      <main className={`board ${filter !== "all" ? "single-provider" : "three-lanes"}`}>
        {loading ? (
          <div className="empty-state">
            <div className="spinner-ring" />
            <p>Connecting local AI accounts...</p>
          </div>
        ) : accounts.length === 0 ? (
          <div className="empty-state">
            <h2>No AI accounts connected yet</h2>
            <p>
              Scan this PC for existing Gemini, Claude, and ChatGPT profiles or sign into a new
              account.
            </p>
            <div className="btn-row">
              <button
                type="button"
                className="primary-btn"
                onClick={() => void scanLocalProfiles()}
              >
                <Radar size={14} />
                <span>Scan PC Profiles</span>
              </button>
              <button
                type="button"
                className="secondary-btn"
                onClick={() => setShowAddModal(true, "gemini")}
              >
                <Plus size={14} />
                <span>Connect Account</span>
              </button>
            </div>
          </div>
        ) : (
          visibleProviders.map((provider) => {
            const meta = PROVIDER_META[provider];
            const list = accounts.filter((a) => a.provider === provider);
            const best = pickBestAccount(accounts, provider);

            return (
              <section
                key={provider}
                className="provider-lane"
                style={{ "--lane-accent": meta.accent } as React.CSSProperties}
                aria-label={`${meta.name} accounts`}
              >
                <header className="lane-header">
                  <div className="lane-title-wrap">
                    <span className="lane-dot" />
                    <h2 className="lane-title">{meta.name}</h2>
                    <span className="lane-count mono">{list.length}</span>
                  </div>
                  <button
                    type="button"
                    className="lane-add-btn"
                    onClick={() => setShowAddModal(true, provider)}
                    title={`Add ${meta.name} account`}
                    aria-label={`Add ${meta.name} account`}
                  >
                    <Plus size={13} />
                  </button>
                </header>

                <div className={`lane-cards ${filter !== "all" ? "grid-cards" : ""}`}>
                  {list.length === 0 ? (
                    <button
                      type="button"
                      className="lane-empty-card"
                      onClick={() => setShowAddModal(true, provider)}
                    >
                      <Plus size={15} />
                      <span>Connect {meta.name} account</span>
                    </button>
                  ) : (
                    list.map((acc) => (
                      <AccountCard
                        key={acc.id}
                        account={acc}
                        compact={isDense && filter === "all"}
                        isBestInGroup={best?.id === acc.id && list.length > 1}
                      />
                    ))
                  )}
                </div>
              </section>
            );
          })
        )}
      </main>

      <AlertsPopover />
      <AddAccountModal />
      <EditAccountModal />
    </div>
  );
}

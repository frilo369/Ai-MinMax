import type { Account, Provider } from "../types";

export const PROVIDER_META: Record<
  Provider,
  { name: string; short: string; accent: string; glow: string; badgeBg: string }
> = {
  gemini: {
    name: "Gemini",
    short: "Gemini",
    accent: "#5B9BFF",
    glow: "rgba(91, 155, 255, 0.22)",
    badgeBg: "rgba(91, 155, 255, 0.14)",
  },
  claude: {
    name: "Claude",
    short: "Claude",
    accent: "#F29966",
    glow: "rgba(242, 153, 102, 0.22)",
    badgeBg: "rgba(242, 153, 102, 0.14)",
  },
  chatgpt: {
    name: "ChatGPT",
    short: "ChatGPT",
    accent: "#3EE0A8",
    glow: "rgba(62, 224, 168, 0.20)",
    badgeBg: "rgba(62, 224, 168, 0.14)",
  },
};

export function formatCountdown(
  resetAtUnix: number | null,
  nowUnix: number,
  usedPct: number | null
): string {
  if (resetAtUnix == null) {
    if (usedPct != null && usedPct <= 0.1) return "Ready";
    return "—";
  }
  const diff = resetAtUnix - nowUnix;
  if (diff <= 0) {
    return "Ready";
  }
  if (diff < 60) {
    return `${diff}s`;
  }
  if (diff < 3600) {
    const m = Math.floor(diff / 60);
    const s = diff % 60;
    return `${m}m ${s.toString().padStart(2, "0")}s`;
  }
  if (diff < 86400) {
    const h = Math.floor(diff / 3600);
    const m = Math.floor((diff % 3600) / 60);
    return `${h}h ${m}m`;
  }
  const d = Math.floor(diff / 86400);
  const h = Math.floor((diff % 86400) / 3600);
  return `${d}d ${h}h`;
}

export function formatExactResetClock(resetAtUnix: number | null): string {
  if (!resetAtUnix) return "No active countdown";
  const d = new Date(resetAtUnix * 1000);
  return d.toLocaleString(undefined, {
    weekday: "short",
    month: "short",
    day: "numeric",
    hour: "2-digit",
    minute: "2-digit",
  });
}

export function formatRelativeAge(tsUnix: number | null, nowUnix: number): string {
  if (!tsUnix) return "Never";
  const diff = Math.max(0, nowUnix - tsUnix);
  if (diff < 15) return "Just now";
  if (diff < 60) return `${diff}s ago`;
  if (diff < 3600) return `${Math.floor(diff / 60)}m ago`;
  if (diff < 86400) return `${Math.floor(diff / 3600)}h ago`;
  return `${Math.floor(diff / 86400)}d ago`;
}

export function displayPct(usedPct: number | null, mode: "used" | "left"): number | null {
  if (usedPct == null || Number.isNaN(usedPct)) return null;
  const clamped = Math.max(0, Math.min(100, usedPct));
  return mode === "left" ? Math.round(100 - clamped) : Math.round(clamped);
}

export function usageTone(usedPct: number | null): "fresh" | "steady" | "warn" | "critical" | "none" {
  if (usedPct == null) return "none";
  if (usedPct >= 90) return "critical";
  if (usedPct >= 70) return "warn";
  if (usedPct >= 35) return "steady";
  return "fresh";
}

export interface NextResetInfo {
  account: Account;
  windowKind: "5h" | "weekly";
  resetAt: number;
}

export function findNextReset(accounts: Account[], nowUnix: number): NextResetInfo | null {
  let best: NextResetInfo | null = null;
  for (const account of accounts) {
    const candidates: Array<["5h" | "weekly", number | null]> = [
      ["5h", account.reset5hAt],
      ["weekly", account.resetWeeklyAt],
    ];
    for (const [windowKind, resetAt] of candidates) {
      if (resetAt != null && resetAt > nowUnix) {
        if (!best || resetAt < best.resetAt) {
          best = { account, windowKind, resetAt };
        }
      }
    }
  }
  return best;
}

/** Pick the account with the highest remaining headroom for min-maxing. */
export function pickBestAccount(accounts: Account[], provider?: Provider): Account | null {
  const pool = accounts.filter(
    (a) =>
      (!provider || a.provider === provider) &&
      a.syncStatus !== "error" &&
      a.syncStatus !== "needs_auth" &&
      (a.used5h != null || a.usedWeekly != null)
  );
  if (pool.length === 0) return null;

  const score = (a: Account): number => {
    const u5 = a.used5h ?? a.usedWeekly ?? 50;
    const uw = a.usedWeekly ?? 25;
    // Penalize accounts capped near 100% on either window
    const capPenalty = u5 >= 98 || uw >= 98 ? 500 : 0;
    return u5 * 0.65 + uw * 0.35 + capPenalty;
  };

  return [...pool].sort((a, b) => score(a) - score(b))[0] ?? null;
}

export function isAccountReady(a: Account): boolean {
  if (a.syncStatus === "error" || a.syncStatus === "needs_auth") return false;
  if (a.used5h == null && a.usedWeekly == null) return false;
  if (a.used5h != null && a.used5h >= 95) return false;
  if (a.usedWeekly != null && a.usedWeekly >= 95) return false;
  return true;
}

export function parseExtraJson(extraJson: string | null): Record<string, unknown> | null {
  if (!extraJson) return null;
  try {
    const parsed = JSON.parse(extraJson);
    return parsed && typeof parsed === "object" ? (parsed as Record<string, unknown>) : null;
  } catch {
    return null;
  }
}

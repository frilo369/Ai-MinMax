import { Bell, BellRing } from "lucide-react";
import type { BellMode } from "../types";

interface BellButtonProps {
  mode: BellMode;
  windowKind: "5h" | "weekly";
  accountLabel: string;
  onCycle: () => void;
}

export function BellButton({ mode, windowKind, accountLabel, onCycle }: BellButtonProps) {
  const winLabel = windowKind === "5h" ? "5-Hour" : "Weekly";

  const tooltip =
    mode === "off"
      ? `${winLabel} alert OFF for ${accountLabel} — click to ring on every reset`
      : mode === "always"
        ? `${winLabel} alert: EVERY reset for ${accountLabel} — click for next reset only (1×)`
        : `${winLabel} alert: NEXT reset only (1×) for ${accountLabel} — click to turn off`;

  const nextStateLabel =
    mode === "off" ? "Off" : mode === "always" ? "Every reset" : "Once";

  return (
    <button
      type="button"
      className={`bell-btn bell-${mode} bell-kind-${windowKind}`}
      onClick={onCycle}
      title={tooltip}
      aria-label={`${accountLabel} ${winLabel} reset alert: ${nextStateLabel}`}
      data-bell-mode={mode}
      data-bell-window={windowKind}
    >
      {mode === "off" ? <Bell size={13} /> : <BellRing size={13} />}
      {mode === "once" && <span className="bell-once-badge">1</span>}
    </button>
  );
}

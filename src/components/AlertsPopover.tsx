import { FolderOpen, Play, Power, RotateCcw, Volume2, VolumeX, X } from "lucide-react";
import { useEffect, useState } from "react";
import { api } from "../lib/api";
import { formatRelativeAge, PROVIDER_META } from "../lib/format";
import { useAppStore } from "../store/useAppStore";

export function AlertsPopover() {
  const show = useAppStore((s) => s.showAlertsPopover);
  const settings = useAppStore((s) => s.settings);
  const resetEvents = useAppStore((s) => s.resetEvents);
  const nowUnix = useAppStore((s) => s.nowUnix);
  const version = useAppStore((s) => s.version);
  const setShow = useAppStore((s) => s.setShowAlertsPopover);
  const updateSettings = useAppStore((s) => s.updateSettings);
  const testSound = useAppStore((s) => s.testSound);

  const [draftVolume, setDraftVolume] = useState<number>(Math.round(settings.volume * 100));

  useEffect(() => {
    setDraftVolume(Math.round(settings.volume * 100));
  }, [settings.volume]);

  useEffect(() => {
    if (!show) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setShow(false);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [show, setShow]);

  if (!show) return null;

  const commitVolume = (pct: number) => {
    const clamped = Math.max(0, Math.min(100, Math.round(pct)));
    const nextMuted = clamped <= 0;
    const currentPct = Math.round(settings.volume * 100);
    if (clamped === currentPct && nextMuted === settings.muted) return;
    void updateSettings({ volume: clamped / 100, muted: nextMuted });
  };

  const pickWav = async (target: "5h" | "weekly") => {
    const path = await api.pickWavFile();
    if (!path) return;
    if (target === "5h") {
      await updateSettings({ sound5hPath: path });
    } else {
      await updateSettings({ soundWeeklyPath: path });
    }
  };

  return (
    <div className="popover-backdrop" onClick={() => setShow(false)}>
      <div
        className="alerts-popover"
        onClick={(e) => e.stopPropagation()}
        role="dialog"
        aria-label="Sounds & Background Settings"
      >
        <div className="popover-head">
          <span>Alerts, Audio & Tray</span>
          <div className="popover-head-right">
            {version && <span className="version-tag mono">v{version}</span>}
            <button
              type="button"
              className="modal-close-btn"
              onClick={() => setShow(false)}
              aria-label="Close alerts popover"
            >
              <X size={14} />
            </button>
          </div>
        </div>

        <div className="popover-section">
          <div className="volume-row">
            <button
              type="button"
              className="mute-btn"
              onClick={() => void updateSettings({ muted: !settings.muted })}
              title={settings.muted ? "Unmute reset sounds" : "Mute all reset sounds"}
            >
              {settings.muted ? <VolumeX size={15} /> : <Volume2 size={15} />}
              <span>{settings.muted ? "Muted" : `${draftVolume}%`}</span>
            </button>
            <input
              type="range"
              min={0}
              max={100}
              value={draftVolume}
              onChange={(e) => setDraftVolume(Number(e.target.value))}
              onPointerUp={(e) => commitVolume(Number((e.target as HTMLInputElement).value))}
              onKeyUp={(e) => commitVolume(Number((e.target as HTMLInputElement).value))}
              onBlur={(e) => commitVolume(Number(e.target.value))}
              aria-label="Alert volume"
            />
          </div>

          <div className="sound-cue-row">
            <div className="sound-cue-info">
              <span className="cue-title">5-Hour Cue</span>
              <span className="cue-sub">
                {settings.sound5hPath ? settings.sound5hPath.split(/[\\/]/).pop() : "Built-in Pulse Chime"}
              </span>
            </div>
            <div className="cue-actions">
              <button
                type="button"
                className="mini-btn"
                onClick={() => void testSound("five_hour")}
                title="Preview 5-hour reset sound"
              >
                <Play size={11} />
                <span>Test</span>
              </button>
              <button
                type="button"
                className="mini-btn"
                onClick={() => void pickWav("5h")}
                title="Choose custom .wav file"
              >
                <FolderOpen size={11} />
              </button>
              {settings.sound5hPath && (
                <button
                  type="button"
                  className="mini-btn"
                  onClick={() => void updateSettings({ sound5hPath: null })}
                  title="Reset to built-in Pulse Chime"
                >
                  <RotateCcw size={11} />
                </button>
              )}
            </div>
          </div>

          <div className="sound-cue-row">
            <div className="sound-cue-info">
              <span className="cue-title">Weekly Cue</span>
              <span className="cue-sub">
                {settings.soundWeeklyPath
                  ? settings.soundWeeklyPath.split(/[\\/]/).pop()
                  : "Built-in Grand Bell"}
              </span>
            </div>
            <div className="cue-actions">
              <button
                type="button"
                className="mini-btn"
                onClick={() => void testSound("weekly")}
                title="Preview weekly reset sound"
              >
                <Play size={11} />
                <span>Test</span>
              </button>
              <button
                type="button"
                className="mini-btn"
                onClick={() => void pickWav("weekly")}
                title="Choose custom .wav file"
              >
                <FolderOpen size={11} />
              </button>
              {settings.soundWeeklyPath && (
                <button
                  type="button"
                  className="mini-btn"
                  onClick={() => void updateSettings({ soundWeeklyPath: null })}
                  title="Reset to built-in Grand Bell"
                >
                  <RotateCcw size={11} />
                </button>
              )}
            </div>
          </div>
        </div>

        <div className="popover-section toggles-section">
          <label className="toggle-row">
            <span>Pause during fullscreen apps</span>
            <input
              type="checkbox"
              checked={settings.pauseOnFullscreen}
              onChange={(e) => void updateSettings({ pauseOnFullscreen: e.target.checked })}
            />
          </label>
          <label className="toggle-row">
            <span>Windows toast notifications</span>
            <input
              type="checkbox"
              checked={settings.toastEnabled}
              onChange={(e) => void updateSettings({ toastEnabled: e.target.checked })}
            />
          </label>
          <label className="toggle-row">
            <span>Hibernate to tray on close</span>
            <input
              type="checkbox"
              checked={settings.closeToTray}
              onChange={(e) => void updateSettings({ closeToTray: e.target.checked })}
            />
          </label>
          <label className="toggle-row">
            <span>Start with Windows (minimized)</span>
            <input
              type="checkbox"
              checked={settings.startWithWindows}
              onChange={(e) => void updateSettings({ startWithWindows: e.target.checked })}
            />
          </label>
        </div>

        <div className="popover-section">
          <div className="section-label">Recent Resets</div>
          {resetEvents.length === 0 ? (
            <div className="empty-events">No reset bells triggered yet.</div>
          ) : (
            <ul className="events-list">
              {resetEvents.map((ev) => (
                <li key={ev.id}>
                  <span
                    className="ev-dot"
                    style={{ backgroundColor: PROVIDER_META[ev.provider].accent }}
                  />
                  <span className="ev-name">{ev.accountLabel}</span>
                  <span className="ev-kind">{ev.windowKind === "5h" ? "5H" : "WK"}</span>
                  <span className="ev-time mono">{formatRelativeAge(ev.firedAt, nowUnix)}</span>
                </li>
              ))}
            </ul>
          )}
        </div>

        <div className="popover-footer">
          <button type="button" className="quit-btn" onClick={() => void api.quitApp()}>
            <Power size={13} />
            <span>Quit AI MinMax</span>
          </button>
        </div>
      </div>
    </div>
  );
}

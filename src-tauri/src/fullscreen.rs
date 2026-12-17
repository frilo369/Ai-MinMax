use crate::state::{AppState, SchedulerSignal};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tauri::{AppHandle, Manager};

#[derive(Default)]
pub struct Fullscreen {
    enabled: AtomicBool,
    paused: AtomicBool,
}

impl Fullscreen {
    pub fn enable(&self, enabled: bool) {
        self.enabled.store(enabled, Ordering::Relaxed);
        if !enabled {
            self.paused.store(false, Ordering::Relaxed);
        }
    }

    pub fn paused(&self) -> bool {
        self.paused.load(Ordering::Relaxed)
    }

    fn sample(&self, detect: impl FnOnce() -> bool) -> bool {
        let pause = self.enabled.load(Ordering::Relaxed) && detect();
        self.paused.swap(pause, Ordering::Relaxed) != pause
    }
}

pub fn monitor(app: AppHandle) {
    let state = app.state::<AppState>();
    state.fullscreen.sample(foreground_fullscreen);
    tauri::async_runtime::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(1)).await;
            let state = app.state::<AppState>();
            if state.fullscreen.sample(foreground_fullscreen) {
                state.signal(SchedulerSignal::Reschedule);
            }
        }
    });
}

#[cfg(not(windows))]
fn foreground_fullscreen() -> bool {
    false
}

#[cfg(windows)]
fn covers_screen(
    window: windows::Win32::Foundation::RECT,
    screen: windows::Win32::Foundation::RECT,
) -> bool {
    window.left <= screen.left
        && window.top <= screen.top
        && window.right >= screen.right
        && window.bottom >= screen.bottom
}

#[cfg(windows)]
fn foreground_fullscreen() -> bool {
    use windows::Win32::Foundation::RECT;
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONULL,
    };
    use windows::Win32::UI::WindowsAndMessaging::*;

    // Query only the foreground window. No hooks, process handles or screen capture.
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.0.is_null()
            || hwnd == GetShellWindow()
            || hwnd == GetDesktopWindow()
            || IsIconic(hwnd).as_bool()
            || !IsWindowVisible(hwnd).as_bool()
        {
            return false;
        }
        let mut pid = 0;
        if GetWindowThreadProcessId(hwnd, Some(&mut pid)) == 0 || pid == std::process::id() {
            return false;
        }
        let mut class = [0u16; 64];
        let len = GetClassNameW(hwnd, &mut class) as usize;
        if matches!(
            String::from_utf16_lossy(&class[..len]).as_str(),
            "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"
        ) {
            return false;
        }
        // An ordinary maximized window can overhang the monitor with hidden borders.
        let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
        if IsZoomed(hwnd).as_bool() && style & WS_CAPTION.0 == WS_CAPTION.0 {
            return false;
        }
        let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONULL);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let mut rect = RECT::default();
        GetWindowRect(hwnd, &mut rect).is_ok()
            && GetMonitorInfoW(monitor, &mut info).as_bool()
            && covers_screen(rect, info.rcMonitor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_transition_on_focus_change_or_disable() {
        let gate = Fullscreen::default();
        assert!(!gate.sample(|| panic!("disabled")));
        gate.enable(true);
        assert!(gate.sample(|| true));
        assert!(gate.paused());
        assert!(!gate.sample(|| true));
        assert!(gate.sample(|| false));
        assert!(!gate.paused());
        assert!(gate.sample(|| true));
        gate.enable(false);
        assert!(!gate.paused());
        assert!(!gate.sample(|| true));
        assert!(!gate.paused());
    }

    #[cfg(windows)]
    #[test]
    fn borderless_secondary_monitor_and_taskbar() {
        use windows::Win32::Foundation::RECT;
        let screen = RECT {
            left: -1920,
            top: 0,
            right: 0,
            bottom: 1080,
        };
        assert!(covers_screen(screen, screen));
        assert!(!covers_screen(
            RECT {
                bottom: 1040,
                ..screen
            },
            screen
        ));
        assert!(!covers_screen(
            RECT {
                left: -1800,
                ..screen
            },
            screen
        ));
    }
}

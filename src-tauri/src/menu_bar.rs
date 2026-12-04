use block2::RcBlock;
use objc2_app_kit::NSEventTrackingRunLoopMode;
use objc2_foundation::{NSRunLoop, NSRunLoopCommonModes, NSTimer};
use std::{ptr::NonNull, sync::Mutex};
use tauri::{
    image::Image,
    menu::{Menu, MenuItem},
    tray::{TrayIcon, TrayIconBuilder},
    AppHandle, Emitter, Manager, Wry,
};

use crate::{Result, Workspace, INTERRUPTED};

const OPEN: &str = "menu-bar-open";
const RECORD: &str = "menu-bar-record";

#[derive(Default)]
pub struct MenuBar(Mutex<State>);

#[derive(Default)]
struct State {
    visible: bool,
    controls: Option<Controls>,
}

struct Controls {
    icon: TrayIcon,
    record: MenuItem<Wry>,
    status: (&'static str, u64),
}

impl MenuBar {
    pub fn visible(&self) -> bool {
        self.0.lock().is_ok_and(|state| state.visible)
    }

    pub fn set_visible(&self, app: &AppHandle, visible: bool) -> Result<()> {
        let mut state = self.0.lock().map_err(|_| INTERRUPTED)?;
        if state.visible == visible {
            return Ok(());
        }
        if let Some(controls) = &state.controls {
            controls.icon.set_visible(visible)?;
        } else {
            let status = recording_status(app).unwrap_or(("idle", 0));
            state.controls = Some(Controls::new(app, status)?);
        }
        state.visible = visible;
        Ok(())
    }

    fn update(&self, app: &AppHandle) {
        let Ok(mut state) = self.0.try_lock() else {
            return;
        };
        if !state.visible {
            return;
        }
        if let (Some(controls), Some(status)) = (&mut state.controls, recording_status(app)) {
            if controls.status != status && controls.record.set_text(record_label(status)).is_ok() {
                controls.status = status;
            }
        }
    }
}

impl Controls {
    fn new(app: &AppHandle, status: (&'static str, u64)) -> Result<Self> {
        let open = MenuItem::with_id(app, OPEN, "Sotes 열기", true, None::<&str>)?;
        let record = MenuItem::with_id(app, RECORD, record_label(status), true, None::<&str>)?;
        let menu = Menu::with_items(app, &[&open, &record])?;
        let icon = TrayIconBuilder::new()
            .icon(Image::new(include_bytes!("../icons/menu-bar.rgba"), 36, 36))
            .icon_as_template(true)
            .tooltip("Sotes")
            .menu(&menu)
            .build(app)?;
        Ok(Self {
            icon,
            record,
            status,
        })
    }
}

fn recording_status(app: &AppHandle) -> Option<(&'static str, u64)> {
    app.state::<Workspace>()
        .recorder
        .try_lock()
        .ok()
        .map(|r| r.status())
}

fn record_label((status, elapsed): (&str, u64)) -> String {
    match status {
        "recording" => {
            let (hours, minutes, seconds) = (elapsed / 3600, elapsed / 60 % 60, elapsed % 60);
            let time = if hours > 0 {
                format!("{hours:02}:{minutes:02}:{seconds:02}")
            } else {
                format!("{minutes:02}:{seconds:02}")
            };
            format!("녹음 중 · {time} · 녹음 종료")
        }
        "saved" => "녹음 저장 재시도".into(),
        _ => "녹음 시작".into(),
    }
}

pub fn handle_menu(app: &AppHandle, id: &str) {
    match id {
        OPEN => show_window(app),
        RECORD => {
            let menu_bar = app.state::<MenuBar>();
            let status = menu_bar.0.lock().ok().and_then(|state| {
                state
                    .controls
                    .as_ref()
                    .filter(|_| state.visible)
                    .map(|c| c.status.0)
            });
            if let Some(status) = status {
                let _ = app.emit_to("main", "menu-bar-recording", status);
            }
        }
        _ => {}
    }
}

pub fn show_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

pub fn start_timer(app: AppHandle) {
    let block = RcBlock::new(move |_: NonNull<NSTimer>| app.state::<MenuBar>().update(&app));
    let run_loop = NSRunLoop::mainRunLoop();
    // Menu tracking uses a separate AppKit run loop mode.
    unsafe {
        let timer = NSTimer::timerWithTimeInterval_repeats_block(0.25, true, &block);
        run_loop.addTimer_forMode(&timer, NSRunLoopCommonModes);
        run_loop.addTimer_forMode(&timer, NSEventTrackingRunLoopMode);
    }
}

#[cfg(test)]
mod tests {
    use super::record_label;

    #[test]
    fn recording_menu_label_tracks_status_and_duration() {
        assert_eq!(record_label(("idle", 0)), "녹음 시작");
        assert_eq!(
            record_label(("recording", 65)),
            "녹음 중 · 01:05 · 녹음 종료"
        );
        assert_eq!(
            record_label(("recording", 3665)),
            "녹음 중 · 01:01:05 · 녹음 종료"
        );
        assert_eq!(record_label(("saved", 65)), "녹음 저장 재시도");
    }
}

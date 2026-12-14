//! Passive cursor proximity and transcript display. Never inspect page titles or contents.
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter as _, Manager as _, PhysicalPosition};
use windows::Win32::{
    Foundation::{POINT, RECT},
    UI::WindowsAndMessaging::{GetClassNameW, GetCursorPos, GetForegroundWindow, GetWindowRect},
};

#[derive(serde::Serialize, Copy, Clone, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct Pointer {
    zone: &'static str,
    covered: bool,
}

fn obscures_tabs(left: i32, top: i32, right: i32, tab_height: i32) -> bool {
    let mut bounds = RECT::default();
    let mut class = [0_u16; 96];
    // SAFETY: Passive queries only. Windows checks the borrowed foreground handle.
    // The rect and class buffers are writable and live until both calls return.
    let length = unsafe {
        let window = GetForegroundWindow();
        if window.is_invalid() || GetWindowRect(window, &raw mut bounds).is_err() {
            return false;
        }
        GetClassNameW(window, &mut class)
    };
    if bounds.right <= left
        || bounds.left >= right
        || bounds.top > top.saturating_add(tab_height)
        || bounds.top.saturating_add(tab_height) < top
    {
        return false;
    }
    let Some(name) = usize::try_from(length)
        .ok()
        .and_then(|len| class.get(..len))
    else {
        return false;
    };
    matches!(
        String::from_utf16_lossy(name).as_str(),
        "Chrome_WidgetWin_1"
            | "MozillaWindowClass"
            | "ApplicationFrameWindow"
            | "CASCADIA_HOSTING_WINDOW_CLASS"
    )
}

fn pointer(app: &AppHandle) -> Option<Pointer> {
    let island = app.get_webview_window("island")?;
    let position = island.outer_position().ok()?;
    let width = i32::try_from(island.outer_size().ok()?.width).ok()?;
    let dpi = island.scale_factor().ok()?;
    let mut cursor = POINT::default();
    // SAFETY: The OS writes one point to a valid local on success.
    unsafe { GetCursorPos(&raw mut cursor) }.ok()?;
    let center = position.x.saturating_add(width / 2);
    let x = f64::from(cursor.x.abs_diff(center)) / dpi;
    let y = f64::from(cursor.y.saturating_sub(position.y)) / dpi;
    let radius = (width / 2).min(130);
    Some(Pointer {
        zone: if x < 65.0 && (0.0..=3.0).contains(&y) {
            "edge"
        } else if x < 78.0 && (0.0..=40.0).contains(&y) {
            "near"
        } else if x < 425.0 && (0.0..=63.0).contains(&y) {
            "over"
        } else {
            "far"
        },
        covered: obscures_tabs(
            center.saturating_sub(radius),
            position.y,
            center.saturating_add(radius),
            52,
        ),
    })
}

pub(super) struct Observer {
    last: Option<Pointer>,
    next: Instant,
    heartbeat: Instant,
}

impl Observer {
    pub(super) fn new() -> Self {
        Self {
            last: None,
            next: Instant::now(),
            heartbeat: Instant::now(),
        }
    }

    pub(super) fn sample(&mut self, app: &AppHandle) {
        let now = Instant::now();
        if now < self.next {
            return;
        }
        self.next = now + Duration::from_millis(80);
        let Some(point) = pointer(app) else {
            return;
        };
        if self.last != Some(point) || now >= self.heartbeat {
            self.last = Some(point);
            self.heartbeat = now + Duration::from_secs(1);
            let _ = app.emit_to("island", "voice:proximity", point);
        }
    }
}

/// Remove transient text as well as hiding its window. Never touch saved notes.
pub(super) fn dismiss_reply(app: &AppHandle) {
    let _ = app.emit_to("island", "voice:reply", "");
    if let Some(panel) = app.get_webview_window("transcript") {
        let _ = panel.emit_to("transcript", "voice:transcript", "");
        let _ = panel.hide();
    }
}

pub(super) fn transcript(app: &AppHandle, body: &str) -> Result<(), tauri::Error> {
    let (Some(island), Some(panel)) = (
        app.get_webview_window("island"),
        app.get_webview_window("transcript"),
    ) else {
        return Ok(());
    };
    let Some(monitor) = island.current_monitor()? else {
        return Ok(());
    };
    let area = monitor.work_area();
    let size = panel.outer_size()?;
    let x = area
        .position
        .x
        .saturating_add_unsigned(area.size.width.saturating_sub(size.width + 22));
    let y = area
        .position
        .y
        .saturating_add_unsigned(area.size.height.saturating_sub(size.height).min(86));
    panel.set_position(PhysicalPosition::new(x, y))?;
    panel.set_ignore_cursor_events(true)?;
    panel.emit_to("transcript", "voice:transcript", body)?;
    panel.show()
}

//! Passive cursor proximity and transcript display. Never inspect page titles or contents.
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter as _, Manager as _, PhysicalPosition};
use windows::Win32::{
    Foundation::POINT,
    UI::WindowsAndMessaging::{
        GA_ROOT, GetAncestor, GetCursorPos, GetWindowThreadProcessId, WindowFromPoint,
    },
};

#[derive(serde::Serialize, Copy, Clone, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct Pointer {
    zone: &'static str,
    covered: bool,
}

static MONITOR: AtomicUsize = AtomicUsize::new(0);
static AVOID: AtomicBool = AtomicBool::new(true);

#[tauri::command]
#[expect(
    clippy::needless_pass_by_value,
    reason = "Tauri injects an owned window"
)]
pub fn island_display(
    window: tauri::WebviewWindow,
    screen: usize,
    avoid: bool,
) -> Result<(), &'static str> {
    if window.label() != "island" || screen > 64 {
        return Err("Layar tidak tersedia.");
    }
    MONITOR.store(screen, Ordering::Relaxed);
    AVOID.store(avoid, Ordering::Relaxed);
    Ok(())
}

fn pointer(
    app: &AppHandle,
    tabs: &mut super::tabs::Tabs,
    monitor: &tauri::Monitor,
) -> Option<Pointer> {
    let island = app.get_webview_window("island")?;
    let position = island.outer_position().ok()?;
    let width = i32::try_from(island.outer_size().ok()?.width).ok()?;
    let dpi = monitor.scale_factor();
    let mut cursor = POINT::default();
    // SAFETY: The OS writes one point to a valid local on success.
    unsafe { GetCursorPos(&raw mut cursor) }.ok()?;
    let work = monitor.work_area();
    let center = work.position.x.saturating_add_unsigned(work.size.width / 2);
    let x = f64::from(cursor.x.abs_diff(center)) / dpi;
    let y = f64::from(cursor.y.saturating_sub(work.position.y)) / dpi;
    let radius = tauri::LogicalSize::new(60., 46.).to_physical::<i32>(dpi);
    let offset = if AVOID.load(Ordering::Relaxed) {
        tabs.sample(center, work.position.y, radius.width, radius.height)
    } else {
        0
    };
    let target = PhysicalPosition::new(
        center.saturating_sub(width / 2),
        work.position.y.saturating_add(offset),
    );
    if position != target {
        island.set_position(target).ok()?;
        if let Some(panel) = app
            .get_webview_window("settings")
            .filter(|p| p.is_visible().unwrap_or(false))
        {
            let _ = crate::commands::anchor_panel(app, &panel);
        }
    }
    let bottom = f64::from(offset) / dpi;
    Some(Pointer {
        zone: if x <= 112.0 && (0.0..=6.0).contains(&y) {
            "edge"
        } else if x <= 112.0 && (bottom..=bottom + 56.0).contains(&y) {
            "near"
        } else if x <= 170.0 && (0.0..=bottom + 80.0).contains(&y) {
            "over"
        } else {
            "far"
        },
        covered: offset > 0,
    })
}

// Only on a new press. The transparent part of the overlay belongs to
// whichever window actually receives the click, even on a second monitor.
pub(super) fn outside_app() -> bool {
    let mut cursor = POINT::default();
    let mut pid = 0;
    // SAFETY: Passive queries on a borrowed HWND. Both output buffers live
    // through the calls. Unknown hit targets leave the current UI untouched.
    unsafe {
        if GetCursorPos(&raw mut cursor).is_err() {
            return false;
        }
        let root = GetAncestor(WindowFromPoint(cursor), GA_ROOT);
        !root.is_invalid()
            && GetWindowThreadProcessId(root, Some(&raw mut pid)) != 0
            && pid != std::process::id()
    }
}

pub(super) struct Observer {
    contacts: crate::platform::windows::poc::contact::Tracker,
    monitors: Vec<tauri::Monitor>,
    tabs: super::tabs::Tabs,
    last: Option<Pointer>,
    next: Instant,
    heartbeat: Instant,
    origin: Option<PhysicalPosition<i32>>,
    transfer: Option<Instant>,
}

impl Observer {
    pub(super) fn new() -> Self {
        Self {
            contacts: crate::platform::windows::poc::contact::Tracker::default(),
            monitors: Vec::new(),
            tabs: super::tabs::Tabs::new(),
            last: None,
            next: Instant::now(),
            heartbeat: Instant::now(),
            origin: None,
            transfer: None,
        }
    }

    pub(super) fn sample(&mut self, app: &AppHandle) {
        let now = Instant::now();
        if self.transfer.is_none() {
            self.contacts.sample(app, now);
        }
        if now < self.next {
            return;
        }
        self.next = now + Duration::from_millis(80);
        if self.monitors.is_empty() || now >= self.heartbeat {
            self.monitors = app.available_monitors().unwrap_or_default();
            if app.get_webview_window("settings").is_some() {
                let _ = app.emit_to("settings", "screen:count", self.monitors.len());
            }
        }
        let Some(monitor) = MONITOR
            .load(Ordering::Relaxed)
            .checked_sub(1)
            .and_then(|i| self.monitors.get(i))
            .or_else(|| {
                let cursor = app.cursor_position().ok()?;
                self.monitors.iter().find(|m| {
                    let p = m.position();
                    let (x, y) = (cursor.x - f64::from(p.x), cursor.y - f64::from(p.y));
                    (0.0..f64::from(m.size().width)).contains(&x)
                        && (0.0..f64::from(m.size().height)).contains(&y)
                })
            })
        else {
            return;
        };
        // Move the host only while its contents are above the top edge.
        // Re-evaluate the destination on each tick, including quick reversals.
        let destination = *monitor.position();
        if self.origin.is_some_and(|p| p != destination) {
            let due = self.transfer.get_or_insert_with(|| {
                let _ = app.emit_to("island", "island:transfer", true);
                now + Duration::from_millis(225)
            });
            if now < *due {
                return;
            }
        }
        let Some(mut point) = pointer(app, &mut self.tabs, monitor) else {
            if self.transfer.take().is_some() {
                let _ = app.emit_to("island", "island:transfer", false);
            }
            return;
        };
        self.origin = Some(destination);
        if self.transfer.take().is_some() {
            // A cross-DPI move changes outer_size after the initial placement.
            if let Some(corrected) = pointer(app, &mut self.tabs, monitor) {
                point = corrected;
            }
            let _ = app.emit_to("island", "island:transfer", false);
            self.last = None;
        }
        if self.last != Some(point) || now >= self.heartbeat {
            // Restore the host's configured z-order without stealing focus.
            if let Some(bar) = app
                .get_webview_window("island")
                .filter(|bar| matches!(bar.is_always_on_top(), Ok(false)))
            {
                let _ = bar.set_always_on_top(true);
            }
            self.last = Some(point);
            self.heartbeat = now + Duration::from_secs(1);
            let _ = app.emit_to("island", "voice:proximity", point);
        }
    }
}

/// Remove transient text as well as hiding its window. Never touch saved notes.
pub(super) fn dismiss_reply(app: &AppHandle) {
    let _ = app.emit_to("island", "voice:reply", "");
    close_transcript(app);
}

pub(super) fn close_transcript(app: &AppHandle) {
    if let Some(panel) = app.get_webview_window("transcript") {
        let _ = panel.emit_to("transcript", "voice:transcript", "");
    }
}

pub(super) fn transcript(app: &AppHandle, body: &str) -> Result<(), tauri::Error> {
    transcript_if(app, body, || true)
}

pub(super) fn transcript_if(
    app: &AppHandle,
    body: &str,
    valid: impl Fn() -> bool,
) -> Result<(), tauri::Error> {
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
    let place = || -> Result<(), tauri::Error> {
        let size = panel.outer_size()?;
        let x = area.position.x.saturating_add_unsigned(
            area.size
                .width
                .saturating_sub(size.width.saturating_add(22)),
        );
        let y = area
            .position
            .y
            .saturating_add_unsigned(area.size.height.saturating_sub(size.height).min(86));
        panel.set_position(PhysicalPosition::new(x, y))
    };
    place()?;
    // The first move can change the WebView's DPI. Fit and align again.
    let size = tauri::LogicalSize::new(390., 460.).to_physical::<u32>(monitor.scale_factor());
    panel.set_size(tauri::PhysicalSize::new(
        size.width.min(area.size.width.saturating_sub(30).max(1)),
        size.height.min(area.size.height.saturating_sub(16).max(1)),
    ))?;
    place()?;
    panel.set_ignore_cursor_events(false)?;
    if !valid() {
        return Ok(());
    }
    panel.emit_to("transcript", "voice:transcript", body)?;
    if valid() {
        panel.show()?;
    }
    if !valid() {
        dismiss_reply(app);
    }
    Ok(())
}

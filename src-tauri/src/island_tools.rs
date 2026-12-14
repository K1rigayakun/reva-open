//! Narrow desktop surface commands. Webviews never submit filesystem paths.
use crate::{
    app::AppCore, commands::Surface, error::ErrorCode as _, policy::leases::Cleanup,
    registry::DispatchFeatureRequest,
};
use serde_json::Value;
use std::{
    io::Write,
    os::windows::process::CommandExt,
    path::Path,
    process::{Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};
use tauri::{AppHandle, Emitter as _, Manager as _, WebviewWindow};
static SERIAL: AtomicU64 = AtomicU64::new(1);
static NOTES: Mutex<()> = Mutex::new(());
static PROMPT: Mutex<Option<String>> = Mutex::new(None);
const CLOSED: &str = "Operasi dibatalkan.";
const FAIL: &str = "Alat lokal belum tersedia.";
fn access(
    core: &AppCore,
    id: u32,
    verb: &str,
) -> Result<crate::registry::AuthorizedAction, &'static str> {
    core.authorize_feature(DispatchFeatureRequest {
        feature_id: id,
        action: verb.into(),
        payload: None,
        request_id: format!("surface-{}", SERIAL.fetch_add(1, Ordering::Relaxed)),
    })
    .map_err(|e| e.code())
}
pub fn spoken(app: &AppHandle, text: &str) -> bool {
    let t = text.to_lowercase();
    if ![
        "dokumen",
        "file ",
        "berkas",
        "excel",
        "grafik",
        "diagram",
        "pdf",
        "transkrip rapat",
        "transkripsikan rapat",
        "transkripsikan rekaman",
        "salin rekaman",
        "transkrip rekaman",
        "jadwal besok",
        "kalender",
        "jadwal hari ini",
        "jadwal lusa",
        "agenda hari ini",
        "jadwal untuk besok",
        "lihat catatan",
        "tampilkan catatan",
        "jadikan spreadsheet",
        "ringkasan dokumen",
        "ubah jadi tabel",
        "agenda besok",
        "buat catatan",
        "tulis catatan",
        "tambah catatan",
        "jadi tabel",
        "ringkas saja",
        "rangkum saja",
        "tampilkan isinya",
        "buka catatan",
        "catatan tempel",
        "buka notes",
        "catatan cepat",
        "buka nota",
        "tampilkan tabel",
        "jadikan tabel",
        "ringkas yang tadi",
        "ringkas ini",
        "rangkum ini",
        "visualisasikan",
        "pie chart",
    ]
    .iter()
    .any(|s| t.contains(s))
    {
        return false;
    }
    if let Ok(mut slot) = PROMPT.lock() {
        *slot = Some(text.to_owned());
    }
    if app
        .emit_to("island", "assistant:request", Surface::Tool)
        .is_err()
    {
        if let Ok(mut slot) = PROMPT.lock() {
            *slot = None;
        }
        let _ = app.emit_to("island", "voice:state", "Alat belum tersedia.");
    }
    true
}
fn run(window: &WebviewWindow, request: &Value) -> Result<Value, String> {
    let op = request.get("op").and_then(Value::as_str).ok_or(CLOSED)?;
    let focus = window.label() == "settings" || (window.label() == "island" && op == "list");
    let id = request
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let own_paper =
        window.label() == format!("paper-{id}") && matches!(op, "list" | "save" | "txt" | "md");
    if !(focus || own_paper) {
        return Err(CLOSED.into());
    }
    if op == "take" {
        let text = PROMPT.lock().map_err(|_| CLOSED)?.take();
        return Ok(serde_json::json!(text));
    }
    let (feature, verb) = match op {
        "list" => (236, "open"),
        "save" => (236, "save"),
        "choose" => (32, "open"),
        "txt" | "md" | "xlsx" => (32, "save"),
        _ => return Err(CLOSED.into()),
    };
    let input = serde_json::to_vec(request).map_err(|_| FAIL)?;
    if input.len() > 600_000 {
        return Err("Data terlalu besar.".into());
    }
    let note_guard = if matches!(op, "list" | "save") {
        Some(NOTES.lock().map_err(|_| CLOSED)?)
    } else {
        None
    };
    let core = window.state::<AppCore>();
    if !focus {
        access(&core, 211, "open")?;
    }
    let auth = access(&core, feature, verb)?;
    let value = execute_tool(&core, &auth, &input)?;
    drop(note_guard);
    if op == "save" {
        let _ = window.emit_to("island", "notes:changed", ());
        let _ = window.emit_to("settings", "notes:changed", ());
        let _ = window.emit_to(format!("paper-{id}"), "notes:changed", ());
    }
    Ok(value)
}

fn execute_tool(
    core: &AppCore,
    auth: &crate::registry::AuthorizedAction,
    input: &[u8],
) -> Result<Value, String> {
    let bin = option_env!("REVA_PYTHON")
        .map(Path::new)
        .filter(|p| p.is_absolute() && p.is_file())
        .ok_or(FAIL)?;
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("voice/island_tools.py");
    let child = Arc::new(Mutex::new(None::<std::process::Child>));
    let stop = child.clone();
    let permit = core
        .acquire(auth, move || {
            if let Ok(mut slot) = stop.lock() {
                if let Some(proc) = slot.as_mut() {
                    let _ = proc.kill();
                    return if proc.wait().is_ok() {
                        Cleanup::Confirmed
                    } else {
                        Cleanup::Pending
                    };
                }
                return Cleanup::Confirmed;
            }
            Cleanup::Pending
        })
        .map_err(|e| e.code())?;
    let signal = permit.stop_signal();
    let mut pipes = None;
    let lease = permit
        .start(|| {
            let mut slot = child.lock().map_err(|_| CLOSED.to_owned())?;
            if !signal.admit() {
                return Err(CLOSED.to_owned());
            }
            let proc = slot.insert(
                Command::new(bin)
                    .args(["-I", "-B", "-X", "utf8"])
                    .arg(script)
                    .creation_flags(0x0800_0000)
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .spawn()
                    .map_err(|_| FAIL.to_owned())?,
            );
            pipes = Some((
                proc.stdin.take().ok_or(FAIL)?,
                proc.stdout.take().ok_or(FAIL)?,
            ));
            drop(slot);
            Ok(())
        })
        .map_err(|_| FAIL)?;
    let result = (|| -> Result<Value, String> {
        let (mut stdin, stdout) = pipes.ok_or(FAIL)?;
        stdin.write_all(input).map_err(|_| FAIL)?;
        drop(stdin);
        let response: Value = serde_json::from_reader(stdout).map_err(|_| FAIL)?;
        if signal.is_set() {
            return Err(CLOSED.into());
        }
        if let Some(msg) = response.get("error").and_then(Value::as_str) {
            return Err(msg.into());
        }
        response.get("value").cloned().ok_or_else(|| FAIL.into())
    })();
    if let Ok(mut slot) = child.lock() {
        if let Some(mut proc) = slot.take() {
            if result.is_err() {
                let _ = proc.kill();
            }
            let _ = proc.wait();
        }
    }
    core.release(lease, Cleanup::Confirmed);
    result
}
#[tauri::command]
pub async fn island_tool(window: WebviewWindow, request: Value) -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(move || run(&window, &request))
        .await
        .map_err(|_| FAIL.to_owned())?
}
#[tauri::command]
#[expect(
    clippy::needless_pass_by_value,
    reason = "Tauri injects an owned WebviewWindow"
)]
pub fn island_tint(window: WebviewWindow) -> Result<[u8; 3], String> {
    use windows::Win32::Graphics::Gdi::{GetDC, GetPixel, ReleaseDC};
    if window.label() != "island" || !window.is_visible().unwrap_or(false) {
        return Err(CLOSED.into());
    }
    let core = window.state::<AppCore>();
    let auth = access(&core, 219, "calculate")?;
    let origin = window.inner_position().map_err(|_| FAIL)?;
    let size = window.inner_size().map_err(|_| FAIL)?;
    let mid = origin.x.saturating_add_unsigned(size.width / 2);
    let y = origin.y.saturating_add_unsigned(size.height / 10);
    let offset = i32::try_from(size.width / 4).map_err(|_| FAIL)?;
    let permit = core
        .acquire(&auth, || Cleanup::Confirmed)
        .map_err(|e| e.code())?;
    let signal = permit.stop_signal();
    let mut totals = [0u32; 3];
    let mut count = 0;
    let lease = permit
        .start(|| {
            if !signal.admit() {
                return Err(CLOSED.to_owned());
            }
            // SAFETY: Borrow a screen DC on this thread and release it on the same
            // thread. No bitmap is allocated. Only a darkened aggregate leaves Rust.
            unsafe {
                let dc = GetDC(None);
                if dc.is_invalid() {
                    return Err(FAIL.to_owned());
                }
                for dx in [-offset, offset] {
                    for dy in [-8, 8] {
                        if signal.is_set() {
                            break;
                        }
                        let color = GetPixel(dc, mid.saturating_add(dx), y.saturating_add(dy)).0;
                        if color != u32::MAX {
                            for (a, c) in totals.iter_mut().zip(color.to_le_bytes()) {
                                *a += u32::from(c);
                            }
                            count += 1;
                        }
                    }
                }
                let _ = ReleaseDC(None, dc);
            }
            Ok(())
        })
        .map_err(|_| FAIL)?;
    let allowed = !signal.is_set() && count > 0;
    core.release(lease, Cleanup::Confirmed);
    if !allowed {
        return Err(CLOSED.into());
    }
    Ok(totals.map(|n| u8::try_from(16 + n / (count * 3)).unwrap_or(32)))
}

#[tauri::command]
pub async fn island_days(window: WebviewWindow) -> Result<Value, String> {
    if window.label() != "island" {
        return Err(CLOSED.into());
    }
    tauri::async_runtime::spawn_blocking(move || {
        let values = run(&window, &serde_json::json!({"op":"list"}))?;
        let records = values
            .as_array()
            .ok_or(CLOSED)?
            .iter()
            .filter_map(|row| {
                let day = row.get("day")?.as_str()?;
                if day.is_empty() {
                    return None;
                }
                let title = row
                    .get("text")?
                    .as_str()?
                    .lines()
                    .next()?
                    .chars()
                    .take(50)
                    .collect::<String>();
                Some(serde_json::json!({"id":row.get("id")?,"day":day,"text":title}))
            })
            .collect::<Vec<_>>();
        Ok(Value::Array(records))
    })
    .await
    .map_err(|_| FAIL.to_owned())?
}

#[tauri::command]
pub async fn note_window(
    window: WebviewWindow,
    id: String,
    action: String,
    position: Option<[i32; 2]>,
) -> Result<(), String> {
    if id.len() != 36 || !id.bytes().all(|x| x.is_ascii_hexdigit() || x == b'-') {
        return Err(CLOSED.into());
    }
    let label = format!("paper-{id}");
    if window.label() == label {
        return match action.as_str() {
            "close" => window.close().map_err(|_| CLOSED.into()),
            "locate" => {
                let pos = window.outer_position().map_err(|_| CLOSED)?;
                window
                    .emit_to(&label, "paper:place", pos)
                    .map_err(|_| CLOSED.into())
            }
            "drag" => window.start_dragging().map_err(|_| CLOSED.into()),
            _ => Err(CLOSED.into()),
        };
    }
    if window.label() != "settings" || !matches!(action.as_str(), "open" | "restore") {
        return Err(CLOSED.into());
    }
    access(&window.state::<AppCore>(), 211, "open")?;
    access(&window.state::<AppCore>(), 236, "open")?;
    let app = window.app_handle();
    if let Some(open) = app.get_webview_window(&label) {
        return open.set_always_on_bottom(true).map_err(|_| CLOSED.into());
    }
    if app
        .webview_windows()
        .keys()
        .filter(|s| s.starts_with("paper-"))
        .count()
        >= 12
    {
        return Err("Lipat salah satu catatan dulu.".into());
    }
    let paper =
        tauri::WebviewWindowBuilder::new(app, label, tauri::WebviewUrl::App("index.html".into()))
            .title("REVA · Catatan")
            .inner_size(320., 300.)
            .decorations(false)
            .transparent(true)
            .shadow(false)
            .always_on_bottom(true)
            .skip_taskbar(true)
            .resizable(false)
            .on_navigation(|url| {
                url.scheme() == "http"
                    && url.host_str() == Some("tauri.localhost")
                    && matches!(url.path(), "/" | "/index.html")
            })
            .visible(false)
            .build()
            .map_err(|_| FAIL)?;
    place_paper(&paper, position)?;
    let owner = paper.clone();
    paper.on_window_event(move |event| {
        if let tauri::WindowEvent::Moved(pos) = event {
            let _ = owner.emit_to(owner.label(), "paper:place", pos);
        }
    });
    paper.show().map_err(|_| FAIL.to_owned())?;
    paper.set_always_on_bottom(true).map_err(|_| FAIL.into())
}

fn place_paper(paper: &WebviewWindow, position: Option<[i32; 2]>) -> Result<(), String> {
    let cursor = paper.cursor_position().map_err(|_| FAIL)?;
    let (x, y) = position.map_or((cursor.x - 55., cursor.y - 20.), |[x, y]| {
        (f64::from(x), f64::from(y))
    });
    let monitor = paper
        .monitor_from_point(x + 55., y + 20.)
        .ok()
        .flatten()
        .or_else(|| paper.primary_monitor().ok().flatten())
        .ok_or(FAIL)?;
    let work = monitor.work_area();
    let size = tauri::LogicalSize::new(320., 300.).to_physical::<u32>(monitor.scale_factor());
    let fit = |n: f64, origin: i32, limit: u32| {
        n.clamp(
            f64::from(origin),
            f64::from(origin.saturating_add_unsigned(limit)),
        )
    };
    let pos = tauri::PhysicalPosition::new(
        fit(
            x,
            work.position.x,
            work.size.width.saturating_sub(size.width),
        ),
        fit(
            y,
            work.position.y,
            work.size.height.saturating_sub(size.height),
        ),
    );
    paper.set_position(pos).map_err(|_| FAIL.into())
}

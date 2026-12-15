//! Narrow desktop surface commands. Webviews never submit filesystem paths.
mod find;
pub mod reader;
mod tint;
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
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};
use tauri::{AppHandle, Emitter as _, Manager as _, WebviewWindow};
static SERIAL: AtomicU64 = AtomicU64::new(1);
static NOTES: Mutex<()> = Mutex::new(());
static PROMPT: Mutex<Option<String>> = Mutex::new(None);
// The browser callback and its credentials stay inside a short-lived helper.
// Keep only the cancellation handle here. A stale panel cannot cancel a newer read.
struct AccountRead {
    ticket: String,
    cancelled: AtomicBool,
    child: Arc<Mutex<Option<std::process::Child>>>,
}
static PANEL: AtomicU64 = AtomicU64::new(0);

impl AccountRead {
    fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
        if let Ok(mut active) = self.child.lock() {
            if let Some(proc) = active.as_mut() {
                let _ = proc.kill();
            }
        }
    }
}

pub fn cancel_account() {
    PANEL.fetch_add(1, Ordering::AcqRel);
    let job = ACCOUNT.lock().ok().and_then(|current| current.clone());
    if let Some(job) = job {
        job.cancel();
    }
}
static ACCOUNT: Mutex<Option<Arc<AccountRead>>> = Mutex::new(None);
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
const SURFACE_WORDS: &[&str] = &[
    "gmail",
    "google calendar",
    "kalender google",
    "lampirkan",
    "kirim dokumen",
    "pesan suara",
    "voice note",
    "cek biaya",
    "hitung biaya",
    "cek pengeluaran",
    "siapkan rapat",
    "buat rapat",
    "buatkan rapat",
    "jadwalkan rapat",
    "google meet",
    "siapkan zoom",
    "buatkan zoom",
    "kalau besok",
    "kalau lusa",
    "besoknya",
    "hari berikutnya",
    "hari sebelumnya",
    "pesanan",
    "permintaan pelanggan",
    "janji pelanggan",
    "serah terima",
    "delegasi tugas",
    "kapasitas tim",
    "tindak lanjut pelanggan",
    "ingat ",
    "preferensi",
    "kebiasaan",
    "keputusan",
    "kasus serupa",
    "kasus mirip",
    "ingatan",
    "memori",
    "lupakan",
    "whatsapp",
    "whats app",
    " wa ",
    "email",
    "e-mail",
    "surel",
    "kotak masuk",
    "inbox",
    "chat grup",
    "grup kerja",
    "pesan bos",
    "pesan masuk",
    "belum dibalas",
    "belum saya balas",
    "menunggu balasan",
    "urusan keluarga",
    "daftar perjalanan",
    "daftar paket",
    "periksa stok",
    "tautkan dokumen",
    "tagihan rangkap",
    "kasus sebelumnya",
    "koreksi sel",
    "dokumen",
    "file ",
    "folder ",
    "agenda",
    "jadwal",
    "cek bentrok",
    "masa berlaku",
    "jatuh tempo",
    "rangkuman sore",
    "ringkasan sore",
    "cek stok",
    "tagihan ganda",
    "arus kas",
    "ubah sel",
    "profil pelanggan",
    "bandingkan pemasok",
    "siapkan pengeluaran",
    "catat pengeluaran dari",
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
];
fn use_surface(text: &str) -> bool {
    let t = text.to_lowercase();
    let compact: String = t.chars().filter(|c| c.is_alphanumeric()).collect();
    if ["gmail", "googlecalendar", "kalendergoogle"]
        .iter()
        .any(|key| compact.contains(key))
    {
        return true;
    }
    !compact.contains("youtube") && SURFACE_WORDS.iter().any(|s| t.contains(s))
}
pub fn spoken(app: &AppHandle, text: &str) -> bool {
    if !use_surface(text) {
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
fn run(window: &WebviewWindow, request: &Value, panel: u64) -> Result<Value, String> {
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
    if (request.get("scope").is_some() || op == "forget") && window.label() != "settings" {
        return Err(CLOSED.into());
    }
    if op == "take" {
        let text = PROMPT.lock().map_err(|_| CLOSED)?.take();
        return Ok(serde_json::json!(text));
    }
    if matches!(op, "google-read" | "google-cancel") {
        return google(window, request, op, panel);
    }
    let (feature, verb) = match op {
        "list" => (236, "open"),
        "save" | "save-meeting" | "forget" => (236, "save"),
        "choose" | "find" | "folder" | "match" | "inbox" => (32, "open"),
        "txt" | "md" | "xlsx" | "maildraft" => (32, "save"),
        _ => return Err(CLOSED.into()),
    };
    let meeting = op == "save-meeting";
    let dated = request
        .get("day")
        .and_then(Value::as_str)
        .is_some_and(|d| !d.is_empty())
        || request
            .get("link")
            .and_then(Value::as_str)
            .is_some_and(|l| l.starts_with("REVA:reminder:v1:"));
    let input = if meeting {
        if !dated || request.get("scope").is_some() {
            return Err(CLOSED.into());
        }
        let mut payload = request.clone();
        *payload.get_mut("op").ok_or(CLOSED)? = "save".into();
        serde_json::to_vec(&payload)
    } else {
        serde_json::to_vec(request)
    }
    .map_err(|_| FAIL)?;
    if input.len() > 600_000 {
        return Err("Data terlalu besar.".into());
    }
    let note_guard = if matches!(op, "list" | "save" | "save-meeting" | "forget") {
        Some(NOTES.lock().map_err(|_| CLOSED)?)
    } else {
        None
    };
    let core = window.state::<AppCore>();
    let revocations = core.revocations(feature);
    let storage_revocations = core.revocations(211);
    let mut auth = access(&core, feature, verb)?;
    if feature == 236 || !focus {
        let storage = access(&core, 211, "open")?;
        if core.revocations(feature) != revocations || core.revocations(211) != storage_revocations
        {
            return Err(CLOSED.into());
        }
        if feature == 236 {
            auth = storage;
        }
    }
    let value = if matches!(op, "find" | "folder" | "match") {
        find::dispatch(window, &core, &auth, op, request)?
    } else {
        execute_tool(&core, &auth, &input)?
    };
    if feature == 236
        && (core.revocations(feature) != revocations
            || core.revocations(211) != storage_revocations)
    {
        return Err(CLOSED.into());
    }
    if matches!(op, "choose" | "match") && !value.is_null() {
        return reader::remember(&core, revocations, value);
    }
    drop(note_guard);
    if matches!(op, "save" | "save-meeting" | "forget") {
        let _ = window.emit_to("island", "notes:changed", ());
        let _ = window.emit_to("settings", "notes:changed", ());
        let _ = window.emit_to(format!("paper-{id}"), "notes:changed", ());
    }
    Ok(value)
}

fn google(window: &WebviewWindow, request: &Value, op: &str, panel: u64) -> Result<Value, String> {
    let ticket = request
        .get("ticket")
        .and_then(Value::as_str)
        .filter(|s| s.len() == 36 && s.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-'))
        .ok_or(CLOSED)?;
    if window.label() != "settings" {
        return Err(CLOSED.into());
    }
    if op == "google-cancel" {
        let task = ACCOUNT.lock().map_err(|_| CLOSED)?.clone();
        if let Some(task) = task.filter(|job| job.ticket == ticket) {
            task.cancel();
        }
        return Ok(Value::Null);
    }
    if !window.is_visible().unwrap_or(false) {
        return Err(CLOSED.into());
    }
    let input: &[u8] = match request.get("service").and_then(Value::as_str) {
        Some("calendar") => br#"{"op":"google-read","service":"calendar"}"#,
        Some("gmail") => br#"{"op":"google-read","service":"gmail"}"#,
        _ => return Err(CLOSED.into()),
    };
    let core = window.state::<AppCore>();
    let revocations = core.revocations(121);
    let auth = access(&core, 121, "open")?;
    let task = Arc::new(AccountRead {
        ticket: ticket.to_owned(),
        cancelled: AtomicBool::new(false),
        child: Arc::new(Mutex::new(None)),
    });
    {
        let mut current = ACCOUNT.lock().map_err(|_| CLOSED)?;
        if PANEL.load(Ordering::Acquire) != panel {
            return Err(CLOSED.into());
        }
        if current.is_some() {
            return Err("google/busy".into());
        }
        *current = Some(task.clone());
    }
    let result = execute_script(&core, &auth, input, Some(&task));
    *ACCOUNT.lock().map_err(|_| CLOSED)? = None;
    if PANEL.load(Ordering::Acquire) != panel
        || task.cancelled.load(Ordering::Acquire)
        || !window.is_visible().unwrap_or(false)
    {
        return Err(CLOSED.into());
    }
    access(&core, 121, "open")?;
    if core.revocations(121) != revocations {
        return Err(CLOSED.into());
    }
    result
}

fn execute_tool(
    core: &AppCore,
    auth: &crate::registry::AuthorizedAction,
    input: &[u8],
) -> Result<Value, String> {
    execute_script(core, auth, input, None)
}

fn execute_script(
    core: &AppCore,
    auth: &crate::registry::AuthorizedAction,
    input: &[u8],
    account: Option<&AccountRead>,
) -> Result<Value, String> {
    let bin = option_env!("REVA_PYTHON")
        .map(Path::new)
        .filter(|p| p.is_absolute() && p.is_file())
        .ok_or(FAIL)?;
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("voice/island_tools.py");
    let child = account.map(|job| job.child.clone()).unwrap_or_default();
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
            if account.is_some_and(|job| job.cancelled.load(Ordering::Acquire)) || !signal.admit() {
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
    if request.get("op").and_then(Value::as_str) == Some("show-result") {
        if window.label() != "settings" || !window.is_visible().unwrap_or(false) {
            return Err(CLOSED.into());
        }
        return reader::open(&window, request);
    }
    let panel = PANEL.load(Ordering::Acquire);
    tauri::async_runtime::spawn_blocking(move || run(&window, &request, panel))
        .await
        .map_err(|_| FAIL.to_owned())?
}
#[tauri::command]
pub async fn island_tint(
    window: WebviewWindow,
    layout: Option<String>,
) -> Result<Vec<[u8; 3]>, String> {
    tauri::async_runtime::spawn_blocking(move || tint::sample(&window, layout.as_deref()))
        .await
        .map_err(|_| FAIL.to_owned())?
}

#[tauri::command]
pub async fn island_days(window: WebviewWindow) -> Result<Value, String> {
    if window.label() != "island" {
        return Err(CLOSED.into());
    }
    tauri::async_runtime::spawn_blocking(move || {
        // Fixed internal operation. The caller cannot supply an order scope or payload.
        let core = window.state::<AppCore>();
        let guard = NOTES.lock().map_err(|_| CLOSED)?;
        let storage = core.revocations(211);
        let notes = core.revocations(236);
        access(&core, 236, "open")?;
        let auth = access(&core, 211, "open")?;
        let values = execute_tool(&core, &auth, br#"{"op":"timeline"}"#)?;
        drop(guard);
        if core.revocations(211) != storage || core.revocations(236) != notes {
            return Err(CLOSED.into());
        }
        let records = values
            .as_array()
            .ok_or(CLOSED)?
            .iter()
            .filter_map(|row| {
                let day = row.get("day")?.as_str()?;
                if day.is_empty() {
                    let pending = row.get("pending")?;
                    return Some(serde_json::json!({
                        "id":row.get("id")?,"day":"","text":"","pinned":false,
                        "contact":pending.get("contact"),"due":pending.get("due")
                    }));
                }
                let title = row
                    .get("text")?
                    .as_str()?
                    .lines()
                    .next()?
                    .chars()
                    .take(50)
                    .collect::<String>();
                let reminder = row
                    .get("link")
                    .and_then(Value::as_str)
                    .filter(|link| link.starts_with("REVA:reminder:v1:"))
                    .unwrap_or_default();
                Some(serde_json::json!({
                    "id":row.get("id")?,"day":day,"text":title,
                    "reminder":reminder,"pinned":row.get("pinned")
                }))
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
                let _ = window.emit_to("settings", "paper:lifted", &id);
                window
                    .emit_to(&label, "paper:place", pos)
                    .map_err(|_| CLOSED.into())
            }
            "drag" => {
                access(&window.state::<AppCore>(), 211, "open")?;
                access(&window.state::<AppCore>(), 236, "open")?;
                carry_paper(window, false, false).await
            }
            _ => Err(CLOSED.into()),
        };
    }
    if window.label() != "settings" || !matches!(action.as_str(), "open" | "restore" | "carry") {
        return Err(CLOSED.into());
    }
    access(&window.state::<AppCore>(), 211, "open")?;
    access(&window.state::<AppCore>(), 236, "open")?;
    let app = window.app_handle();
    if let Some(open) = app.get_webview_window(&label) {
        if action == "carry" {
            let _ = window.emit_to("settings", "paper:lifted", &id);
            return carry_paper(open, false, true).await;
        }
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
    paper.show().map_err(|_| FAIL.to_owned())?;
    if action == "carry" {
        return carry_paper(paper, true, true).await;
    }
    paper.set_always_on_bottom(true).map_err(|_| FAIL.into())
}

// Only the held sheet may rise above applications. Keep the grab point under
// the cursor until release, then fit the full sheet inside the work area.
async fn carry_paper(paper: WebviewWindow, created: bool, from_book: bool) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        static CARRY: Mutex<()> = Mutex::new(());
        let _guard = CARRY.try_lock().map_err(|_| CLOSED)?;
        let original = paper.outer_position().map_err(|_| FAIL)?;
        let result = follow_pointer(&paper, from_book);
        // Always lower the sheet, including on Escape, lost cursor and timeout.
        let lowered = paper.set_always_on_top(false);
        let bottom = paper.set_always_on_bottom(true);
        if result.is_err() {
            if created {
                let _ = paper.close();
                return result;
            }
            let _ = paper.set_position(original);
        }
        lowered.and(bottom).map_err(|_| FAIL)?;
        let pos = paper.outer_position().map_err(|_| FAIL)?;
        let _ = paper.emit_to(paper.label(), "paper:place", pos);
        result
    })
    .await
    .map_err(|_| FAIL.to_owned())?
}

fn follow_pointer(paper: &WebviewWindow, from_book: bool) -> Result<(), String> {
    use crate::platform::windows::compat::{Capability, require};
    use std::time::{Duration, Instant};
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_ESCAPE, VK_LBUTTON};

    require(Capability::VoiceShortcut).map_err(|_| FAIL)?;
    let start = Instant::now();
    let mut last = None;
    loop {
        // SAFETY: Poll only physical button and Escape state while a grip is held.
        let (held, cancel) = unsafe {
            (
                GetAsyncKeyState(i32::from(VK_LBUTTON.0)) < 0,
                GetAsyncKeyState(i32::from(VK_ESCAPE.0)) < 0,
            )
        };
        if cancel || start.elapsed() >= Duration::from_secs(30) {
            return Err(CLOSED.into());
        }
        if !held {
            return if from_book || last.is_some() {
                place_paper(paper, None)
            } else {
                Ok(())
            };
        }
        if last.is_none() {
            paper.set_always_on_bottom(false).map_err(|_| FAIL)?;
            paper.set_always_on_top(true).map_err(|_| FAIL)?;
        }
        let cursor = paper.cursor_position().map_err(|_| FAIL)?;
        if last != Some(cursor) {
            let scale = paper.scale_factor().map_err(|_| FAIL)?;
            let pos = tauri::PhysicalPosition::new(
                34.0f64.mul_add(-scale, cursor.x),
                23.0f64.mul_add(-scale, cursor.y),
            );
            paper.set_position(pos).map_err(|_| FAIL)?;
            last = Some(cursor);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn place_paper(paper: &WebviewWindow, position: Option<[i32; 2]>) -> Result<(), String> {
    let cursor = paper.cursor_position().map_err(|_| FAIL)?;
    let (cx, cy) = position.map_or((cursor.x, cursor.y), |[x, y]| {
        (f64::from(x) + 34., f64::from(y) + 23.)
    });
    let monitor = paper
        .monitor_from_point(cx, cy)
        .ok()
        .flatten()
        .or_else(|| paper.primary_monitor().ok().flatten())
        .ok_or(FAIL)?;
    let work = monitor.work_area();
    let scale = monitor.scale_factor();
    let (x, y) = position.map_or_else(
        || (34.0f64.mul_add(-scale, cx), 23.0f64.mul_add(-scale, cy)),
        |[x, y]| (f64::from(x), f64::from(y)),
    );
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

#[cfg(test)]
mod account_routing {
    use super::use_surface;
    #[test]
    fn account_queries_stay_local_even_with_video_terms() {
        for text in [
            "cek Gmail dari YouTube",
            "cek G-mail saya",
            "G mail saya",
            "jadwal Google   Calendar YouTube",
        ] {
            assert!(use_surface(text));
        }
        assert!(!use_surface("cari musik di YouTube"));
    }
}

//! One in-memory handoff per result. The renderer cannot choose a destination
//! label, submit a file name for opening, or read another window's document.
use super::{CLOSED, FAIL, SERIAL, access};
use crate::{app::AppCore, error::ErrorCode as _, policy::leases::Cleanup};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};
use tauri::{Manager as _, WebviewWindow, WindowEvent};

#[derive(Clone, Copy)]
pub enum Origin {
    Document,
    Typed(u64),
    Spoken(u64),
}

impl Origin {
    const fn feature(self) -> u32 {
        match self {
            Self::Document => 32,
            _ => 49,
        }
    }

    fn current(self, app: &tauri::AppHandle) -> bool {
        match self {
            Self::Document => true,
            Self::Typed(turn) => crate::voice::current_turn(app, true, turn),
            Self::Spoken(turn) => crate::voice::current_turn(app, false, turn),
        }
    }
}

struct ResultEntry {
    origin: Origin,
    epoch: u64,
    payload: Value,
}
static PENDING: Mutex<BTreeMap<String, ResultEntry>> = Mutex::new(BTreeMap::new());
static PRIMARY: AtomicU64 = AtomicU64::new(0);
static SOURCES: Mutex<BTreeMap<u64, (u64, Value)>> = Mutex::new(BTreeMap::new());

pub fn clear_sources() {
    if let Ok(mut sources) = SOURCES.lock() {
        sources.clear();
    }
    if let Ok(mut pending) = PENDING.lock() {
        pending.retain(|_, entry| !matches!(entry.origin, Origin::Document));
    }
}

pub(super) fn remember(core: &AppCore, epoch: u64, mut doc: Value) -> Result<Value, String> {
    access(core, 32, "open")?;
    if !document(&doc) || core.revocations(32) != epoch {
        return Err(CLOSED.into());
    }
    let id = SERIAL.fetch_add(1, Ordering::Relaxed);
    doc.as_object_mut()
        .ok_or(CLOSED)?
        .insert("readerId".into(), id.to_string().into());
    {
        let mut sources = SOURCES.lock().map_err(|_| CLOSED)?;
        sources.retain(|_, (saved, _)| *saved == epoch);
        while sources.len() >= 3 {
            let keep = PRIMARY.load(Ordering::Acquire);
            let discard = sources
                .keys()
                .copied()
                .find(|id| *id != keep)
                .ok_or(CLOSED)?;
            sources.remove(&discard);
        }
        sources.insert(id, (epoch, doc.clone()));
    }
    if core.revocations(32) != epoch {
        SOURCES.lock().map_err(|_| CLOSED)?.remove(&id);
        return Err(CLOSED.into());
    }
    Ok(doc)
}

fn original(submitted: &Value, epoch: u64, primary: bool) -> Result<Value, String> {
    let id = submitted
        .get("readerId")
        .and_then(Value::as_str)
        .and_then(|id| id.parse::<u64>().ok())
        .ok_or(CLOSED)?;

    let (saved, original) = SOURCES
        .lock()
        .map_err(|_| CLOSED)?
        .get(&id)
        .cloned()
        .ok_or(CLOSED)?;
    if saved != epoch || &original != submitted {
        return Err(CLOSED.into());
    }
    if primary {
        PRIMARY.store(id, Ordering::Release);
    }
    Ok(original)
}

pub fn summary_request(prompt: &str) -> bool {
    prompt.split(|c: char| !c.is_alphanumeric()).any(|word| {
        matches!(
            word.to_ascii_lowercase().as_str(),
            "ringkas"
                | "ringkasan"
                | "ringkaskan"
                | "rangkum"
                | "rangkuman"
                | "rangkumkan"
                | "simpulkan"
                | "ikhtisar"
        )
    })
}

pub fn show_answer(app: &tauri::AppHandle, answer: &str, origin: Origin, epoch: u64) -> bool {
    let Some(parent) = app.get_webview_window("island") else {
        return false;
    };
    publish(
        &parent,
        origin,
        epoch,
        serde_json::json!({
            "format":"text", "reference":null, "prompt":"",
            "doc":{"source":"REVA", "name":"Ringkasan", "text":answer, "rows":[], "truncated":false}
        }),
    )
    .is_ok()
}

fn document(doc: &Value) -> bool {
    ["name", "source", "text"]
        .iter()
        .all(|key| doc.get(key).is_some_and(Value::is_string))
        && doc.get("truncated").is_some_and(Value::is_boolean)
        && doc
            .get("rows")
            .and_then(Value::as_array)
            .is_some_and(|rows| {
                rows.len() <= 500
                    && rows.iter().all(|row| {
                        row.as_array().is_some_and(|cells| {
                            cells.len() <= 40 && cells.iter().all(Value::is_string)
                        })
                    })
            })
}

pub(super) fn open(parent: &WebviewWindow, mut request: Value) -> Result<Value, String> {
    let mut payload = request.get_mut("reading").ok_or(CLOSED)?.take();
    let format = payload
        .get("format")
        .and_then(Value::as_str)
        .ok_or(CLOSED)?;
    if !matches!(
        format,
        "summary"
            | "table"
            | "bars"
            | "pie"
            | "diagram"
            | "line"
            | "flow"
            | "timeline"
            | "compare"
            | "checks"
    ) || !payload.get("doc").is_some_and(document)
        || !payload.get("prompt").is_some_and(Value::is_string)
        || !payload.get("reference").is_some_and(|v| {
            if format == "compare" {
                document(v)
            } else {
                v.is_null()
            }
        })
        || serde_json::to_vec(&payload).map_err(|_| FAIL)?.len() > 1_200_000
    {
        return Err(CLOSED.into());
    }
    let compare = format == "compare";
    let epoch = parent.state::<AppCore>().revocations(32);
    access(&parent.state::<AppCore>(), 32, "open")?;
    let doc = payload.get_mut("doc").ok_or(CLOSED)?;
    *doc = original(doc, epoch, true)?;
    if compare {
        let reference = payload.get_mut("reference").ok_or(CLOSED)?;
        *reference = original(reference, epoch, false)?;
    }
    publish(parent, Origin::Document, epoch, payload)
}

fn publish(
    parent: &WebviewWindow,
    origin: Origin,
    epoch: u64,
    payload: Value,
) -> Result<Value, String> {
    let app = parent.app_handle();
    let valid = || {
        origin.current(app)
            && access(&parent.state::<AppCore>(), origin.feature(), "open").is_ok()
            && parent.state::<AppCore>().revocations(origin.feature()) == epoch
    };
    if !valid() {
        return Err(CLOSED.into());
    }
    let format = payload
        .get("format")
        .and_then(Value::as_str)
        .ok_or(CLOSED)?;
    if app
        .webview_windows()
        .keys()
        .filter(|s| s.starts_with("reader-"))
        .count()
        >= 8
    {
        return Err("Tutup satu jendela hasil dulu.".into());
    }
    let label = format!("reader-{}", SERIAL.fetch_add(1, Ordering::Relaxed));
    let title = match format {
        "summary" | "text" => "REVA · Ringkasan",
        "compare" => "REVA · Perbandingan",
        "checks" => "REVA · Analisis",
        _ => "REVA · Visual",
    };
    PENDING.lock().map_err(|_| CLOSED)?.insert(
        label.clone(),
        ResultEntry {
            origin,
            epoch,
            payload,
        },
    );
    let result =
        tauri::WebviewWindowBuilder::new(app, &label, tauri::WebviewUrl::App("index.html".into()))
            .title(title)
            .inner_size(960., 660.)
            .min_inner_size(400., 300.)
            .resizable(true)
            .maximizable(true)
            .decorations(true)
            .visible(false)
            .on_navigation(|url| {
                matches!(url.scheme(), "http" | "https")
                    && url.host_str() == Some("tauri.localhost")
                    && matches!(url.path(), "/" | "/index.html")
            })
            .build();
    let Ok(reader) = result else {
        PENDING.lock().map_err(|_| CLOSED)?.remove(&label);
        return Err(FAIL.into());
    };
    reader.on_window_event(move |event| {
        if matches!(event, WindowEvent::Destroyed) {
            if let Ok(mut pending) = PENDING.lock() {
                pending.remove(&label);
            }
        }
    });
    if !valid() || reader.show().is_err() || !valid() {
        let _ = reader.destroy();
        return Err(FAIL.into());
    }
    let _ = reader.set_focus();
    Ok(Value::Null)
}

#[tauri::command]
pub async fn read_result(window: WebviewWindow) -> Result<Value, String> {
    let label = window.label();
    if !label.starts_with("reader-") {
        return Err(CLOSED.into());
    }
    let ResultEntry {
        origin,
        epoch,
        payload,
    } = PENDING
        .lock()
        .map_err(|_| CLOSED)?
        .remove(label)
        .ok_or(CLOSED)?;
    let app = window.app_handle().clone();
    let core = window.state::<AppCore>();
    let auth = access(&core, origin.feature(), "open")?;
    if core.revocations(origin.feature()) != epoch || !origin.current(&app) {
        return Err(CLOSED.into());
    }
    let closed = Arc::new(AtomicBool::new(false));
    let done = closed.clone();
    let target = window.clone();
    // A policy stop destroys this one viewer. Do not wait on the UI thread
    // inside a policy callback or report success before the destroy event.
    let permit = core
        .acquire(&auth, move || {
            if done.load(Ordering::Acquire) {
                return Cleanup::Confirmed;
            }
            let view = target.clone();
            let _ = target.run_on_main_thread(move || {
                let _ = view.destroy();
            });
            Cleanup::Pending
        })
        .map_err(|e| e.code())?;
    let signal = permit.stop_signal();
    let lease = permit.start(|| Ok(())).map_err(|_| CLOSED)?;
    window.on_window_event(move |event| {
        if matches!(event, WindowEvent::Destroyed) {
            closed.store(true, Ordering::Release);
            app.state::<AppCore>().release(lease, Cleanup::Confirmed);
        }
    });
    if !signal.admit() || window.app_handle().get_webview_window(label).is_none() {
        core.release(lease, Cleanup::Confirmed);
        return Err(CLOSED.into());
    }
    if !origin.current(window.app_handle())
        || access(&core, origin.feature(), "open").is_err()
        || core.revocations(origin.feature()) != epoch
    {
        let _ = window.destroy();
        return Err(CLOSED.into());
    }
    Ok(payload)
}

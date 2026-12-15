//! One in-memory handoff per result. The renderer cannot choose a destination
//! label, submit a file name for opening, or read another window's document.
use super::{CLOSED, FAIL, SERIAL, access};
use crate::{app::AppCore, error::ErrorCode as _, policy::leases::Cleanup};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};
use tauri::{Manager as _, WebviewWindow, WindowEvent};

static PENDING: Mutex<BTreeMap<String, (u32, Value)>> = Mutex::new(BTreeMap::new());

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

pub fn show_answer(app: &tauri::AppHandle, answer: &str) -> bool {
    let Some(parent) = app.get_webview_window("island") else {
        return false;
    };
    open(
        &parent,
        serde_json::json!({"reading":{
            "format":"text", "reference":null, "prompt":"",
            "doc":{"source":"REVA", "name":"Ringkasan", "text":answer, "rows":[], "truncated":false}
        }}),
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
    let payload = request.get_mut("reading").ok_or(CLOSED)?.take();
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
            | "text"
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
    let feature = if format == "text" { 49 } else { 32 };
    access(&parent.state::<AppCore>(), feature, "open")?;
    let app = parent.app_handle();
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
    PENDING
        .lock()
        .map_err(|_| CLOSED)?
        .insert(label.clone(), (feature, payload));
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
    if reader.show().is_err() {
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
    let (feature, result) = PENDING
        .lock()
        .map_err(|_| CLOSED)?
        .remove(label)
        .ok_or(CLOSED)?;
    let app = window.app_handle().clone();
    let core = window.state::<AppCore>();
    let auth = access(&core, feature, "open")?;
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
    Ok(result)
}

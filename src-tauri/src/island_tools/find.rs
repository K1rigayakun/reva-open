//! Search names only, within Windows user folders or a folder picked in
//! this session. The renderer receives short-lived IDs, never a path to open.
use super::{AppCore, CLOSED, Cleanup, FAIL, Mutex, Value, WebviewWindow, execute_tool};
use crate::error::ErrorCode as _;
use std::{
    collections::{HashMap, VecDeque},
    fs,
    os::windows::fs::MetadataExt as _,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant},
};
use tauri::Manager as _;

#[derive(Clone)]
struct Entry {
    path: PathBuf,
    title: String,
    key: String,
    modified: std::time::SystemTime,
    length: u64,
}
struct Results {
    when: Instant,
    hits: HashMap<u64, Entry>,
}
static LAST: Mutex<Option<Results>> = Mutex::new(None);
static SERIAL: AtomicU64 = AtomicU64::new(1);
const SKIP: u32 = 0x2 | 0x4 | 0x400 | 0x1000; // hidden, system, reparse, offline
const MAX: usize = 12_000;

fn ordinary(path: &Path) -> bool {
    !path.as_os_str().to_string_lossy().starts_with('\\')
        && path.ancestors().all(|p| {
            p.symlink_metadata()
                .is_ok_and(|m| m.file_attributes() & (0x400 | 0x1000) == 0)
        })
}
fn normalize(text: &str) -> String {
    text.to_lowercase()
        .replace(|c: char| !c.is_alphanumeric(), " ")
}
fn collect(root: PathBuf, stop: &(impl Fn() -> bool + Sync), until: Instant) -> (Vec<Entry>, bool) {
    let mut queue = VecDeque::from([root]);
    let mut rows = vec![];
    let mut visited = 0;
    while let Some(dir) = queue.pop_front() {
        let Ok(children) = fs::read_dir(dir) else {
            continue;
        };
        for item in children.flatten() {
            visited += 1;
            if visited > MAX || stop() || Instant::now() >= until {
                return (rows, true);
            }
            let title = item.file_name().to_string_lossy().into_owned();
            let low = title.to_lowercase();
            if low.starts_with(['.', '~'])
                || ["target", "node_modules", "appdata", "__pycache__", "venv"]
                    .contains(&low.as_str())
                || [
                    "credential",
                    "password",
                    "secret",
                    "api_key",
                    "api-key",
                    "kunci api",
                    "recovery key",
                    "token.",
                    "id_rsa",
                ]
                .iter()
                .any(|s| low.contains(s))
            {
                continue;
            }
            let Ok(m) = item.metadata() else { continue };
            if m.file_attributes() & SKIP != 0 {
                continue;
            }
            if m.is_dir() {
                queue.push_back(item.path());
                continue;
            }
            if !m.is_file()
                || !low.rsplit_once('.').is_some_and(|(_, ext)| {
                    matches!(
                        ext,
                        "pdf" | "docx" | "pptx" | "xlsx" | "csv" | "tsv" | "txt" | "md"
                    )
                })
            {
                continue;
            }
            let Ok(modified) = m.modified() else { continue };
            rows.push(Entry {
                path: item.path(),
                title,
                key: normalize(&low),
                modified,
                length: m.len(),
            });
        }
    }
    (rows, false)
}

fn matches(
    roots: Vec<PathBuf>,
    query: &str,
    stop: &(impl Fn() -> bool + Sync),
) -> Result<Value, String> {
    let key = normalize(query);
    let words: Vec<_> = key.split_whitespace().take(12).collect();
    if words.is_empty() || query.len() > 240 {
        return Err("Sebutkan bagian nama berkas.".into());
    }
    let until = Instant::now() + Duration::from_millis(1450);
    let mut incomplete = false;
    let mut found = Vec::new();
    std::thread::scope(|scope| {
        let tasks: Vec<_> = roots
            .into_iter()
            .filter(|r| ordinary(r))
            .map(|root| scope.spawn(move || collect(root, stop, until)))
            .collect();
        for task in tasks {
            let Ok((rows, limited)) = task.join() else {
                incomplete = true;
                continue;
            };
            incomplete |= limited;
            found.extend(
                rows.into_iter()
                    .filter(|e| words.iter().all(|w| e.key.contains(w))),
            );
        }
    });
    if stop() {
        return Err(CLOSED.into());
    }
    found.sort_by(|a, b| {
        b.key
            .starts_with(&key)
            .cmp(&a.key.starts_with(&key))
            .then(b.modified.cmp(&a.modified))
            .then(a.path.cmp(&b.path))
    });
    found.dedup_by(|a, b| a.path == b.path);
    let total = found.len();
    let mut hits = HashMap::new();
    let mut files = vec![];
    for item in found.into_iter().take(20) {
        let id = SERIAL.fetch_add(1, Ordering::Relaxed);
        files.push(serde_json::json!({"id":id,"title":item.title,
            "folder":item.path.parent().and_then(Path::file_name).and_then(|s|s.to_str()),
            "modified":item.modified.duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs()}));
        hits.insert(id, item);
    }
    *LAST.lock().map_err(|_| CLOSED)? = Some(Results {
        when: Instant::now(),
        hits,
    });
    Ok(serde_json::json!({"files":files,"limited":incomplete,"total":total}))
}
pub(super) fn dispatch(
    window: &WebviewWindow,
    core: &AppCore,
    auth: &crate::registry::AuthorizedAction,
    op: &str,
    request: &Value,
) -> Result<Value, String> {
    if op == "match" {
        let id = request.get("match").and_then(Value::as_u64).ok_or(CLOSED)?;
        let entry = LAST
            .lock()
            .map_err(|_| CLOSED)?
            .as_ref()
            .filter(|r| r.when.elapsed() < Duration::from_secs(300))
            .and_then(|r| r.hits.get(&id))
            .cloned()
            .ok_or("Hasil kedaluwarsa. Cari lagi.")?;
        let m = entry.path.symlink_metadata().map_err(|_| FAIL)?;
        if !ordinary(&entry.path)
            || !m.is_file()
            || m.file_attributes() & SKIP != 0
            || m.modified().ok() != Some(entry.modified)
            || m.len() != entry.length
        {
            return Err("Berkas berubah. Cari lagi.".into());
        }
        let input = serde_json::to_vec(&serde_json::json!({"op":"selected","source":entry.path}))
            .map_err(|_| FAIL)?;
        return execute_tool(core, auth, &input);
    }
    let query = request.get("query").and_then(Value::as_str).ok_or(CLOSED)?;
    let roots = if op == "folder" {
        let selected = execute_tool(core, auth, br#"{"op":"folder"}"#)?;
        vec![PathBuf::from(selected.as_str().ok_or(CLOSED)?)]
    } else {
        let resolver = window.path();
        vec![
            resolver.document_dir(),
            resolver.download_dir(),
            resolver.desktop_dir(),
        ]
        .into_iter()
        .flatten()
        .collect()
    };
    let permit = core
        .acquire(auth, || Cleanup::Confirmed)
        .map_err(|e| e.code())?;
    let signal = permit.stop_signal();
    let lease = permit
        .start(|| {
            signal
                .admit()
                .then_some(())
                .ok_or_else(|| CLOSED.to_owned())
        })
        .map_err(|_| CLOSED)?;
    let result = matches(roots, query, &|| signal.is_set());
    core.release(lease, Cleanup::Confirmed);
    result
}

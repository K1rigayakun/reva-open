//! Only the settings `WebView` may request these fixed operations. Credentials never cross IPC.
pub mod shortcut;

use std::io::{Read, Write};
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering::SeqCst};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager as _, WebviewWindow, Window, WindowEvent};

use crate::app::AppCore;
use crate::error::ErrorCode as _;
use crate::policy::leases::Cleanup;
use crate::registry::DispatchFeatureRequest;

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Op {
    Record,
    Meeting,
    Speak,
    Gemini,
    Deepseek,
    Cancel,
    Enable,
    Disable,
    Status,
    #[serde(skip_deserializing)]
    Shortcut,
    #[serde(skip_deserializing)]
    Standby,
    #[serde(skip_deserializing)]
    Wake,
    #[serde(skip_deserializing)]
    Answer,
    #[serde(skip_deserializing)]
    Read,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    op: Op,
    lang: String,
    people: u8,
    text: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Reply {
    message: String,
    text: Option<String>,
}

#[derive(Default)]
struct Task {
    child: Option<Child>,
    stopped: bool,
    trigger: Option<std::process::ChildStdin>,
}
type Process = Arc<Mutex<Task>>;

#[derive(Default)]
pub struct Jobs(Mutex<Option<Process>>, AtomicU64);

fn lock<T>(value: &Mutex<T>) -> MutexGuard<'_, T> {
    value.lock().unwrap_or_else(PoisonError::into_inner)
}

fn stop(task: &Process) -> Cleanup {
    let mut state = lock(task);
    state.stopped = true;
    if let Some(child) = &mut state.child {
        let _ = child.kill();
        if !matches!(child.try_wait(), Ok(Some(_))) {
            return Cleanup::Pending;
        }
        state.child = None;
    }
    Cleanup::Confirmed
}

fn cancel(jobs: &Jobs) -> Cleanup {
    let current = {
        let slot = lock(&jobs.0);
        jobs.1.fetch_add(1, SeqCst);
        slot.clone()
    };
    current.map_or(Cleanup::Confirmed, |task| stop(&task))
}
fn trigger(jobs: &Jobs) -> bool {
    let current = lock(&jobs.0).clone();
    current.is_some_and(|task| {
        let mut state = lock(&task);
        !state.stopped
            && state
                .trigger
                .take()
                .is_some_and(|mut pipe| pipe.write_all(b"R").is_ok())
    })
}

pub fn on_window_event(window: &Window, event: &WindowEvent) {
    if window.label() == "settings" && matches!(event, WindowEvent::Destroyed) {
        cancel(&window.state::<Jobs>());
    }
}

struct Active<'a>(&'a Jobs);
impl Drop for Active<'_> {
    fn drop(&mut self) {
        *lock(&self.0.0) = None;
    }
}

fn exchange(
    pipes: Option<(std::process::ChildStdin, std::process::ChildStdout)>,
    input: &[u8],
    task: &Process,
    wait: bool,
) -> Result<Reply, &'static str> {
    let (mut stdin, stdout) = pipes.ok_or("Layanan tidak tersedia.")?;
    stdin.write_all(input).map_err(|_| "Masukan terputus.")?;
    if wait {
        stdin.write_all(b"\n").map_err(|_| "Masukan terputus.")?;
        lock(task).trigger = Some(stdin);
    } else {
        drop(stdin);
    }
    let mut data = Vec::new();
    stdout
        .take(1_000_001)
        .read_to_end(&mut data)
        .map_err(|_| "Layanan terputus.")?;
    if data.len() > 1_000_000 {
        return Err("Hasil terlalu besar.");
    }
    serde_json::from_slice::<Reply>(&data).map_err(|_| "Periksa instalasi layanan suara.")
}

fn finish(
    task: &Process,
    failed: bool,
    signal: &crate::policy::leases::StopSignal,
) -> (bool, Cleanup) {
    let mut state = lock(task);
    let mut cleanup = Cleanup::Confirmed;
    if let Some(mut child) = state.child.take() {
        if failed {
            let _ = child.kill();
        }
        if child.wait().is_err() {
            state.child = Some(child);
            cleanup = Cleanup::Pending;
        }
    }
    (state.stopped || signal.is_set(), cleanup)
}

fn run(app: &AppHandle, request: &Request, jobs: &Jobs, epoch: u64) -> Result<Reply, String> {
    let (feature_id, action) = match request.op {
        Op::Speak | Op::Read => (54, "play"),
        Op::Record | Op::Meeting | Op::Wake | Op::Shortcut | Op::Standby => (61, "start"),
        Op::Enable | Op::Disable | Op::Status => return Ok(shortcut::control(app, request.op)),
        Op::Gemini | Op::Deepseek | Op::Answer => (49, "open"),
        Op::Cancel => {
            if cancel(jobs) != Cleanup::Confirmed {
                return Err("Sedang menghentikan proses…".into());
            }
            return Ok(Reply {
                message: "Dihentikan.".into(),
                text: None,
            });
        }
    };
    if !matches!(request.lang.as_str(), "id" | "en")
        || request.people > 12
        || request.text.len() > 24000
    {
        return Err("Masukan tidak valid.".into());
    }
    let python = option_env!("REVA_PYTHON")
        .map(Path::new)
        .filter(|p| p.is_absolute() && p.is_file())
        .ok_or("Atur REVA_PYTHON saat membangun aplikasi.")?;
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("voice/bridge.py");
    let input = serde_json::to_vec(request).map_err(|_| "Masukan tidak valid.")?;
    let task: Process = Arc::default();
    {
        let mut slot = lock(&jobs.0);
        if jobs.1.load(SeqCst) != epoch {
            return Err("Dihentikan.".into());
        }
        if slot.is_some() {
            return Err("Tunggu proses sebelumnya.".into());
        }
        *slot = Some(task.clone());
    }
    let _active = Active(jobs);
    let core = app.state::<AppCore>();
    let authorized = core
        .authorize_feature(DispatchFeatureRequest {
            feature_id,
            action: action.into(),
            payload: None,
            request_id: "voice".into(),
        })
        .map_err(|e| e.code())?;
    let resource = task.clone();
    let permit = core
        .acquire(&authorized, move || stop(&resource))
        .map_err(|e| e.code())?;
    let signal = permit.stop_signal();
    let mut pipes = None;
    let lease = permit
        .start(|| {
            let mut state = lock(&task);
            if state.stopped || !signal.admit() {
                return Err("cancelled".into());
            }
            let child = state.child.insert(
                Command::new(python)
                    .args(["-I", "-B", "-X", "utf8"])
                    .arg(script)
                    .creation_flags(0x0800_0000)
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .spawn()
                    .map_err(|_| "startup")?,
            );
            pipes = Some((
                child.stdin.take().ok_or("stdin")?,
                child.stdout.take().ok_or("stdout")?,
            ));
            drop(state);
            Ok(())
        })
        .map_err(|_| "Gagal memulai layanan suara.")?;
    let outcome = exchange(
        pipes,
        &input,
        &task,
        matches!(request.op, Op::Wake | Op::Standby),
    );
    let (cancelled, cleanup) = finish(&task, outcome.is_err(), &signal);
    core.release(lease, cleanup);
    if cancelled {
        return Err("Dihentikan.".into());
    }
    outcome.map_err(str::to_owned)
}

#[tauri::command]
pub async fn voice_action(window: WebviewWindow, request: Request) -> Result<Reply, String> {
    if window.label() != "settings" {
        return Err("Akses ditolak.".into());
    }
    if matches!(request.op, Op::Enable | Op::Disable | Op::Status) {
        return Ok(shortcut::control(window.app_handle(), request.op));
    }
    let epoch = window.state::<Jobs>().1.load(SeqCst);
    if !matches!(request.op, Op::Cancel) {
        shortcut::interrupt_manual(window.app_handle());
    }
    tauri::async_runtime::spawn_blocking(move || {
        if window.get_webview_window("settings").is_none() {
            return Err("Panel ditutup.".into());
        }
        run(
            window.app_handle(),
            &request,
            &window.state::<Jobs>(),
            epoch,
        )
    })
    .await
    .map_err(|_| "Layanan terhenti.")?
}

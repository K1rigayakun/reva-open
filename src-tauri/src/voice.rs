//! Only the settings `WebView` may request these fixed operations. Credentials never cross IPC.
pub mod display;
mod journal;
pub mod shortcut;
mod tabs;

use std::io::{BufRead, BufReader, Read, Write};
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering::SeqCst};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter as _, Manager as _, WebviewWindow, Window, WindowEvent};

use crate::app::AppCore;
use crate::error::ErrorCode as _;
use crate::policy::leases::Cleanup;
use crate::registry::DispatchFeatureRequest;

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Op {
    Meeting,
    Speak,
    Assistant,
    Gemini,
    Deepseek,
    Cancel,
    Enable,
    Disable,
    Status,
    Dismiss,
    Note,
    Journal,
    #[serde(skip_deserializing)]
    SaveNote,
    #[serde(skip_deserializing)]
    ShowJournal,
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
    people: i8,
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

pub fn current_turn(app: &AppHandle, typed: bool, turn: u64) -> bool {
    if typed {
        app.state::<Jobs>().1.load(SeqCst) == turn
    } else {
        shortcut::current_capture(app, turn)
    }
}

pub fn on_window_event(window: &Window, event: &WindowEvent) {
    if window.label() == "settings"
        && matches!(
            event,
            WindowEvent::Destroyed | WindowEvent::CloseRequested { .. }
        )
    {
        crate::island_tools::cancel_account();
        crate::island_tools::reader::clear_sources();
        cancel(&window.state::<Jobs>());
        let _ = window.emit_to("island", "assistant:open", "");
    }
}

struct Active<'a>(&'a Jobs);
impl Drop for Active<'_> {
    fn drop(&mut self) {
        *lock(&self.0.0) = None;
    }
}

fn exchange(
    app: &AppHandle,
    pipes: Option<(std::process::ChildStdin, std::process::ChildStdout)>,
    input: &[u8],
    task: &Process,
    request: &Request,
) -> Result<Reply, &'static str> {
    let (mut stdin, stdout) = pipes.ok_or("Layanan tidak tersedia.")?;
    stdin.write_all(input).map_err(|_| "Masukan terputus.")?;
    if matches!(request.op, Op::Wake | Op::Standby) {
        stdin.write_all(b"\n").map_err(|_| "Masukan terputus.")?;
        lock(task).trigger = Some(stdin);
    } else {
        drop(stdin);
    }
    let mut stream = BufReader::new(stdout.take(1_000_001));
    let mut data = Vec::new();
    loop {
        data.clear();
        if stream
            .read_until(b'\n', &mut data)
            .map_err(|_| "Layanan terputus.")?
            == 0
        {
            return Err("Layanan terputus.");
        }
        if lock(task).stopped {
            return Err("Dihentikan.");
        }
        let stage = match data.as_slice() {
            b"!armed\n" if matches!(request.op, Op::Wake) => {
                shortcut::armed(app, true);
                continue;
            }
            b"!playing\n" if matches!(request.op, Op::Read) => {
                // Serialize the start event with cancellation. A late audio marker
                // must not reactivate the animation after the microphone took over.
                let playback = lock(task);
                if playback.stopped {
                    return Err("Dihentikan.");
                }
                shortcut::playing(app, true);
                drop(playback);
                shortcut::present(app, &request.text, || !lock(task).stopped);
                continue;
            }
            b"!listening\n" => "Mendengarkan…",
            b"!transcribing\n" => "Menyalin ucapan…",
            _ => break,
        };
        shortcut::recording(app);
        shortcut::tell(app, stage);
    }
    if data.len() > 1_000_000 || stream.get_ref().limit() == 0 {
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

static NEXT_JOB: AtomicU64 = AtomicU64::new(1);

fn run(app: &AppHandle, mut request: Request, jobs: &Jobs, epoch: u64) -> Result<Reply, String> {
    journal::route(&mut request)?;
    if matches!(request.op, Op::Meeting) {
        request.people = -1;
        request.text = if app
            .state::<AppCore>()
            .settings_snapshot()
            .granted_permissions
            .contains(&crate::domain::feature::PermissionKind::LocalFilesOrStorage)
            && request.text == "latest"
        {
            "latest".to_owned()
        } else if request.text == "voice-note" {
            "voice-note".to_owned()
        } else {
            String::new()
        };
    }
    let (feature_id, action) = match request.op {
        Op::Journal | Op::ShowJournal => (236, "open"),
        Op::SaveNote => (236, "save"),
        Op::Note | Op::Dismiss => return Err("Masukan tidak valid.".into()),
        Op::Speak | Op::Read => (54, "play"),
        Op::Meeting | Op::Wake | Op::Shortcut | Op::Standby => (61, "start"),
        Op::Enable | Op::Disable | Op::Status => return Ok(shortcut::control(app, request.op)),
        Op::Gemini | Op::Assistant | Op::Deepseek | Op::Answer => (49, "open"),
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
        || !(-1..=12).contains(&request.people)
        || (request.people != 0 && !matches!(request.op, Op::Meeting))
        || request.text.len() > 24000
    {
        return Err("Masukan tidak valid.".into());
    }
    execute_job(app, &request, jobs, epoch, feature_id, action)
}

fn execute_job(
    app: &AppHandle,
    request: &Request,
    jobs: &Jobs,
    epoch: u64,
    feature_id: u32,
    action: &str,
) -> Result<Reply, String> {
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
            request_id: format!("voice-{}", NEXT_JOB.fetch_add(1, SeqCst)),
        })
        .map_err(|e| e.code())?;
    let confirmation = matches!(request.op, Op::SaveNote)
        .then(|| journal::confirm(&core, &authorized, &request.text))
        .transpose()?;
    let resource = task.clone();
    let permit = core
        .acquire(&authorized, move || stop(&resource))
        .map_err(|e| e.code())?;
    let signal = permit.stop_signal();
    let mut pipes = None;
    let mut admission = None;
    let lease = permit
        .start(|| {
            if let Some((stamp, operation)) = confirmation {
                if lock(&task).stopped || !signal.admit() {
                    return Err("cancelled".into());
                }
                admission = Some(
                    core.admit_confirmed(&authorized, stamp, &operation)
                        .map_err(|_| "Persetujuan tidak berlaku.")?,
                );
            }
            let mut state = lock(&task);
            if state.stopped || !signal.admit() {
                return Err("cancelled".into());
            }
            let child = state.child.insert(
                Command::new(python)
                    .env("REVA_ISLAND_V2", "1")
                    .env("REVA_VOICE_EVENTS", "2")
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
    let outcome = exchange(app, pipes, &input, &task, request);
    let (cancelled, cleanup) = finish(&task, outcome.is_err(), &signal);
    drop(admission);
    core.release(lease, cleanup);
    if cancelled {
        return Err("Dihentikan.".into());
    }
    let mut reply = outcome.map_err(str::to_owned)?;
    if matches!(request.op, Op::ShowJournal) {
        if let Some(notes) = reply.text.take() {
            display::transcript(app, &notes).map_err(|_| "Transkrip belum tersedia.")?;
        }
    }
    Ok(reply)
}

#[tauri::command]
pub async fn voice_action(window: WebviewWindow, request: Request) -> Result<Reply, String> {
    if window.label() != "settings" {
        return Err("Akses ditolak.".into());
    }
    if matches!(request.op, Op::Dismiss) {
        crate::island_tools::cancel_account();
        window
            .hide()
            .map_err(|_| "Panel belum ditutup.".to_owned())?;
        let _ = window.emit_to("island", "assistant:open", "");
        return Ok(Reply {
            message: String::new(),
            text: None,
        });
    }
    if matches!(request.op, Op::Enable | Op::Disable | Op::Status) {
        return Ok(shortcut::control(window.app_handle(), request.op));
    }
    let epoch = window.state::<Jobs>().1.load(SeqCst);
    if !matches!(request.op, Op::Cancel) {
        shortcut::interrupt_manual(window.app_handle())?;
    }
    tauri::async_runtime::spawn_blocking(move || {
        if window.get_webview_window("settings").is_none() {
            return Err("Panel ditutup.".into());
        }
        let summary = matches!(request.op, Op::Assistant)
            && crate::island_tools::reader::summary_request(&request.text);
        let show = matches!(request.op, Op::Gemini | Op::Deepseek | Op::Assistant);
        let policy = window.state::<AppCore>().revocations(49);
        let result = run(window.app_handle(), request, &window.state::<Jobs>(), epoch);
        if show {
            if let Ok(Reply {
                text: Some(text),
                message,
            }) = &result
            {
                if !text.trim().is_empty()
                    && message != "REVA_DOCUMENT"
                    && message != "Catatan lokal"
                    && message != "Tampilkan saja"
                {
                    let app = window.app_handle();
                    if summary
                        && crate::island_tools::reader::show_answer(
                            app,
                            text,
                            crate::island_tools::reader::Origin::Typed(epoch),
                            policy,
                        )
                    {
                        return Ok(Reply {
                            message: "REVA_READER".into(),
                            text: None,
                        });
                    }
                    if !current_turn(app, true, epoch)
                        || window.state::<AppCore>().revocations(49) != policy
                    {
                        return Err("Dibatalkan.".into());
                    }
                    if !summary {
                        let _ =
                            display::transcript_if(app, text, || current_turn(app, true, epoch));
                    }
                }
            }
        }
        result
    })
    .await
    .map_err(|_| "Layanan terhenti.")?
}

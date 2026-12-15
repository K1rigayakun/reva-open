//! Global keyboard chord. Only the native service may request hands-free operations.
use super::{Jobs, Op, Reply, Request, cancel, lock, run, trigger};
use crate::app::AppCore;
use crate::platform::windows::compat::{Capability, require};
use std::{
    sync::atomic::{AtomicBool, Ordering::SeqCst},
    thread,
    time::{Duration, Instant},
};
use tauri::{AppHandle, Emitter as _, Manager as _};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VIRTUAL_KEY, VK_CONTROL, VK_ESCAPE, VK_LBUTTON, VK_LWIN, VK_MENU, VK_N, VK_R,
    VK_RBUTTON, VK_RWIN, VK_SHIFT, VK_V,
};

#[derive(Default)]
struct Control {
    enabled: AtomicBool,
    busy: AtomicBool,
    available: AtomicBool,
    in_turn: AtomicBool,
    armed: AtomicBool,
    shown: AtomicBool,
    failure: std::sync::Mutex<Option<String>>,
    exiting: AtomicBool,
    requested: AtomicBool,
    capture: Jobs,
    playback: Jobs,
    narrating: AtomicBool,
}

fn down(key: VIRTUAL_KEY) -> bool {
    // SAFETY: Read just the high bit for this chord and its modifiers.
    unsafe { GetAsyncKeyState(i32::from(key.0)) < 0 }
}

pub(super) fn tell(app: &AppHandle, message: &str) {
    let _ = app.emit_to("island", "voice:state", message);
    let _ = app.emit_to("settings", "voice:state", message);
}

pub(super) fn armed(app: &AppHandle, ready: bool) {
    let state = app.state::<Control>();
    let ready = ready && state.enabled.load(SeqCst);
    if ready {
        *lock(&state.failure) = None;
    }
    if state.armed.swap(ready, SeqCst) != ready {
        let _ = app.emit_to("island", "voice:armed", ready);
        let _ = app.emit_to("settings", "voice:wake", ());
    }
}

pub(super) fn playing(app: &AppHandle, active: bool) {
    for label in ["island", "transcript"] {
        let _ = app.emit_to(label, "voice:playing", active);
    }
}

fn stop_speech(app: &AppHandle) {
    let state = app.state::<Control>();
    cancel(&state.playback);
    if state.narrating.swap(false, SeqCst) {
        playing(app, false);
    }
}

pub(super) fn recording(app: &AppHandle) {
    let state = app.state::<Control>();
    if !state.in_turn.swap(true, SeqCst) {
        stop_speech(app);
        armed(app, false);
        let _ = app.emit_to("island", "voice:reply", "");
    }
}

pub(super) fn current_capture(app: &AppHandle, turn: u64) -> bool {
    let state = app.state::<Control>();
    state.capture.1.load(SeqCst) == turn && !state.exiting.load(SeqCst)
}

pub(super) fn present(app: &AppHandle, answer: &str, active: impl Fn() -> bool) {
    let state = app.state::<Control>();
    let valid = || active() && state.narrating.load(SeqCst) && !state.exiting.load(SeqCst);
    if !valid() || state.shown.swap(true, SeqCst) {
        return;
    }
    let _ = app.emit_to("island", "voice:reply", answer);
    let _ = super::display::transcript_if(app, answer, valid);
}

fn set_listening(app: &AppHandle, value: bool) {
    let state = app.state::<Control>();
    state
        .enabled
        .store(value && state.available.load(SeqCst), SeqCst);
    cancel(&state.capture);
    stop_speech(app);
    armed(app, false);
    *lock(&state.failure) = None;
    let _ = app.emit_to("settings", "voice:wake", ());
}

pub(super) fn interrupt_manual(app: &AppHandle) -> Result<(), String> {
    let state = app.state::<Control>();
    if state.in_turn.load(SeqCst) {
        return Err("REVA masih memproses perintah suara.".into());
    }
    cancel(&state.capture);
    stop_speech(app);
    armed(app, false);
    Ok(())
}

pub(super) fn control(app: &AppHandle, op: Op) -> Reply {
    let state = app.state::<Control>();
    match op {
        Op::Enable => set_listening(app, true),
        Op::Disable => set_listening(app, false),
        _ => {}
    }
    let enabled = state.enabled.load(SeqCst);
    let message = if !state.available.load(SeqCst) {
        "Pintasan tidak tersedia"
    } else if state.armed.load(SeqCst) {
        "Siap mendengarkan"
    } else if enabled {
        "Menyiapkan mikrofon…"
    } else {
        "Alt + R + V"
    };
    if matches!(op, Op::Enable | Op::Disable) {
        tell(app, message);
    }
    Reply {
        message: lock(&state.failure)
            .clone()
            .unwrap_or_else(|| message.into()),
        text: Some(enabled.to_string()),
    }
}

fn narrate(app: &AppHandle, answer: String, turn_epoch: u64) {
    let state = app.state::<Control>();
    let epoch = state.playback.1.load(SeqCst);
    if state.capture.1.load(SeqCst) != turn_epoch || state.exiting.load(SeqCst) {
        return;
    }
    state.shown.store(false, SeqCst);
    state.narrating.store(true, SeqCst);
    let handle = app.clone();
    let _speaker = tauri::async_runtime::spawn_blocking(move || {
        let state = handle.state::<Control>();
        let request = Request {
            op: Op::Read,
            lang: "id".into(),
            people: 0,
            text: answer.clone(),
        };
        let result = run(&handle, request, &state.playback, epoch);
        if state.playback.1.load(SeqCst) != epoch || state.exiting.load(SeqCst) {
            return;
        }
        if !state.shown.load(SeqCst) {
            present(&handle, &answer, || state.playback.1.load(SeqCst) == epoch);
        }
        if state.playback.1.load(SeqCst) != epoch {
            return;
        }
        state.narrating.store(false, SeqCst);
        if !matches!(result,Ok(Reply{message,..}) if message.ends_with("Selesai diputar.")) {
            let _ = handle.emit_to(
                "island",
                "voice:warning",
                "Suara tidak tersedia. Jawaban ditampilkan sebagai teks.",
            );
        }
        playing(&handle, false);
    });
}

fn turn(app: &AppHandle, mode: Op, epoch: u64) -> Result<(), String> {
    let state = app.state::<Control>();
    let execute = |op, text| {
        if state.exiting.load(SeqCst) || state.capture.1.load(SeqCst) != epoch {
            return Err("Dihentikan.".to_owned());
        }
        let request = Request {
            op,
            lang: "id".into(),
            people: 0,
            text,
        };
        run(app, request, &state.capture, epoch)
    };
    let spoken = execute(mode, String::new())?;
    let Some(prompt) = spoken.text else {
        if matches!(
            spoken.message.as_str(),
            "Tidak ada perintah." | "Dibatalkan."
        ) {
            tell(app, &spoken.message);
            return Ok(());
        }
        return Err(spoken.message);
    };
    tell(app, "Sedang memproses…");
    if crate::island_tools::spoken(app, &prompt) {
        tell(app, "Membuka hasil…");
        return Ok(());
    }
    let summary = crate::island_tools::reader::summary_request(&prompt);
    let policy = app.state::<crate::app::AppCore>().revocations(49);
    let reply = execute(Op::Answer, prompt)?;
    if !current_capture(app, epoch) {
        return Ok(());
    }
    let private = reply.message == "Tampilkan saja";
    let Some(answer) = reply.text else {
        tell(app, &reply.message);
        return Ok(());
    };
    if reply.message == "REVA_DOCUMENT" {
        if crate::island_tools::spoken(app, &answer) {
            tell(app, "Membuka hasil…");
        }
        return Ok(());
    }
    if private {
        let _ = super::display::transcript_if(app, &answer, || current_capture(app, epoch));
        tell(app, "Jawaban ditampilkan tanpa suara.");
        return Ok(());
    }
    if summary
        && state.capture.1.load(SeqCst) == epoch
        && reply.message != "Catatan lokal"
        && crate::island_tools::reader::show_answer(
            app,
            &answer,
            crate::island_tools::reader::Origin::Spoken(epoch),
            policy,
        )
    {
        narrate(app, "Ini ringkasan yang kamu minta.".into(), epoch);
    } else {
        narrate(app, answer, epoch);
    }
    Ok(())
}

fn handle_error(app: &AppHandle, mode: Op, error: &str) {
    if matches!(mode, Op::Standby) && error.starts_with("dispatch/") {
        return;
    }
    armed(app, false);
    if matches!(mode, Op::Wake) && !app.state::<Control>().in_turn.load(SeqCst) {
        let reason = match error {
            "dispatch/safe-mode-blocked" => "Menunggu pemeriksaan Windows…",
            "dispatch/permission-required" | "dispatch/feature-disabled" => {
                "Izin suara belum lengkap."
            }
            "Dihentikan." => "Memulihkan mikrofon…",
            _ => error,
        };
        let state = app.state::<Control>();
        let mut failure = lock(&state.failure);
        if failure.as_deref() != Some(reason) {
            *failure = Some(reason.to_owned());
            drop(failure);
            let _ = app.emit_to("settings", "voice:wake", ());
        }
        return;
    }
    if error.starts_with("dispatch/") {
        tell(app, "Periksa izin sesi dan mode aman");
        if matches!(mode, Op::Shortcut) {
            let _ = app.emit_to(
                "island",
                "assistant:request",
                crate::commands::Surface::Voice,
            );
        }
    } else {
        tell(app, error);
    }
}

#[tauri::command]
pub async fn island_microphone(
    window: tauri::WebviewWindow,
    cancel: bool,
) -> Result<(), &'static str> {
    if window.label() != "island" {
        return Err("Akses ditolak.");
    }
    let state = window.state::<Control>();
    if cancel {
        state.requested.store(false, SeqCst);
        stop_speech(window.app_handle());
        if state.in_turn.load(SeqCst) {
            super::cancel(&state.capture);
        }
        tell(window.app_handle(), "Dibatalkan.");
    } else if state.available.load(SeqCst) {
        state.requested.store(true, SeqCst);
    } else {
        return Err("Mikrofon belum siap.");
    }
    Ok(())
}

fn launch(app: &AppHandle, triggered: bool, listening: bool, epoch: u64) {
    let state = app.state::<Control>();
    let configured = app
        .state::<AppCore>()
        .settings_snapshot()
        .enabled_feature_ids
        .contains(&61);
    if triggered || configured {
        let mode = if triggered {
            Op::Shortcut
        } else if listening {
            Op::Wake
        } else {
            Op::Standby
        };
        if triggered {
            tell(app, "Membuka mikrofon…");
        }
        state.busy.store(true, SeqCst);
        let handle = app.clone();
        let _worker = tauri::async_runtime::spawn_blocking(move || {
            let state = handle.state::<Control>();
            if let Err(error) = turn(&handle, mode, epoch) {
                if state.capture.1.load(SeqCst) == epoch && !state.exiting.load(SeqCst) {
                    handle_error(&handle, mode, &error);
                }
            }
            armed(&handle, false);
            state.in_turn.store(false, SeqCst);
            state.busy.store(false, SeqCst);
        });
    }
}

fn poll(app: &AppHandle) {
    let state = app.state::<Control>();
    let mut latched = true;
    let mut note_held = true;
    let mut escaping = true;
    let mut mouse_down = true;
    let mut reveal = std::env::args_os()
        .any(|arg| arg == "--show-menu")
        .then(|| Instant::now() + Duration::from_millis(1700));
    let mut observer = super::display::Observer::new();
    let mut retry = Instant::now();
    while !state.exiting.load(SeqCst) {
        observer.sample(app);
        if reveal.is_some_and(|due| Instant::now() >= due) {
            reveal = None;
            let _ = app.emit_to("island", "island:reveal", ());
        }
        let mouse = down(VK_LBUTTON) || down(VK_RBUTTON);
        if mouse && !mouse_down && super::display::outside_app() {
            let _ = app.emit_to("island", "island:outside", ());
        }
        mouse_down = mouse;
        let escape = down(VK_ESCAPE);
        if escape && !escaping {
            let _ = app.emit_to("island", "island:escape", ());
            if state.in_turn.load(SeqCst) {
                cancel(&state.capture);
                tell(app, "Dibatalkan.");
            }
            stop_speech(app);
            super::display::dismiss_reply(app);
        }
        escaping = escape;
        let alt = down(VK_MENU);
        let note = !alt && down(VK_CONTROL) && down(VK_SHIFT) && down(VK_N);
        if note && !note_held && !down(VK_LWIN) && !down(VK_RWIN) {
            let _ = app.emit_to(
                "island",
                "assistant:request",
                crate::commands::Surface::Notes,
            );
        }
        note_held = note;
        let pressed = alt && down(VK_R) && down(VK_V);
        let triggered = pressed
            && !latched
            && !down(VK_CONTROL)
            && !down(VK_SHIFT)
            && !down(VK_LWIN)
            && !down(VK_RWIN);
        let triggered = triggered || state.requested.swap(false, SeqCst);
        latched = pressed;
        if triggered {
            stop_speech(app);
        }
        let epoch = state.capture.1.load(SeqCst);
        let listening = state.enabled.load(SeqCst);
        let manual = lock(&app.state::<Jobs>().0).is_some();
        if triggered && state.busy.load(SeqCst) && !manual {
            if trigger(&state.capture) {
                tell(app, "Membuka mikrofon…");
            } else if state.in_turn.load(SeqCst) {
                tell(app, "Perintah masih diproses.");
            } else {
                state.requested.store(true, SeqCst);
            }
        } else if !manual && !state.busy.load(SeqCst) && (triggered || Instant::now() >= retry) {
            retry = Instant::now()
                + Duration::from_millis(if lock(&state.failure).is_some() {
                    2500
                } else {
                    650
                });
            launch(app, triggered, listening, epoch);
        }
        thread::sleep(Duration::from_millis(if alt { 10 } else { 24 }));
    }
}

pub fn start(app: &AppHandle) -> std::io::Result<()> {
    app.manage(Control {
        enabled: AtomicBool::new(true),
        ..Control::default()
    });
    if require(Capability::VoiceShortcut).is_err() {
        return Ok(());
    }
    let handle = app.clone();
    thread::Builder::new()
        .name("reva-voice-keys".into())
        .spawn(move || poll(&handle))?;
    app.state::<Control>().available.store(true, SeqCst);
    Ok(())
}

pub fn shutdown(app: &AppHandle) {
    let state = app.state::<Control>();
    state.exiting.store(true, SeqCst);
    set_listening(app, false);
}

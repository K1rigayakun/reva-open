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
    GetAsyncKeyState, VIRTUAL_KEY, VK_CONTROL, VK_ESCAPE, VK_LWIN, VK_MENU, VK_N, VK_R, VK_RWIN,
    VK_SHIFT, VK_V,
};

#[derive(Default)]
struct Control {
    enabled: AtomicBool,
    busy: AtomicBool,
    available: AtomicBool,
    in_turn: AtomicBool,
    manual_recording: AtomicBool,
    exiting: AtomicBool,
    requested: AtomicBool,
    capture: Jobs,
}

fn down(key: VIRTUAL_KEY) -> bool {
    // SAFETY: Read just the high bit for this chord and its modifiers.
    unsafe { GetAsyncKeyState(i32::from(key.0)) < 0 }
}

pub(super) fn tell(app: &AppHandle, message: &str) {
    let _ = app.emit_to("island", "voice:state", message);
    let _ = app.emit_to("settings", "voice:state", message);
}

pub(super) fn recording(app: &AppHandle, manual: bool, active: bool) {
    let state = app.state::<Control>();
    if active {
        super::display::dismiss_reply(app);
    }
    if manual {
        state.manual_recording.store(active, SeqCst);
    } else {
        state.in_turn.store(active, SeqCst);
    }
}

fn set_listening(app: &AppHandle, value: bool) {
    let state = app.state::<Control>();
    state
        .enabled
        .store(value && state.available.load(SeqCst), SeqCst);
    cancel(&state.capture);
    let _ = app.emit_to("island", "voice:armed", state.enabled.load(SeqCst));
    let _ = app.emit_to("settings", "voice:wake", ());
}

pub(super) fn interrupt_manual(app: &AppHandle) {
    set_listening(app, false);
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
    } else if enabled {
        "Menyiapkan Hey Reva…"
    } else {
        "Alt + R + V"
    };
    if matches!(op, Op::Enable | Op::Disable) {
        tell(app, message);
    }
    Reply {
        message: message.into(),
        text: Some(enabled.to_string()),
    }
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
    let reply = execute(Op::Answer, prompt)?;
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
    let _ = app.emit_to("settings", "voice:answer", &answer);
    if private {
        tell(app, "Jawaban pribadi tersedia di panel.");
        return Ok(());
    }
    let _ = app.emit_to("island", "voice:reply", &answer);
    if answer.chars().count() > 100 || answer.contains('\n') {
        let _ = super::display::transcript(app, &answer);
    }
    tell(app, "Membacakan jawaban…");
    let result = execute(Op::Read, answer.chars().take(295).collect())?;
    tell(app, &result.message);
    Ok(())
}

fn handle_error(app: &AppHandle, mode: Op, error: &str) {
    if matches!(mode, Op::Standby) && error.starts_with("dispatch/") {
        return;
    }
    set_listening(app, false);
    if error.starts_with("dispatch/") {
        tell(app, "Periksa izin sesi dan mode aman");
        if matches!(mode, Op::Shortcut) {
            let show = app.clone();
            let _open = tauri::async_runtime::spawn(async move {
                let _ = crate::commands::open_settings_window(
                    show,
                    Some(crate::commands::Surface::Voice),
                )
                .await;
            });
        }
    } else {
        tell(app, error);
    }
}

#[tauri::command]
#[expect(
    clippy::needless_pass_by_value,
    reason = "Tauri injects an owned WebviewWindow"
)]
pub fn island_microphone(window: tauri::WebviewWindow, cancel: bool) -> Result<(), &'static str> {
    if window.label() != "island" {
        return Err("Akses ditolak.");
    }
    let state = window.state::<Control>();
    if cancel {
        state.requested.store(false, SeqCst);
        if state.in_turn.load(SeqCst) {
            super::cancel(&state.capture);
        }
        if state.manual_recording.load(SeqCst) {
            super::cancel(&window.state::<Jobs>());
        }
        tell(window.app_handle(), "Dibatalkan.");
    } else if state.available.load(SeqCst) {
        state.requested.store(true, SeqCst);
    } else {
        return Err("Mikrofon belum siap.");
    }
    Ok(())
}

fn poll(app: &AppHandle) {
    let state = app.state::<Control>();
    let mut latched = true;
    let mut note_held = true;
    let mut escaping = true;
    let mut observer = super::display::Observer::new();
    let mut retry = Instant::now();
    while !state.exiting.load(SeqCst) {
        observer.sample(app);
        let escape = down(VK_ESCAPE);
        if escape && !escaping {
            let _ = app.emit_to("island", "island:escape", ());
            super::display::dismiss_reply(app);
            if state.in_turn.load(SeqCst) {
                cancel(&state.capture);
                tell(app, "Dibatalkan.");
            }
            if state.manual_recording.load(SeqCst) {
                cancel(&app.state::<Jobs>());
                tell(app, "Dibatalkan.");
            }
        }
        escaping = escape;
        let alt = down(VK_MENU);
        let note = !alt && down(VK_CONTROL) && down(VK_SHIFT) && down(VK_N);
        if note && !note_held && !down(VK_LWIN) && !down(VK_RWIN) {
            let copy = app.clone();
            tauri::async_runtime::spawn(async move {
                let _ = crate::commands::open_settings_window(
                    copy,
                    Some(crate::commands::Surface::Notes),
                )
                .await;
            });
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
        let epoch = state.capture.1.load(SeqCst);
        let listening = state.enabled.load(SeqCst);
        let manual = lock(&app.state::<Jobs>().0).is_some();
        if triggered && state.busy.load(SeqCst) && !manual {
            if trigger(&state.capture) {
                tell(app, "Membuka mikrofon…");
            } else {
                tell(app, "Tunggu sampai REVA siap.");
            }
        } else if !manual && !state.busy.load(SeqCst) && (triggered || Instant::now() >= retry) {
            retry = Instant::now() + Duration::from_millis(1200);
            let configured = app
                .state::<AppCore>()
                .settings_snapshot()
                .enabled_feature_ids
                .contains(&61);
            if triggered || listening || configured {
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
                if listening && !triggered {
                    let _ = app.emit_to("island", "voice:armed", true);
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
                    state.in_turn.store(false, SeqCst);
                    state.busy.store(false, SeqCst);
                });
            }
        }
        thread::sleep(Duration::from_millis(if alt { 10 } else { 24 }));
    }
}

pub fn start(app: &AppHandle) -> std::io::Result<()> {
    app.manage(Control::default());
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

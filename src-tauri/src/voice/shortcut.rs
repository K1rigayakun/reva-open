//! Native-only voice triggers. A renderer cannot synthesize a shortcut request.
use super::{Jobs, Op, Reply, Request, cancel, lock, run};
use std::{
    sync::atomic::{AtomicBool, Ordering::SeqCst},
    thread,
    time::Duration,
};
use tauri::{AppHandle, Emitter as _, Manager as _};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VIRTUAL_KEY, VK_CONTROL, VK_LWIN, VK_MENU, VK_R, VK_RWIN, VK_SHIFT, VK_V,
};

#[derive(Default)]
struct Control {
    enabled: AtomicBool,
    busy: AtomicBool,
    queued: AtomicBool,
    exiting: AtomicBool,
    capture: Jobs,
}

fn down(key: VIRTUAL_KEY) -> bool {
    // SAFETY: Read only the current high bit of the shortcut and its modifiers.
    unsafe { GetAsyncKeyState(i32::from(key.0)) < 0 }
}

fn tell(app: &AppHandle, message: &str) {
    let _ = app.emit_to("island", "voice:state", message);
    let _ = app.emit_to("settings", "voice:state", message);
}

fn set_listening(app: &AppHandle, value: bool) {
    let state = app.state::<Control>();
    state.enabled.store(value, SeqCst);
    if !value {
        state.queued.store(false, SeqCst);
        cancel(&state.capture);
    }
    let _ = app.emit_to("settings", "voice:wake", value);
}

pub(super) fn control(app: &AppHandle, op: Op) -> Reply {
    let state = app.state::<Control>();
    match op {
        Op::Enable => set_listening(app, true),
        Op::Disable => set_listening(app, false),
        _ => {}
    }
    let enabled = state.enabled.load(SeqCst);
    let message = if enabled {
        "Hey Reva · lokal"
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

fn turn(app: &AppHandle, triggered: bool) -> Result<(), String> {
    let state = app.state::<Control>();
    let execute = |op, text| {
        if state.exiting.load(SeqCst)
            || state.queued.load(SeqCst)
            || (!triggered && !state.enabled.load(SeqCst))
        {
            return Err("Dihentikan.".to_owned());
        }
        let request = Request {
            op,
            lang: "id".into(),
            people: 0,
            text,
        };
        run(app, &request, &state.capture)
    };
    let spoken = execute(
        if triggered { Op::Shortcut } else { Op::Wake },
        String::new(),
    )?;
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
    let reply = execute(Op::Answer, prompt)?;
    let answer = reply.text.ok_or(reply.message)?;
    let _ = app.emit_to("settings", "voice:answer", &answer);
    tell(app, "Membacakan jawaban…");
    let text = answer.chars().take(295).collect();
    let result = execute(Op::Read, text)?;
    tell(app, &result.message);
    Ok(())
}

fn poll(app: &AppHandle) {
    let state = app.state::<Control>();
    let mut latched = false;
    let mut first = true;
    while !state.exiting.load(SeqCst) {
        let alt = down(VK_MENU);
        let pressed = alt && down(VK_R) && down(VK_V);
        let triggered = pressed
            && !latched
            && !first
            && !down(VK_CONTROL)
            && !down(VK_SHIFT)
            && !down(VK_LWIN)
            && !down(VK_RWIN);
        first = false;
        latched = pressed;
        let listening = state.enabled.load(SeqCst);
        let manual = lock(&app.state::<Jobs>().0).is_some();
        if triggered && listening && !manual && state.busy.load(SeqCst) {
            state.queued.store(true, SeqCst);
            cancel(&state.capture);
        }
        if manual && listening {
            set_listening(app, false);
            tell(app, "Panggilan suara dijeda untuk tugas manual");
        }
        let triggered = triggered || (!state.busy.load(SeqCst) && state.queued.swap(false, SeqCst));
        if !manual && (triggered || listening) && !state.busy.swap(true, SeqCst) {
            let handle = app.clone();
            tell(
                app,
                if triggered {
                    "Membuka mikrofon…"
                } else {
                    "Hey Reva · lokal"
                },
            );
            let _worker = tauri::async_runtime::spawn_blocking(move || {
                if let Err(err) = turn(&handle, triggered) {
                    if handle.state::<Control>().queued.load(SeqCst) {
                        handle.state::<Control>().busy.store(false, SeqCst);
                        return;
                    }
                    set_listening(&handle, false);
                    if err.starts_with("dispatch/") {
                        tell(&handle, "Periksa izin sesi dan mode aman");
                        if triggered {
                            let show = handle.clone();
                            let _open = tauri::async_runtime::spawn(async move {
                                let _ = crate::commands::open_settings_window(show).await;
                            });
                        }
                    } else {
                        tell(&handle, &err);
                    }
                }
                handle.state::<Control>().busy.store(false, SeqCst);
            });
        } else if triggered && !manual && !listening {
            tell(app, "Selesaikan atau hentikan proses suara dahulu");
        }
        thread::sleep(Duration::from_millis(if alt { 12 } else { 32 }));
    }
}

pub fn start(app: &AppHandle) -> std::io::Result<()> {
    use crate::platform::windows::compat::{Capability, require};
    app.manage(Control::default());
    if require(Capability::VoiceShortcut).is_err() {
        return Ok(());
    }
    let handle = app.clone();
    thread::Builder::new()
        .name("reva-voice-keys".into())
        .spawn(move || poll(&handle))?;
    Ok(())
}

pub fn shutdown(app: &AppHandle) {
    let state = app.state::<Control>();
    state.exiting.store(true, SeqCst);
    set_listening(app, false);
}

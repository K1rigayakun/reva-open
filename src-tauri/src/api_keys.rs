//! Settings-only commands. The IPC contract has no field for a credential value.
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::SeqCst};

use crate::app::AppCore;
use crate::error::ErrorCode as _;
use crate::platform::windows::{session::Completion, vault};
use crate::policy::action_confirmation::{Ticket, UserApproval};
use crate::registry::{AuthorizedAction, DispatchFeatureRequest};
use tauri::{Manager as _, WebviewWindow};

const PROVIDERS: [(&str, &str); 6] = [
    ("Groq", "GROQ_API_KEY"),
    ("Google Gemini", "GEMINI_API_KEY"),
    ("Fish Audio", "FISH_AUDIO_API_KEY"),
    ("DeepSeek", "DEEPSEEK_API_KEY"),
    ("OpenRouter gratis", "OPENROUTER_FREE_API_KEY"),
    ("OpenRouter berbayar", "OPENROUTER_PAID_API_KEY"),
];
const CHANGED: &str = "Izin atau panel berubah. Buka kembali pengaturan.";
const UNAVAILABLE: &str = "Penyimpanan Windows belum tersedia.";
const STATUS_FAILED: &str = "Status kunci belum dapat diperiksa.";
static ACTIVE: AtomicBool = AtomicBool::new(false);
static NEXT: AtomicU64 = AtomicU64::new(1);

struct Busy;
impl Drop for Busy {
    fn drop(&mut self) {
        ACTIVE.store(false, SeqCst);
    }
}

#[derive(serde::Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
pub enum KeyRequest {
    Status {},
    Enter { provider: String },
}

fn access(core: &AppCore, action: &str) -> Result<AuthorizedAction, &'static str> {
    core.authorize_feature(DispatchFeatureRequest {
        feature_id: 121,
        action: action.to_owned(),
        payload: None,
        request_id: format!("vault-{}", NEXT.fetch_add(1, SeqCst)),
    })
    .map_err(|e| e.code())
}

fn operation(
    window: &WebviewWindow,
    request: KeyRequest,
) -> Result<Vec<(&'static str, bool)>, &'static str> {
    let core = window.state::<AppCore>();
    let action = access(
        &core,
        if matches!(request, KeyRequest::Enter { .. }) {
            "save"
        } else {
            "open"
        },
    )?;
    let session = vault::open(&core, &action).map_err(|_| UNAVAILABLE)?;
    let result = (|| {
        if let KeyRequest::Enter { provider } = request {
            let &(label, key) = PROVIDERS
                .iter()
                .find(|(label, _)| *label == provider)
                .ok_or("Penyedia tidak dikenal.")?;
            let parent = window.hwnd().map_err(|_| CHANGED)?;
            if !window.is_visible().unwrap_or(false) || session.is_stopped() {
                return Err(CHANGED);
            }
            let secret = vault::input::ask(parent, label)?;
            if window.hwnd().ok() != Some(parent) || session.is_stopped() {
                return Err(CHANGED);
            }
            let operation = vault::store_operation(key, secret.bytes()).map_err(|_| UNAVAILABLE)?;
            let pending = core
                .request_confirmation(&action, operation.clone())
                .map_err(|_| CHANGED)?;
            let Some(approval) = UserApproval::prompt_for_key(&pending, parent, label, key) else {
                let _ = core.consume_confirmation(&action, pending.id(), &operation);
                return Err("Dibatalkan. Kunci tidak diubah.");
            };
            if window.hwnd().ok() != Some(parent) || !window.is_visible().unwrap_or(false) {
                let _ = core.consume_confirmation(&action, pending.id(), &operation);
                return Err(CHANGED);
            }
            core.approve_confirmation(pending.id(), approval)
                .map_err(|_| CHANGED)?;
            let ticket = Ticket {
                core: &core,
                action: &action,
                id: pending.id(),
            };
            session
                .store(ticket, key, secret.bytes())
                .map_err(|_| "Penyimpanan belum terverifikasi. Periksa status kunci.")?;
        }
        PROVIDERS
            .iter()
            .map(|&(label, key)| Ok((label, session.is_stored(key).map_err(|_| STATUS_FAILED)?)))
            .collect()
    })();
    if session.close(&core) != Completion::Confirmed {
        return Err(STATUS_FAILED);
    }
    result
}

#[tauri::command]
pub async fn api_keys(
    window: WebviewWindow,
    request: KeyRequest,
) -> Result<Vec<(&'static str, bool)>, &'static str> {
    if window.label() != "settings" {
        return Err("Akses ditolak.");
    }
    if ACTIVE.swap(true, SeqCst) {
        return Err("Tunggu pengaturan kunci selesai.");
    }
    let guard = Busy;
    tauri::async_runtime::spawn_blocking(move || {
        let _busy = guard;
        operation(&window, request)
    })
    .await
    .map_err(|_| UNAVAILABLE)?
}

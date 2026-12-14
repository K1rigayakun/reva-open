//! Local-only quick notes. Only direct input is parsed, never an AI response.
use super::{Op, Request};
use crate::app::{AppCore, ConfirmedStamp};
use crate::policy::action_confirmation::{Operation, UserApproval};
use crate::registry::AuthorizedAction;

const LIMIT: usize = 512;
const INVALID: &str = "Gunakan satu baris pendek tanpa karakter khusus, maksimal 512 byte.";
const STALE: &str = "Persetujuan berakhir atau izin berubah. Catatan tidak disimpan.";

fn strip<'a>(text: &'a str, names: &[&str]) -> Option<&'a str> {
    names.iter().find_map(|name| {
        let (head, tail) = text.split_at_checked(name.len())?;
        (head.eq_ignore_ascii_case(name)
            && (tail.is_empty() || tail.starts_with([' ', ':', ',', '.', '?', '!'])))
        .then(|| tail.trim_start_matches([' ', ':', ',']))
    })
}

fn note(text: &str) -> Result<String, &'static str> {
    let (kind, body) = strip(text, &["keputusan"])
        .map(|body| ("Keputusan", body))
        .or_else(|| strip(text, &["kegiatan", "aktivitas"]).map(|body| ("Kegiatan", body)))
        .unwrap_or_else(|| ("Catatan", strip(text, &["catatan"]).unwrap_or(text)));
    if !body.chars().any(char::is_alphanumeric) {
        return Err("Apa yang perlu dicatat?");
    }
    let entry = format!("{kind}: {body}");
    if entry.len() > LIMIT
        || entry.chars().any(|c| c.is_control() || (c.is_whitespace() && c != ' ')
            || matches!(c, '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}'))
    {
        return Err(INVALID);
    }
    Ok(entry)
}

fn classify(input: &str) -> Option<(Op, &str)> {
    let mut text = input.trim();
    while let Some(rest) = strip(
        text,
        &[
            "hey reva",
            "hei reva",
            "hai reva",
            "halo reva",
            "heyreva",
            "reva",
            "coba",
            "tolong",
            "bantu",
        ],
    ) {
        text = rest;
    }
    if let Some(body) = strip(
        text,
        &["catat", "catatkan", "simpan catatan", "buat catatan"],
    ) {
        return Some((Op::SaveNote, body));
    }
    let rest = strip(
        text,
        &[
            "tampilkan",
            "lihat",
            "buka",
            "cari",
            "carikan",
            "ringkas",
            "rangkum",
            "apa saja",
            "apa",
            "cek",
        ],
    );
    let query = rest.unwrap_or(text);
    if strip(query, &["catatan", "keputusan", "kegiatan"]).is_some()
        && (rest.is_some() || query.to_ascii_lowercase().contains("hari ini"))
    {
        return Some((Op::Journal, query));
    }
    None
}

/// The internal save operation cannot be selected by a serialized IPC enum.
pub(super) fn route(request: &mut Request) -> Result<(), &'static str> {
    let spoken = matches!(request.op, Op::Answer);
    let (op, text) = match request.op {
        Op::Note => (Op::SaveNote, request.text.trim()),
        Op::Journal => (Op::Journal, request.text.trim()),
        Op::Answer | Op::Assistant | Op::Gemini | Op::Deepseek => {
            let Some(intent) = classify(&request.text) else {
                return Ok(());
            };
            intent
        }
        _ => return Ok(()),
    };
    if matches!(op, Op::SaveNote) {
        request.text = note(text)?;
        request.op = Op::SaveNote;
    } else {
        if text.len() > LIMIT {
            return Err("Pencarian terlalu panjang.");
        }
        request.text = text.to_owned();
        request.op = if spoken { Op::ShowJournal } else { Op::Journal };
    }
    Ok(())
}

pub(super) fn confirm(
    core: &AppCore,
    action: &AuthorizedAction,
    text: &str,
) -> Result<(ConfirmedStamp, Operation), &'static str> {
    let operation = Operation::new("journal.append", "Catatan lokal REVA".into(), text.into())
        .map_err(|_| INVALID)?;
    let request = core
        .request_confirmation(action, operation.clone())
        .map_err(|_| STALE)?;
    let Some(approval) = UserApproval::prompt_for_note(&request) else {
        // Spend the unapproved request too, so declines never fill the pending queue.
        let _ = core.consume_confirmation(action, request.id(), &operation);
        return Err("Dibatalkan. Catatan tidak disimpan.");
    };
    core.approve_confirmation(request.id(), approval)
        .map_err(|_| STALE)?;
    let stamp = core
        .consume_confirmation(action, request.id(), &operation)
        .map_err(|_| STALE)?;
    Ok((stamp, operation))
}

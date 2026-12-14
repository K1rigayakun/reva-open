//! SEC-002 at the adapter level: the watch reports clipboard changes and cannot act on them.
//!
//! The clipboard is a fake except in the `plt_` tests. All but the gate test are ignored by
//! default and run through `tools/run_platform_native.ps1`.

use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use anyhow::{Context as _, ensure};

use super::{
    CAUSE_UNKNOWN, ClipboardApi, ClipboardChange, ClipboardWatch, HELD_BY_WINDOW, NativeClipboard,
    OPEN_ATTEMPTS,
};
use crate::platform::windows::PlatformError;
use crate::platform::windows::compat::Capability;
use crate::platform::windows::session::tests::{Bench, CLIPBOARD_FEATURE};
use crate::platform::windows::session::{self, Session};

mod station;

/// What the fake clipboard holds and what was done to it.
#[derive(Debug)]
pub struct Board {
    pub sequence: u32,
    pub text: Result<Option<String>, PlatformError>,
    pub reads: usize,
    pub clears: usize,
    /// Text copied by another application just before the next read opens the clipboard.
    pub copy_before_read: Option<String>,
    /// Copies that land in the middle of the next reads, one per read.
    pub copy_during_read: Vec<Option<String>>,
    /// Whether the window station grants `WINSTA_ACCESSCLIPBOARD`. Without it the sequence
    /// number reads zero, whatever was copied, and every open fails.
    pub access: bool,
    /// Another application that has the clipboard open; every open fails meanwhile.
    pub holder: Option<Holder>,
    /// Pauses of the adapter after which the holder closes the clipboard; `None`: it keeps
    /// it open.
    pub release_after: Option<usize>,
    /// Text another application copies during the next pause between two opens.
    pub copy_on_wait: Option<String>,
    pub opens: usize,
    pub waits: usize,
}

/// How another application opened the clipboard, as `GetOpenClipboardWindow` sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Holder {
    /// `OpenClipboard(window)`: `GetOpenClipboardWindow` returns that window.
    Window,
    /// `OpenClipboard(NULL)`: `GetOpenClipboardWindow` returns NULL, as with no holder.
    Windowless,
}

/// `E_ACCESSDENIED`: what a failed `OpenClipboard` leaves in `GetLastError`, busy or not.
const ACCESS_DENIED: i32 = -2_147_024_891;

/// A clipboard in memory, shared between the test and the adapter under test.
#[derive(Debug, Clone)]
pub struct FakeClipboard(Arc<Mutex<Board>>);

impl FakeClipboard {
    pub fn holding(text: Option<&str>) -> Self {
        Self(Arc::new(Mutex::new(Board {
            sequence: 7,
            text: Ok(text.map(str::to_owned)),
            reads: 0,
            clears: 0,
            copy_before_read: None,
            copy_during_read: Vec::new(),
            access: true,
            holder: None,
            release_after: None,
            copy_on_wait: None,
            opens: 0,
            waits: 0,
        })))
    }

    /// A clipboard nothing was copied to since logon (O-19).
    pub fn fresh_after_logon() -> Self {
        let fake = Self::holding(None);
        fake.board().sequence = 0;
        fake
    }

    pub fn board(&self) -> MutexGuard<'_, Board> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Another application puts something on the clipboard.
    pub fn copy(&self, text: Result<Option<&str>, PlatformError>) {
        let mut board = self.board();
        board.sequence += 1;
        board.text = text.map(|text| text.map(str::to_owned));
    }
}

impl ClipboardApi for FakeClipboard {
    fn sequence(&self) -> u32 {
        let board = self.board();
        if board.access { board.sequence } else { 0 }
    }

    fn access(&self) -> Result<u32, PlatformError> {
        let mut board = self.board();
        board.opens += 1;
        if board.access && board.holder.is_none() {
            return Ok(board.sequence);
        }
        drop(board);
        Err(BUSY_OR_REFUSED)
    }

    // shortcut: a holder window is reported without clipboard access too; not measured, and
    // either answer keeps the start retryable.
    fn held_elsewhere(&self) -> bool {
        self.board().holder == Some(Holder::Window)
    }

    fn wait(&self) {
        let mut board = self.board();
        board.waits += 1;
        if let Some(text) = board.copy_on_wait.take() {
            board.sequence += 1;
            board.text = Ok(Some(text));
        }
        match board.release_after {
            Some(0 | 1) => {
                board.holder = None;
                board.release_after = None;
            }
            Some(left) => board.release_after = Some(left - 1),
            None => {}
        }
    }

    fn read(&self) -> Result<(u32, Option<String>, u32), PlatformError> {
        let mut board = self.board();
        board.reads += 1;
        // A busy clipboard cannot be opened at all.
        if let Err(busy) = &board.text {
            return Err(busy.clone());
        }
        if let Some(text) = board.copy_before_read.take() {
            board.sequence += 1;
            board.text = Ok(Some(text));
        }
        let before = board.sequence;
        if !board.copy_during_read.is_empty() {
            let text = board.copy_during_read.remove(0);
            board.sequence += 1;
            board.text = Ok(text);
        }
        let text = board.text.clone()?;
        Ok((before, text, board.sequence))
    }

    fn clear_if(&self, expected: &[u8]) -> Result<bool, PlatformError> {
        let mut board = self.board();
        let matches = board.text.clone()?.as_deref().map(str::as_bytes) == Some(expected);
        if matches {
            board.sequence += 1;
            board.text = Ok(None);
            board.clears += 1;
        }
        drop(board);
        Ok(matches)
    }
}

fn watch(fake: &FakeClipboard) -> anyhow::Result<(Bench, Session<ClipboardWatch<FakeClipboard>>)> {
    let bench = Bench::ready(CLIPBOARD_FEATURE)?;
    let api = fake.clone(); // the adapter's handle to the shared fake
    let session = session::open(&bench.core, &bench.token(CLIPBOARD_FEATURE)?, || {
        ClipboardWatch::new(api)
    })?;
    Ok((bench, session))
}

fn change(sequence: u32, text: Option<&str>) -> ClipboardChange {
    ClipboardChange {
        sequence,
        text: text.map(str::to_owned),
    }
}

#[test]
fn sec_002_the_watch_reports_each_change_once_and_writes_nothing() -> anyhow::Result<()> {
    let fake = FakeClipboard::holding(Some("copied before the watch started"));
    let (bench, session) = watch(&fake)?;

    // What was on the clipboard before the watch started is not read at all.
    ensure!(session.poll()?.is_none() && fake.board().reads == 0);

    fake.copy(Ok(Some("DE89 3704 0044 0532 0130 00")));
    ensure!(session.poll()? == Some(change(8, Some("DE89 3704 0044 0532 0130 00"))));
    ensure!(session.poll()?.is_none());

    // The value is swapped: the watch reports the new value, and that is all it does.
    fake.copy(Ok(Some("DE00 0000 0000 0000 0000 00")));
    ensure!(session.poll()? == Some(change(9, Some("DE00 0000 0000 0000 0000 00"))));
    fake.copy(Ok(None));
    ensure!(session.poll()? == Some(change(10, None)));

    let board = fake.board();
    ensure!(board.clears == 0 && board.sequence == 10 && board.reads == 3);
    drop(board);
    session.close(&bench.core);
    Ok(())
}

#[test]
fn sec_002_a_busy_clipboard_is_an_error_and_the_change_is_reported_later() -> anyhow::Result<()> {
    let fake = FakeClipboard::holding(None);
    let (_bench, session) = watch(&fake)?;
    let busy = PlatformError::Os {
        api: "OpenClipboard",
        code: -2_147_024_891,
    };
    fake.copy(Err(busy.clone()));
    ensure!(session.poll() == Err(busy.clone()) && session.poll() == Err(busy));
    // Same sequence number, now readable: the change was not lost.
    fake.board().text = Ok(Some("https://example.com/pay".to_owned()));
    ensure!(session.poll()? == Some(change(8, Some("https://example.com/pay"))));
    Ok(())
}

/// R1 B6, Astra's reproduction: the watch sees sequence 8, then the clipboard changes to 9
/// before the watch opens it. The text is reported under 9, the number of the content it
/// was read from, and the next poll does not report the same content again.
#[test]
fn sec_002_a_change_before_the_read_is_reported_under_its_own_number() -> anyhow::Result<()> {
    let fake = FakeClipboard::holding(None);
    let (_bench, session) = watch(&fake)?;
    fake.copy(Ok(Some("revision 8")));
    fake.board().copy_before_read = Some("revision 9".to_owned());
    ensure!(session.poll()? == Some(change(9, Some("revision 9"))));
    ensure!(session.poll()?.is_none() && fake.board().reads == 1);
    Ok(())
}

/// R1 B6: a change in the middle of a read is noticed and the clipboard is read again; a
/// clipboard that keeps changing ends the poll with an error and moves nothing, and the
/// next poll reports the content once it holds still.
#[test]
fn sec_002_a_change_during_the_read_is_read_again() -> anyhow::Result<()> {
    let fake = FakeClipboard::holding(None);
    let (_bench, session) = watch(&fake)?;
    fake.copy(Ok(Some("first")));
    fake.board().copy_during_read = vec![Some("second".to_owned())];
    ensure!(session.poll()? == Some(change(9, Some("second"))));
    ensure!(fake.board().reads == 2 && session.poll()?.is_none());

    fake.copy(Ok(Some("third")));
    fake.board().copy_during_read = ["a", "b", "c"].map(|text| Some(text.to_owned())).to_vec();
    ensure!(session.poll() == Err(PlatformError::NotVerified("a consistent clipboard read")));
    ensure!(fake.board().reads == 5);
    ensure!(session.poll()? == Some(change(13, Some("c"))));
    ensure!(session.poll()?.is_none());

    // A busy clipboard during the retry is an error too, and the change is kept.
    let busy = PlatformError::Os {
        api: "OpenClipboard",
        code: -2_147_024_891,
    };
    fake.copy(Ok(Some("fourth")));
    fake.board().copy_during_read = vec![Some("fifth".to_owned())];
    fake.board().text = Err(busy.clone());
    ensure!(session.poll() == Err(busy));
    // The clipboard frees up, and a copy lands while it is read.
    fake.board().text = Ok(Some("fourth".to_owned()));
    ensure!(session.poll()? == Some(change(15, Some("fifth"))));
    ensure!(session.poll()?.is_none());
    Ok(())
}

type Started = Result<Session<ClipboardWatch<FakeClipboard>>, PlatformError>;

/// Opens the watch on `fake` and hands back the adapter's own answer.
fn start(bench: &Bench, fake: &FakeClipboard) -> anyhow::Result<Started> {
    let api = fake.clone(); // the adapter's handle to the shared fake
    Ok(session::open(
        &bench.core,
        &bench.token(CLIPBOARD_FEATURE)?,
        || ClipboardWatch::new(api),
    ))
}

/// The error of a failed `OpenClipboard`: the same code when the clipboard is busy and when
/// this process has no access (seen on this host, `evidence/platform/SYS-2-08/r1/o19/`).
const BUSY_OR_REFUSED: PlatformError = PlatformError::Os {
    api: "OpenClipboard",
    code: ACCESS_DENIED,
};

/// The retryable error of a start that never opened the clipboard.
const fn unavailable(reason: &'static str) -> PlatformError {
    PlatformError::Unavailable {
        capability: Capability::ClipboardWatch,
        reason,
    }
}

/// O-19 correction: without clipboard access the sequence number reads zero even after a
/// copy, and every open fails with no holder window. That is the same answer as a holder
/// without a window, so the start is retryable with an unknown cause, never `Unsupported`.
#[test]
fn sec_002_o19_no_clipboard_access_stays_retryable() -> anyhow::Result<()> {
    let fake = FakeClipboard::holding(Some("copied before"));
    fake.board().access = false;
    let bench = Bench::ready(CLIPBOARD_FEATURE)?;
    let refused = start(&bench, &fake)?;
    ensure!(
        refused.as_ref().err() == Some(&unavailable(CAUSE_UNKNOWN)),
        "{refused:?}"
    );
    ensure!(fake.board().opens == OPEN_ATTEMPTS && fake.board().waits == OPEN_ATTEMPTS - 1);

    let windowless = FakeClipboard::fresh_after_logon();
    windowless.board().holder = Some(Holder::Windowless);
    let held = start(&bench, &windowless)?;
    ensure!(held.as_ref().err() == refused.as_ref().err(), "{held:?}");

    // The failed starts left no lease behind: once access is there the watch opens, at the
    // content copied before, without reading it.
    fake.board().access = true;
    start(&bench, &fake)??.close(&bench.core);
    let board = fake.board();
    let untouched = board.reads == 0 && board.clears == 0 && board.sequence == 7;
    drop(board);
    ensure!(untouched);
    Ok(())
}

/// O-19: sequence zero with a clipboard that opens is a clipboard nothing was copied to
/// since logon. The watch starts there without anyone copying first: one open and close,
/// nothing read, nothing written.
#[test]
fn sec_002_o19_sequence_zero_with_an_open_clipboard_starts_the_watch() -> anyhow::Result<()> {
    let fake = FakeClipboard::fresh_after_logon();
    let (bench, session) = watch(&fake)?;
    ensure!(session.poll()?.is_none());
    let board = fake.board();
    ensure!(board.opens == 1 && board.waits == 0 && board.reads == 0 && board.clears == 0);
    ensure!(board.sequence == 0 && board.text == Ok(None));
    drop(board);
    session.close(&bench.core);
    Ok(())
}

/// O-19: the first copy after a start at zero is reported once, under its own number.
#[test]
fn sec_002_o19_the_first_copy_after_sequence_zero_is_reported() -> anyhow::Result<()> {
    let fake = FakeClipboard::fresh_after_logon();
    let (_bench, session) = watch(&fake)?;
    fake.copy(Ok(Some("first copy after logon")));
    ensure!(session.poll()? == Some(change(1, Some("first copy after logon"))));
    ensure!(session.poll()?.is_none() && fake.board().reads == 1);
    Ok(())
}

/// O-19: at sequence zero, a clipboard a window holds open for every attempt is confirmed
/// busy: retryable, with the holder as reason. Held, then the holder copies something: the
/// nonzero number proves access, and the watch starts at that content without reading it.
#[test]
fn sec_002_o19_a_clipboard_held_by_a_window_is_busy() -> anyhow::Result<()> {
    let fake = FakeClipboard::fresh_after_logon();
    fake.board().holder = Some(Holder::Window);
    let bench = Bench::ready(CLIPBOARD_FEATURE)?;
    let busy = start(&bench, &fake)?;
    ensure!(
        busy.as_ref().err() == Some(&unavailable(HELD_BY_WINDOW)),
        "{busy:?}"
    );
    ensure!(fake.board().opens == OPEN_ATTEMPTS && fake.board().waits == OPEN_ATTEMPTS - 1);

    fake.board().release_after = Some(1);
    fake.board().copy_on_wait = Some("copied while it was held".to_owned());
    let session = start(&bench, &fake)??;
    ensure!(session.poll()?.is_none());
    let board = fake.board();
    ensure!(board.opens == OPEN_ATTEMPTS + 1 && board.sequence == 1 && board.reads == 0);
    drop(board);
    session.close(&bench.core);
    Ok(())
}

/// O-19 correction: a holder that opened the clipboard without a window leaves
/// `GetOpenClipboardWindow` NULL, as no access does. The start does not call that no
/// access: it is retryable with an unknown cause.
#[test]
fn sec_002_o19_a_holder_without_a_window_is_not_taken_for_no_access() -> anyhow::Result<()> {
    let fake = FakeClipboard::fresh_after_logon();
    fake.board().holder = Some(Holder::Windowless);
    let bench = Bench::ready(CLIPBOARD_FEATURE)?;
    ensure!(!fake.held_elsewhere(), "GetOpenClipboardWindow is NULL");
    let held = start(&bench, &fake)?;
    ensure!(
        held.as_ref().err() == Some(&unavailable(CAUSE_UNKNOWN)),
        "{held:?}"
    );
    ensure!(fake.board().opens == OPEN_ATTEMPTS && fake.board().reads == 0);
    Ok(())
}

/// O-19: a clipboard that is held at first, by either kind of holder, is opened by a later
/// attempt, and the watch starts at zero.
#[test]
fn sec_002_o19_the_watch_starts_once_the_clipboard_is_free() -> anyhow::Result<()> {
    let bench = Bench::ready(CLIPBOARD_FEATURE)?;
    for holder in [Holder::Window, Holder::Windowless] {
        for pauses in 1..OPEN_ATTEMPTS {
            let fake = FakeClipboard::fresh_after_logon();
            fake.board().holder = Some(holder);
            fake.board().release_after = Some(pauses);
            let session = start(&bench, &fake)??;
            ensure!(session.poll()?.is_none());
            let board = fake.board();
            let opened = board.opens == pauses + 1 && board.waits == pauses && board.reads == 0;
            drop(board);
            ensure!(opened, "{holder:?} released after {pauses}");
            session.close(&bench.core);
        }
    }
    Ok(())
}

/// O-19 correction: no combination of access, holder and release ends in `Unsupported`.
/// Every start that does not open is retryable, and it names a busy clipboard only when a
/// window held it at the last attempt. The adapter's code has no `Unsupported` at all; that
/// answer comes only from the compatibility gate.
#[test]
fn sec_002_o19_no_failed_open_is_reported_as_unsupported() -> anyhow::Result<()> {
    let bench = Bench::ready(CLIPBOARD_FEATURE)?;
    for access in [true, false] {
        for holder in [None, Some(Holder::Window), Some(Holder::Windowless)] {
            for release_after in [None, Some(1), Some(OPEN_ATTEMPTS)] {
                let fake = FakeClipboard::fresh_after_logon();
                let mut board = fake.board();
                (board.access, board.holder, board.release_after) = (access, holder, release_after);
                drop(board);
                let freed = holder.is_none() || release_after.is_some_and(|n| n < OPEN_ATTEMPTS);
                let still_window = holder == Some(Holder::Window) && !freed;
                let case = format!("access {access}, {holder:?} for {release_after:?}");
                match start(&bench, &fake)? {
                    Ok(session) => {
                        ensure!(access && freed, "{case}: started");
                        session.close(&bench.core);
                    }
                    Err(error) => {
                        let reason = if still_window {
                            HELD_BY_WINDOW
                        } else {
                            CAUSE_UNKNOWN
                        };
                        ensure!(!(access && freed), "{case}: {error:?}");
                        ensure!(error == unavailable(reason), "{case}: {error:?}");
                    }
                }
            }
        }
    }
    ensure!(!code_of("clipboard.rs")?.contains("Unsupported"));
    Ok(())
}

#[test]
fn sec_002_policy_stops_the_watch_and_it_stays_stopped() -> anyhow::Result<()> {
    let fake = FakeClipboard::holding(None);
    let (bench, session) = watch(&fake)?;
    bench.enter_safe_mode()?;
    fake.copy(Ok(Some("copied while a game runs")));
    ensure!(session.poll() == Err(PlatformError::Stopped) && fake.board().reads == 0);
    bench.leave_safe_mode()?;
    ensure!(session.poll() == Err(PlatformError::Stopped) && fake.board().reads == 0);
    Ok(())
}

#[test]
fn sec_002_change_debug_output_hides_the_text() -> anyhow::Result<()> {
    let shown = format!("{:?}", change(3, Some("hunter2")));
    ensure!(
        !shown.contains("hunter2") && shown.contains("has_text: true"),
        "{shown}"
    );
    Ok(())
}

/// Source text without `//` comments.
fn code_of(relative: &str) -> anyhow::Result<String> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("src/platform/windows")
        .join(relative);
    Ok(fs::read_to_string(path)?
        .lines()
        .map(|line| line.split("//").next().unwrap_or_default())
        .collect::<Vec<_>>()
        .join("\n"))
}

#[test]
fn sec_002_the_watch_has_no_path_to_a_clipboard_write() -> anyhow::Result<()> {
    let clipboard = code_of("clipboard.rs")?;
    // One clear in the whole adapter tree: inside `clear_if`, which only the vault calls.
    ensure!(
        clipboard.matches("EmptyClipboard()").count() == 1,
        "exactly one call empties the clipboard"
    );
    for writer in [
        "SetClipboardData",
        "AddClipboardFormatListener",
        "SetClipboardViewer",
    ] {
        ensure!(!clipboard.contains(writer), "{writer}");
    }
    let watch = clipboard
        .split_once("pub struct ClipboardWatch")
        .map(|(_, rest)| rest)
        .context("the watch is defined after the native clipboard")?;
    ensure!(!watch.contains("clear_if") && !watch.contains("EmptyClipboard"));
    for (file, calls) in [
        ("vault.rs", 1),
        ("window.rs", 0),
        ("session.rs", 0),
        ("apartment.rs", 0),
        ("process.rs", 0),
    ] {
        ensure!(
            code_of(file)?.matches(".clear_if(").count() == calls,
            "{file}"
        );
    }
    Ok(())
}

/// Reads the real clipboard without changing it. Prints whether text is present, never the
/// text. Sequence zero (nothing copied since logon, O-19) is valid here: access is proven by
/// an open and close. Run through `tools/run_platform_native.ps1`.
#[test]
#[ignore = "reads the real clipboard; run through tools/run_platform_native.ps1"]
fn plt_native_clipboard_sequence_and_text_are_readable() -> anyhow::Result<()> {
    let clipboard = NativeClipboard(());
    let before = clipboard.sequence();
    let access = clipboard.access();
    let read = clipboard.read();
    let after = clipboard.sequence();
    println!(
        "PLT-NATIVE {}",
        serde_json::json!({
            "test": "clipboard-read",
            "sequenceZero": before == 0,
            "accessOk": access.is_ok(),
            "accessSequenceMatches": access.as_ref().is_ok_and(|sequence| *sequence == before),
            "readOk": read.is_ok(),
            "hasText": read.as_ref().is_ok_and(|(_, text, _)| text.is_some()),
            "sequenceUnchangedByRead": before == after,
            "readSequencesMatch": read.as_ref().is_ok_and(|(first, _, last)| first == last),
        })
    );
    ensure!(
        access? == before,
        "the open and close must not change the clipboard"
    );
    let (first, _, last) = read?;
    ensure!(before == after, "reading must not change the clipboard");
    ensure!(
        first == last && first == before,
        "{before} {first} {last} {after}"
    );
    // A value that is not on the clipboard is never cleared.
    ensure!(!clipboard.clear_if(b"reva-f06-value-that-is-not-on-the-clipboard")?);
    ensure!(clipboard.sequence() == after);
    Ok(())
}

/// Destructive for the clipboard content: the harness first puts a dummy text on the
/// clipboard, then this test clears exactly that text. Only run on request.
#[test]
#[ignore = "replaces the clipboard content; run through tools/run_platform_native.ps1 -IncludeClipboardClear"]
fn plt_host_clipboard_clears_only_the_expected_text() -> anyhow::Result<()> {
    let expected = std::env::var("REVA_F06_CLIPBOARD_DUMMY")
        .context("the harness sets REVA_F06_CLIPBOARD_DUMMY and puts that text on the clipboard")?;
    let clipboard = NativeClipboard(());
    ensure!(
        clipboard.read()?.1.as_deref() == Some(expected.as_str()),
        "the dummy is not on the clipboard"
    );
    let before = clipboard.sequence();
    ensure!(!clipboard.clear_if(b"something else")? && clipboard.sequence() == before);
    ensure!(clipboard.clear_if(expected.as_bytes())?);
    let cleared = clipboard.read()?.1.is_none() && clipboard.sequence() != before;
    println!(
        "PLT-NATIVE {}",
        serde_json::json!({ "test": "clipboard-clear", "clearedOnlyExpected": cleared })
    );
    ensure!(cleared);
    Ok(())
}

/// O-19 on the real clipboard: the production watch starts at the sequence number it finds,
/// zero included, without anything being copied first. Read-only: at zero one open and
/// close, otherwise only the sequence number; the text is never read.
#[test]
#[ignore = "opens the real clipboard; run through tools/run_platform_native.ps1"]
fn plt_native_clipboard_watch_starts_without_a_copy() -> anyhow::Result<()> {
    let bench = Bench::ready(CLIPBOARD_FEATURE)?;
    let clipboard = NativeClipboard(());
    let before = clipboard.sequence();
    let started = super::watch(&bench.core, &bench.token(CLIPBOARD_FEATURE)?);
    let after = clipboard.sequence();
    println!(
        "PLT-NATIVE {}",
        serde_json::json!({
            "test": "clipboard-watch-start",
            "sequenceZero": before == 0,
            "started": started.is_ok(),
            "error": started.as_ref().err().map(ToString::to_string),
            "sequenceUnchanged": before == after,
        })
    );
    let session = started?;
    ensure!(
        before == after,
        "starting the watch must not change the clipboard"
    );
    session.close(&bench.core);
    Ok(())
}

/// The production entry point: the native watch exists only behind the gates. Opening it
/// reads the clipboard sequence number, never the content.
#[test]
fn plt_native_clipboard_watch_opens_only_through_the_gates() -> anyhow::Result<()> {
    let bench = Bench::ready(CLIPBOARD_FEATURE)?;
    let stale = bench.token(CLIPBOARD_FEATURE)?;
    bench.enable(CLIPBOARD_FEATURE, false)?;
    let refused = super::watch(&bench.core, &stale);
    ensure!(
        matches!(refused, Err(PlatformError::Denied(_))),
        "{refused:?}"
    );

    bench.enable(CLIPBOARD_FEATURE, true)?;
    match super::watch(&bench.core, &bench.token(CLIPBOARD_FEATURE)?) {
        Ok(session) => {
            session.close(&bench.core);
        }
        // A session whose clipboard does not open (busy, a service, some CI hosts) is told to
        // try again later.
        Err(PlatformError::Unavailable { .. }) => {}
        Err(error) => anyhow::bail!("{error}"),
    }
    Ok(())
}

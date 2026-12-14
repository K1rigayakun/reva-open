//! Append-only JSONL evidence log for POC diagnostic runs.
//!
//! Off unless `REVA_POC_LOG_DIR` names a directory (F08-11): a normal start opens no file,
//! neither in that directory nor in the working directory, and every write is a no-op.

use std::ffi::{OsStr, OsString};
use std::fs::{File, create_dir_all};
use std::io::Write;
use std::path::Path;
use std::sync::{Mutex, PoisonError};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

/// Directory for the log; set by `tools/run_poc.ps1` and `tools/run_ipc_smoke.ps1`. Setting it
/// is the explicit opt-in to POC diagnostics.
const LOG_DIR_ENV: &str = "REVA_POC_LOG_DIR";
const LOG_FILE: &str = "poc-log.jsonl";

/// Writer shared by the watcher thread and the diagnostic UI-event listener.
#[derive(Debug)]
pub struct PocLog {
    file: Mutex<Option<File>>,
    started: Instant,
}

/// Whitespace-only values (`" "`, `"\t\r\n"`, U+00A0, U+2003) are an unset opt-in, not a path.
/// Windows would otherwise create a directory named by an invisible character (R1 P2-4).
fn is_blank_path(value: &OsStr) -> bool {
    value.to_string_lossy().trim().is_empty()
}

impl PocLog {
    /// Opens the log only when `REVA_POC_LOG_DIR` names a directory (not blank).
    pub fn from_env() -> Self {
        Self::open_in(std::env::var_os(LOG_DIR_ENV))
    }

    /// Opens `<dir>/poc-log.jsonl`. `None`, an empty value, or a value that is only ASCII or
    /// Unicode whitespace means diagnostics are off and no file is touched. Any other value is
    /// used as given, spaces inside a name included. The app still runs if opening fails.
    pub fn open_in(dir: Option<OsString>) -> Self {
        let file = dir.filter(|dir| !is_blank_path(dir)).and_then(|dir| {
            let dir = Path::new(&dir);
            create_dir_all(dir)
                .and_then(|()| File::create(dir.join(LOG_FILE)))
                .inspect_err(|error| eprintln!("poc log disabled: {error}"))
                .ok()
        });
        Self {
            file: Mutex::new(file),
            started: Instant::now(),
        }
    }

    /// Whether diagnostics are on. The UI-event listener is only installed when this is true.
    pub fn is_enabled(&self) -> bool {
        self.lock().is_some()
    }

    /// Appends one record. `t` is ms since app start on the monotonic clock. No-op when off.
    pub fn write(&self, kind: &str, data: &Value) {
        let mut guard = self.lock();
        let Some(file) = guard.as_mut() else {
            return;
        };
        let unix_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis());
        let line = json!({
            "t": self.started.elapsed().as_secs_f64() * 1000.0,
            "unixMs": u64::try_from(unix_ms).unwrap_or(u64::MAX),
            "kind": kind,
            "data": data,
        });
        if let Err(error) = writeln!(file, "{line}") {
            eprintln!("poc log write failed, logging stopped: {error}");
            *guard = None;
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Option<File>> {
        self.file.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Fresh directory under the build's temp area; never the working directory.
    fn scratch(name: &str) -> anyhow::Result<std::path::PathBuf> {
        let dir = std::env::temp_dir().join(format!("reva-poc-log-{}-{name}", std::process::id()));
        if dir.exists() {
            std::fs::remove_dir_all(&dir)?;
        }
        Ok(dir)
    }

    #[test]
    fn f08_11_normal_start_opens_no_log_file() -> anyhow::Result<()> {
        let cwd_log = std::env::current_dir()?.join(LOG_FILE);
        let existed = cwd_log.exists();
        for dir in [None, Some(OsString::new())] {
            let log = PocLog::open_in(dir);
            anyhow::ensure!(!log.is_enabled());
            log.write("ui", &json!({"type": "click"}));
        }
        // Normal start used to fall back to `<cwd>/poc-log.jsonl`.
        anyhow::ensure!(
            cwd_log.exists() == existed,
            "a log file appeared in the cwd"
        );
        anyhow::ensure!(!existed, "stale {LOG_FILE} in the cwd; remove it and rerun");
        Ok(())
    }

    /// R1 P2-4: blank values never enable diagnostics; they are refused before any
    /// filesystem call, so no directory named by whitespace is created.
    #[test]
    fn r1_blank_log_dir_values_keep_diagnostics_off() {
        for value in ["", "   ", "\t\r\n", "\u{00A0}", "\u{2003}", " \u{00A0}\t"] {
            assert!(is_blank_path(OsStr::new(value)), "{value:?}");
            assert!(
                !PocLog::open_in(Some(OsString::from(value))).is_enabled(),
                "{value:?}"
            );
        }
        assert!(!PocLog::open_in(None).is_enabled());
        assert!(!is_blank_path(OsStr::new("logs")));
        assert!(!is_blank_path(OsStr::new(" a ")));
    }

    #[test]
    fn r1_valid_dir_with_inner_spaces_enables_the_log() -> anyhow::Result<()> {
        let dir = scratch("with inner space")?;
        let log = PocLog::open_in(Some(dir.clone().into_os_string()));
        anyhow::ensure!(log.is_enabled());
        log.write("ui", &json!({"type": "click"}));
        drop(log);
        anyhow::ensure!(dir.join(LOG_FILE).is_file());
        std::fs::remove_dir_all(&dir)?;
        Ok(())
    }

    #[test]
    fn f08_11_explicit_dir_enables_the_log() -> anyhow::Result<()> {
        let dir = scratch("enabled")?;
        let log = PocLog::open_in(Some(dir.clone().into_os_string()));
        anyhow::ensure!(log.is_enabled());
        log.write("ui", &json!({"type": "click"}));
        let text = std::fs::read_to_string(dir.join(LOG_FILE))?;
        anyhow::ensure!(text.lines().count() == 1 && text.contains("\"kind\":\"ui\""));
        drop(log);
        std::fs::remove_dir_all(&dir)?;
        Ok(())
    }
}

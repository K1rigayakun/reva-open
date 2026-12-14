//! Safe Mode state machine and name-only game detection (doc 02 section 8).
//!
//! Pure logic: no OS calls and no clock. The detector hands in executable names and a
//! monotonic timestamp, so nothing here can open, read or change another process.

use std::time::Duration;

use serde::Serialize;

/// Detector poll interval (doc 02 section 8.2: initial target 2 seconds).
pub const POLL_INTERVAL: Duration = Duration::from_secs(2);
/// How long the process list must stay clear before Safe Mode starts to release `[ASUMSI]`.
pub const RELEASE_STABLE: Duration = Duration::from_secs(6);
/// A report older than this proves nothing any more, so Safe Mode closes again `[ASUMSI]`.
pub const STALE_AFTER: Duration = Duration::from_secs(6);

/// Executable names that trigger Safe Mode. The Riot client alone is not a trigger (doc 06).
///
/// shortcut: fixed list, name `UNVERIFIED` against a current install; the Settings slice
/// makes it user-editable (doc 02 section 8.2).
pub const DEFAULT_TRIGGERS: &[&str] = &["VALORANT-Win64-Shipping.exe"];

/// What one detector pass saw.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Observation {
    /// No trigger is running.
    Clear,
    /// A trigger is running; holds the configured name that matched.
    Detected(String),
    /// The process list could not be read, or detection is not permitted.
    Unavailable,
}

/// Compares executable file names with the trigger list. Whole name, ASCII case-insensitive.
pub fn detect<N: AsRef<str>, T: AsRef<str>>(names: &[N], triggers: &[T]) -> Observation {
    triggers
        .iter()
        .map(AsRef::as_ref)
        .find(|trigger| {
            names
                .iter()
                .any(|name| name.as_ref().eq_ignore_ascii_case(trigger))
        })
        .map_or(Observation::Clear, |trigger| {
            Observation::Detected(trigger.to_owned())
        })
}

/// Where Safe Mode is. Everything except `Inactive` keeps the dispatcher closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SafeModePhase {
    /// Hard-off is in force.
    Active,
    /// The trigger is gone and stable; leftovers are being cleaned up. Still closed.
    Restoring,
    /// Normal operation.
    Inactive,
}

/// Why Safe Mode is in its current phase.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum SafeModeTrigger {
    /// Nothing has been reported yet since the app started.
    Startup,
    /// A trigger executable is running.
    Process,
    /// The process list cannot be read, or detection is switched off or lacks consent.
    DetectorUnavailable,
    /// The detector stopped reporting.
    DetectionStale,
    /// The trigger is gone.
    Cleared,
}

/// The Safe Mode state machine. Starts closed and only opens on fresh, stable evidence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SafeModeMachine {
    phase: SafeModePhase,
    trigger: SafeModeTrigger,
    process: Option<String>,
    last_at: Option<Duration>,
    clear_since: Option<Duration>,
}

impl SafeModeMachine {
    /// Active, because nothing is known yet.
    pub const fn new() -> Self {
        Self {
            phase: SafeModePhase::Active,
            trigger: SafeModeTrigger::Startup,
            process: None,
            last_at: None,
            clear_since: None,
        }
    }

    /// Current phase.
    pub const fn phase(&self) -> SafeModePhase {
        self.phase
    }

    /// Reason for the current phase.
    pub const fn trigger(&self) -> SafeModeTrigger {
        self.trigger
    }

    /// The trigger executable that is running, if that is the reason.
    pub fn process(&self) -> Option<&str> {
        self.process.as_deref()
    }

    /// Applies a detector report taken at `at`. Returns whether anything changed.
    ///
    /// A report that is not newer than the last one is dropped. Entering is immediate; leaving
    /// takes [`RELEASE_STABLE`] of clear reports, then one more for the cleanup step.
    pub fn observe(&mut self, at: Duration, now: Duration, observation: Observation) -> bool {
        let expired = self.expire(now);
        if at > now || now.saturating_sub(at) > STALE_AFTER {
            return self.block(now, SafeModeTrigger::DetectionStale) || expired;
        }
        if self.last_at.is_some_and(|last| at <= last) {
            return expired;
        }
        // A missing interval invalidates the entire stability window, even while Active.
        let gap = self
            .last_at
            .is_some_and(|last| at.saturating_sub(last) > STALE_AFTER);
        let reset = gap && self.close(SafeModeTrigger::DetectionStale, None);
        self.last_at = Some(at);
        let changed = match observation {
            Observation::Detected(name) => self.close(SafeModeTrigger::Process, Some(name)),
            Observation::Unavailable => self.close(SafeModeTrigger::DetectorUnavailable, None),
            Observation::Clear => match self.phase {
                SafeModePhase::Active => {
                    let since = *self.clear_since.get_or_insert(at);
                    let stable = at.saturating_sub(since) >= RELEASE_STABLE;
                    if stable {
                        self.phase = SafeModePhase::Restoring;
                        self.trigger = SafeModeTrigger::Cleared;
                        self.process = None;
                    }
                    stable
                }
                SafeModePhase::Restoring => {
                    self.phase = SafeModePhase::Inactive;
                    true
                }
                SafeModePhase::Inactive => false,
            },
        };
        changed || reset || expired
    }

    /// Closes now, whatever was reported before, and drops every report taken up to `now`.
    /// Returns whether anything changed.
    pub fn block(&mut self, now: Duration, trigger: SafeModeTrigger) -> bool {
        self.last_at = Some(self.last_at.map_or(now, |last| last.max(now)));
        self.close(trigger, None)
    }

    /// Closes again when the last report is older than [`STALE_AFTER`]. Returns whether
    /// anything changed.
    pub fn expire(&mut self, now: Duration) -> bool {
        let fresh = self
            .last_at
            .is_some_and(|last| now.saturating_sub(last) <= STALE_AFTER);
        self.last_at.is_some() && !fresh && self.close(SafeModeTrigger::DetectionStale, None)
    }

    fn close(&mut self, trigger: SafeModeTrigger, process: Option<String>) -> bool {
        self.clear_since = None;
        let changed = self.phase != SafeModePhase::Active
            || self.trigger != trigger
            || self.process != process;
        self.phase = SafeModePhase::Active;
        self.trigger = trigger;
        self.process = process;
        changed
    }
}

#[cfg(test)]
mod tests;

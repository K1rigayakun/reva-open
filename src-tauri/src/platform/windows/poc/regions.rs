//! Interactive-region snapshot: validation, atomic swap and hit distance.
//!
//! Pure logic with no OS calls, so POC-003 runs under `cargo test interactive_regions`.

use super::NativeGeometry;
use super::watcher::{Lease, WatcherStatus};
use super::win32::{ExStyle, WindowHandle};
use crate::app::{HostGeometry, PhysicalRect};
use std::fmt;
use std::ops::RangeInclusive;
use std::sync::Weak;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock};

use serde::{Deserialize, Serialize, Serializer, ser::SerializeStruct};

/// Largest revision the store accepts: JavaScript `Number.MAX_SAFE_INTEGER` (2^53 - 1).
///
/// The frontend seeds its counter from this store (D-033) and computes `seed + 1` as an IEEE
/// double. Above this value `seed + 1 === seed`, so every later proposal would look stale.
pub const MAX_SAFE_REVISION: u64 = (1 << 53) - 1;
/// Upper bound on regions per snapshot `[ASUMSI]`.
pub const MAX_REGIONS: usize = 64;
const MAX_ID_LEN: usize = 64;
/// Hex digits of a [`DocumentToken`] on the wire (128 bits).
const TOKEN_HEX_LEN: usize = 32;
/// Largest accepted coordinate/size in logical px `[ASUMSI]`.
const MAX_EXTENT: f64 = 100_000.0;
/// Accepted `dpiScale` values `[ASUMSI]`; Windows scaling 100%..500% is 1.0..5.0.
const DPI_SCALE_RANGE: RangeInclusive<f64> = 0.5..=8.0;

/// One interactive rectangle in logical (CSS) px relative to the window client area.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Region {
    /// Stable identifier chosen by the layout, unique within a snapshot.
    pub id: String,
    /// Left edge.
    pub x: f64,
    /// Top edge.
    pub y: f64,
    /// Width.
    pub w: f64,
    /// Height.
    pub h: f64,
    /// Extra hit margin around the rectangle.
    pub margin: f64,
}

impl Region {
    /// Distance from a logical point to the margin-expanded rectangle; `0.0` when inside.
    fn distance(&self, x: f64, y: f64) -> f64 {
        let dx = (self.x - self.margin - x)
            .max(x - (self.x + self.w + self.margin))
            .max(0.0);
        let dy = (self.y - self.margin - y)
            .max(y - (self.y + self.h + self.margin))
            .max(0.0);
        dx.hypot(dy)
    }

    fn is_valid(&self) -> bool {
        let extent = 0.0..=MAX_EXTENT;
        self.x.abs() <= MAX_EXTENT
            && self.y.abs() <= MAX_EXTENT
            && self.w > 0.0
            && extent.contains(&self.w)
            && self.h > 0.0
            && extent.contains(&self.h)
            && extent.contains(&self.margin)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EffectiveReceipt {
    pub webview_session: u64,
    pub geometry_generation: u64,
    pub revision: u64,
    pub committed_attempt: u64,
    pub empty: bool,
    pub passive: bool,
}

#[derive(Debug)]
struct ConfirmedState {
    snapshot: Arc<RegionSnapshot>,
    lease_id: Weak<Lease>,
    watcher_epoch: u64,
    mutation_seq: u64,
    passive: bool,
}

/// Immutable set of regions that is replaced as a whole.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RegionSnapshot {
    pub watcher_epoch: u64,
    pub webview_session: u64,
    pub committed_attempt: u64,
    pub client_bounds: Option<PhysicalRect>,
    pub work_area: Option<PhysicalRect>,
    pub native_dpi: u32,
    /// Monotonic layout revision; `0` is the empty startup snapshot.
    pub revision: u64,
    /// Native authority epoch, independent of the accepted revision.
    pub authority_generation: u64,
    /// Native geometry epoch. A layout commit consumes its proof within that epoch.
    pub geometry_generation: u64,
    /// Device pixel ratio the frontend rendered with.
    pub dpi_scale: f64,
    /// Regions of this revision.
    pub regions: Vec<Region>,
}

impl RegionSnapshot {
    pub(super) fn agrees(&self, live: Option<NativeGeometry>) -> bool {
        live.is_some_and(|g| {
            self.client_bounds == Some(g.bounds)
                && self.native_dpi == g.dpi
                && if self.regions.is_empty() {
                    self.work_area.is_none() || self.work_area == g.work_area
                } else {
                    self.work_area.is_some() && self.work_area == g.work_area
                }
        })
    }

    /// Nearest region to a physical client-area point: `(distance in logical px, region id)`.
    /// A distance of `0.0` means the point is inside that region's margin-expanded rectangle.
    pub fn nearest(&self, client_x: i32, client_y: i32) -> Option<(f64, &str)> {
        let x = f64::from(client_x) / self.dpi_scale;
        let y = f64::from(client_y) / self.dpi_scale;
        self.regions
            .iter()
            .map(|region| (region.distance(x, y), region.id.as_str()))
            .min_by(|a, b| a.0.total_cmp(&b.0))
    }

    /// Whether every rectangle (without margin) lies inside a client area given in physical px.
    pub fn fits_within(&self, client_width: i32, client_height: i32) -> bool {
        let width = f64::from(client_width) / self.dpi_scale;
        let height = f64::from(client_height) / self.dpi_scale;
        // half a logical px of tolerance absorbs fractional-DPI rounding
        self.regions.iter().all(|r| {
            r.x >= -0.5 && r.y >= -0.5 && r.x + r.w <= width + 0.5 && r.y + r.h <= height + 0.5
        })
    }
}

/// Why an `update_interactive_regions` payload was rejected. Nothing is applied on rejection.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum RegionError {
    #[error("missing or obsolete native geometry measurement")]
    StaleGeometry,
    /// The payload was not written with the session of the current document's latest
    /// bootstrap; a navigation or a newer bootstrap fenced it (D-033 fencing).
    #[error("stale webview session {got}, current session is {current}")]
    StaleSession {
        /// Session in the rejected payload.
        got: u64,
        /// Session that is accepted now; `0` when none is (before a bootstrap, after a navigation).
        current: u64,
    },
    /// The bootstrap carried a token other than the one the host gave the document of the latest
    /// navigation: an earlier document's token, a made-up one, or any token before the first
    /// navigation. Nothing changed: no session was issued or revoked.
    #[error("the document token is not the token of the current document")]
    StaleDocument,
    /// `documentToken` is not `<generation>-<32 lowercase hex digits>` with a non-zero nonce, or
    /// a document start got no usable nonce (failed, all-zero or repeated random output).
    #[error("document token is malformed or could not be made")]
    InvalidDocument,
    /// Every safe session number was handed out. Bootstraps and region writes are refused until
    /// the app restarts; the last session was revoked too.
    #[error("webview session counter is exhausted; restart the app to continue")]
    SessionExhausted,
    /// The revision is not newer than the active snapshot.
    #[error("stale revision {got}, current revision is {current}")]
    StaleRevision {
        /// Revision in the rejected payload.
        got: u64,
        /// Revision of the active snapshot.
        current: u64,
    },
    /// The revision is above [`MAX_SAFE_REVISION`]; the frontend could not count past it.
    #[error("revision {got} is above the largest safe revision {MAX_SAFE_REVISION}")]
    UnsafeRevision {
        /// Revision in the rejected payload.
        got: u64,
    },
    /// The store already holds [`MAX_SAFE_REVISION`]: no newer revision exists. Only a new
    /// host instance (app restart) starts a fresh store.
    #[error("revision counter is exhausted at {current}; restart the app to continue")]
    RevisionExhausted {
        /// Revision of the active snapshot.
        current: u64,
    },
    /// `dpiScale` is not finite or outside the supported range.
    #[error("dpi scale {0} is outside the supported range")]
    InvalidDpiScale(f64),
    /// More regions than [`MAX_REGIONS`].
    #[error("too many regions: {0}")]
    TooManyRegions(usize),
    /// Region id that is not a canonical layout id: 1..=64 of `a-z 0-9 - :`, starting with a
    /// letter or digit.
    #[error("region at index {index} has an invalid id")]
    InvalidId {
        /// Position of the offending region in the payload.
        index: usize,
    },
    /// Two regions share an id.
    #[error("duplicate region id {0}")]
    DuplicateId(String),
    /// Non-finite, negative or oversized geometry.
    #[error("region {id} has invalid geometry")]
    InvalidGeometry {
        /// Id of the offending region.
        id: String,
    },
}

impl RegionError {
    /// Stable machine-readable code for the IPC error envelope.
    pub const fn code(&self) -> &'static str {
        match self {
            Self::StaleGeometry => "regions/stale-geometry",
            Self::StaleSession { .. } => "regions/stale-session",
            Self::StaleDocument => "regions/stale-document",
            Self::InvalidDocument => "regions/invalid-document",
            Self::SessionExhausted => "regions/session-exhausted",
            Self::StaleRevision { .. } => "regions/stale-revision",
            Self::UnsafeRevision { .. } => "regions/unsafe-revision",
            Self::RevisionExhausted { .. } => "regions/revision-exhausted",
            Self::InvalidDpiScale(_) => "regions/invalid-dpi-scale",
            Self::TooManyRegions(_) => "regions/too-many",
            Self::InvalidId { .. } => "regions/invalid-id",
            Self::DuplicateId(_) => "regions/duplicate-id",
            Self::InvalidGeometry { .. } => "regions/invalid-geometry",
        }
    }
}

impl Serialize for RegionError {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut out = serializer.serialize_struct("RegionError", 2)?;
        out.serialize_field("code", self.code())?;
        out.serialize_field("message", &self.to_string())?;
        out.end()
    }
}

/// Layout ids are kebab-case slugs (`main-island`, `pill-1`, `arc-slot-0`). Only these reach
/// the watcher's diagnostic `zone` record, so no free text can enter the POC log through them.
fn is_canonical_id(id: &str) -> bool {
    id.len() <= MAX_ID_LEN
        && id
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b':')
}

fn validate(dpi_scale: f64, regions: &[Region]) -> Result<(), RegionError> {
    if !DPI_SCALE_RANGE.contains(&dpi_scale) {
        return Err(RegionError::InvalidDpiScale(dpi_scale));
    }
    if regions.len() > MAX_REGIONS {
        return Err(RegionError::TooManyRegions(regions.len()));
    }
    for (index, region) in regions.iter().enumerate() {
        if !is_canonical_id(&region.id) {
            return Err(RegionError::InvalidId { index });
        }
        if regions.iter().take(index).any(|r| r.id == region.id) {
            return Err(RegionError::DuplicateId(region.id.clone()));
        }
        if !region.is_valid() {
            return Err(RegionError::InvalidGeometry {
                id: region.id.clone(),
            });
        }
    }
    Ok(())
}

/// What `get_bootstrap_state` hands to a document (D-033).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RegionSeed {
    /// The only session whose region writes are accepted from now on.
    pub webview_session: u64,
    /// Active revision; the session's first proposal must be above it.
    pub revision: u64,
}

/// Identity the host gives one document when it starts loading (D-090, R3): the navigation's
/// `generation` and an unpredictable, non-zero 128-bit `nonce`, checked together. The generation
/// makes a repeated nonce from a later navigation a different token; the nonce makes the token
/// unguessable from the generation. Never chosen by the frontend, never logged.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct DocumentToken {
    generation: u64,
    nonce: u128,
}

impl fmt::Debug for DocumentToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "DocumentToken({}, [redacted])", self.generation)
    }
}

impl DocumentToken {
    /// Navigation generation of this token, `1..=MAX_SAFE_REVISION`.
    pub const fn generation(self) -> u64 {
        self.generation
    }

    /// Parses the wire form [`Self::to_wire`] writes: `<generation>-<nonce>`, the generation in
    /// decimal without leading zeros (`1..=MAX_SAFE_REVISION`), the nonce as exactly 32
    /// lowercase hex digits, not all zero.
    ///
    /// # Errors
    /// [`RegionError::InvalidDocument`] for any other text.
    pub fn parse(text: &str) -> Result<Self, RegionError> {
        let (generation, nonce) = text.split_once('-').ok_or(RegionError::InvalidDocument)?;
        let decimal = !generation.is_empty()
            && generation.len() <= 16
            && !generation.starts_with('0')
            && generation.bytes().all(|byte| byte.is_ascii_digit());
        let hex = nonce.len() == TOKEN_HEX_LEN
            && nonce
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte));
        let generation = decimal
            .then(|| generation.parse::<u64>().ok())
            .flatten()
            .filter(|generation| *generation <= MAX_SAFE_REVISION);
        let nonce = hex
            .then(|| u128::from_str_radix(nonce, 16).ok())
            .flatten()
            .filter(|nonce| *nonce != 0);
        generation
            .zip(nonce)
            .map(|(generation, nonce)| Self { generation, nonce })
            .ok_or(RegionError::InvalidDocument)
    }

    /// Wire form: `<generation>-<32 lowercase hex digits>`.
    pub fn to_wire(self) -> String {
        format!(
            "{}-{:0width$x}",
            self.generation,
            self.nonce,
            width = TOKEN_HEX_LEN
        )
    }
}

/// What the token script reported from the JavaScript context it ran in (D-090, R3). The
/// script installs a token only into a context that holds none, sealed for the life of that
/// document, and returns what it found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Receipt {
    /// The context held no token and now holds this one.
    Installed,
    /// The context already held the token of this generation; this one was not installed.
    Held(u64),
    /// The script did not run or its result is unreadable (document gone, script error).
    Failed,
}

#[derive(Debug)]
pub(super) enum Navigation {
    Allow,
    Block,
    Retry(tauri::Url),
}

const MAX_NAV_RETRIES: u8 = 3;
const MARKER: &str = "__reva_nav";

#[derive(Debug, Default)]
struct History {
    entries: Vec<HistoryEntry>,
    cold_root: Option<tauri::Url>,
    cursor: Option<u64>,
}

#[derive(Debug)]
struct HistoryEntry {
    serial: u64,
    slot: u64,
    destination: tauri::Url,
}

impl History {
    fn commit(&mut self, entry: HistoryEntry) {
        if let Some(slot) = self.cursor.filter(|_| entry.slot == entry.serial) {
            self.entries.retain(|e| e.slot <= slot);
        }
        if self.entries.len() == 64 {
            self.entries.remove(0);
        }
        self.cursor = Some(entry.slot);
        self.entries.push(entry);
    }
}

fn foreign_marker(key: &str, value: &str) -> bool {
    let Some((tag, digits)) = value.split_once('-') else {
        return false;
    };
    tag.len() == 32
        && tag.bytes().all(|b| b.is_ascii_hexdigit())
        && !digits.is_empty()
        && !digits.starts_with('0')
        && digits.bytes().all(|b| b.is_ascii_digit())
        && digits.parse::<u64>().is_ok()
        && (key == MARKER || key.trim_end_matches('_') == format!("__reva_transition_{tag}"))
}

// Preserve the raw application query, including empty fields and escape spelling.
fn app_fields<'a>(url: &'a tauri::Url, history: &History) -> Option<(Vec<&'a str>, Option<u64>)> {
    let tag = super::INSTANCE_TAG.as_deref()?;
    let alternate = format!("__reva_transition_{tag}");
    let prefix = format!("{tag}-");
    let mut decoded = url.query_pairs();
    let mut found = None;
    let mut kept = Vec::new();
    for raw in url.query().into_iter().flat_map(|q| q.split('&')) {
        if raw.is_empty() {
            kept.push(raw);
            continue;
        }
        // Form decoding skips empty fields and translates '+' to space.
        let (key, value) = decoded.next()?;
        let reserved = key == MARKER || key.trim_end_matches('_') == alternate;
        if !reserved || (value != tag && !value.starts_with(&prefix)) {
            if foreign_marker(&key, &value) {
                return None;
            }
            kept.push(raw);
            continue;
        }
        let digits = value.strip_prefix(&prefix)?;
        let id = digits.parse::<u64>().ok()?;
        if found.is_some() || digits.starts_with('0') || !digits.bytes().all(|b| b.is_ascii_digit())
        {
            return None;
        }
        found = Some(history.entries.iter().find(|e| e.serial == id)?);
    }
    let target = destination(url, &kept);
    if decoded.next().is_some() || found.is_some_and(|e| e.destination != target) {
        return None;
    }
    let root = (history.cold_root.as_ref() == Some(&target)).then_some(0);
    Some((kept, found.map(|e| e.slot).or(root)))
}

fn destination(url: &tauri::Url, fields: &[&str]) -> tauri::Url {
    let mut target = url.clone();
    target.set_fragment(None);
    let query = (!fields.is_empty()).then(|| fields.join("&"));
    target.set_query(query.as_deref());
    target
}

fn retag(url: &tauri::Url, serial: u64, kept: &[&str]) -> Option<tauri::Url> {
    let tag = super::INSTANCE_TAG.as_deref()?;
    let alternate = format!("__reva_transition_{tag}");
    let mut target = url.clone();
    target.set_query(Some(&kept.join("&")));
    let used = |key: &str| target.query_pairs().any(|(name, _)| name == key);
    let mut key = MARKER.to_owned();
    if used(MARKER) {
        key = alternate;
        while used(&key) {
            key.push('_');
        }
    }
    let mut query = format!("{key}={tag}-{serial}");
    for field in kept {
        query.push('&');
        query.push_str(field);
    }
    target.set_query(Some(&query));
    Some(target)
}

#[derive(Debug)]
struct Transition {
    expected: tauri::Url,
    admitted: bool,
    entry: Option<HistoryEntry>,
}

#[derive(Clone, Copy)]
pub(super) struct Sample {
    pub bounds: PhysicalRect,
    pub work_area: Option<PhysicalRect>,
    pub dpi: u32,
    pub nonce: u128,
    pub style: Option<ExStyle>,
    pub handle: Option<WindowHandle>,
}

impl Sample {
    const fn geometry(self) -> NativeGeometry {
        NativeGeometry {
            bounds: self.bounds,
            dpi: self.dpi,
            work_area: self.work_area,
        }
    }

    fn matches_exact(self, live: Option<NativeGeometry>) -> bool {
        live == Some(self.geometry())
    }
}

struct Measurement {
    attempt: u64,
    revocation_only: bool,
    watcher_epoch: u64,
    session: u64,
    generation: u64,
    proof: String,
    sample: Sample,
}

impl Measurement {
    fn matches_observed(&self, live: Option<NativeGeometry>) -> bool {
        if self.revocation_only {
            live.is_some_and(|g| self.sample.bounds == g.bounds && self.sample.dpi == g.dpi)
        } else {
            self.sample.matches_exact(live)
        }
    }
}

impl fmt::Debug for Measurement {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Measurement")
            .field("generation", &self.generation)
            .finish_non_exhaustive()
    }
}

#[derive(Debug)]
struct Fenced {
    initial_pending: bool,
    serial: u64,
    pending: Option<Transition>,
    committed: History,
    lease_id: Weak<Lease>,
    watcher_epoch: u64,
    status: Option<Arc<WatcherStatus>>,
    confirmed: Option<ConfirmedState>,
    measured: Option<Measurement>,
    measuring: Option<u64>,
    concurrent_sample: Option<(u64, Option<NativeGeometry>)>,
    attempt: u64,
    #[cfg(test)]
    commit_gate: Option<Arc<std::sync::Barrier>>,
    consecutive_retries: u8,
    // A blocked redirect chain has no pending target whose Finished can
    // acknowledge it. Quarantine repeats briefly, never schedule a retry.
    blocked_since: Option<std::time::Instant>,
    /// Last session number handed out; `0` before the first.
    issued: u64,
    /// The one session whose writes are accepted. `None` before the current document's first
    /// bootstrap, after every navigation, and once exhausted.
    session: Option<u64>,
    /// Last navigation generation consumed, `0..=MAX_SAFE_REVISION`. Every document start
    /// consumes one, whether or not it gets a token.
    generation: u64,
    /// Token of the document of the latest navigation, the only one a bootstrap may carry.
    /// `None` before the first navigation, after a refused nonce or a failed delivery, and once
    /// exhausted. Earlier tokens are not remembered: they carry an older generation.
    active: Option<DocumentToken>,
    /// Nonce of the last token that became active. Kept when `active` is revoked, so a random
    /// source that repeats itself (`A, A, A`) never activates the repeat.
    last_nonce: Option<u128>,
    /// Set when no unique session or generation is left. Never cleared: only a restart makes a
    /// new store.
    exhausted: bool,
}

#[derive(Debug, Default)]
struct AtomicRect {
    x: AtomicI32,
    y: AtomicI32,
    width: AtomicU32,
    height: AtomicU32,
}

impl AtomicRect {
    fn write(&self, r: PhysicalRect) {
        self.x.store(r.x, Ordering::SeqCst);
        self.y.store(r.y, Ordering::SeqCst);
        self.width.store(r.width, Ordering::SeqCst);
        self.height.store(r.height, Ordering::SeqCst);
    }

    fn read(&self) -> PhysicalRect {
        PhysicalRect {
            x: self.x.load(Ordering::SeqCst),
            y: self.y.load(Ordering::SeqCst),
            width: self.width.load(Ordering::SeqCst),
            height: self.height.load(Ordering::SeqCst),
        }
    }
}

#[derive(Debug, Default)]
struct AuthorityMirror {
    seq: AtomicU64,
    epoch: AtomicU64,
    published: MirrorSlot,
    pending: MirrorSlot,
}

#[derive(Debug, Default)]
struct MirrorSlot {
    kind: AtomicU32,
    attempt: AtomicU64,
    bounds: AtomicRect,
    dpi: AtomicU32,
    has_area: AtomicU32,
    work_area: AtomicRect,
}

const ACTIVE: u32 = 1;
const EMPTY_PUBLISHED: u32 = 2;
const REVOCATION_ONLY_MEASURED: u32 = 3;
const MEASURING_IN_FLIGHT: u32 = 4;

#[derive(Debug, Clone, Copy)]
pub(super) struct SlotView {
    kind: u32,
    pub(super) attempt: u64,
    agrees: bool,
}

impl SlotView {
    pub(super) const fn conflicts(self, cutoff: u64) -> bool {
        self.kind != 0 && self.attempt != 0 && self.attempt <= cutoff && !self.agrees
    }
}

#[derive(Debug)]
pub(super) struct OwnerView {
    pub(super) published: SlotView,
    pub(super) pending: SlotView,
}

impl AuthorityMirror {
    // Serialized by current. Never reacquire snapshot here, even during commit.
    fn sync(&self, state: &Fenced, live_id: u64, published: Option<&RegionSnapshot>) {
        let seq = self.seq.load(Ordering::SeqCst);
        self.seq.store(seq.saturating_add(1), Ordering::SeqCst);
        self.epoch.store(state.watcher_epoch, Ordering::SeqCst);
        if let Some(p) = published.filter(|p| {
            live_id != 0 && p.committed_attempt == live_id && p.watcher_epoch == state.watcher_epoch
        }) {
            let kind = if p.regions.is_empty() {
                EMPTY_PUBLISHED
            } else {
                ACTIVE
            };
            self.published.write(
                kind,
                live_id,
                p.client_bounds.map(|bounds| NativeGeometry {
                    bounds,
                    dpi: p.native_dpi,
                    work_area: p.work_area,
                }),
            );
        } else {
            self.published.write(0, 0, None);
        }
        let (kind, attempt, geometry) = state.measuring.map_or_else(
            || {
                state.measured.as_ref().map_or((0, 0, None), |m| {
                    let kind = if m.revocation_only {
                        REVOCATION_ONLY_MEASURED
                    } else {
                        ACTIVE
                    };
                    (kind, m.attempt, Some(m.sample.geometry()))
                })
            },
            |a| (MEASURING_IN_FLIGHT, a, None),
        );
        self.pending.write(kind, attempt, geometry);
        // Saturation leaves an odd sequence, permanently fail-closed.
        self.seq.store(seq.saturating_add(2), Ordering::SeqCst);
    }
}

impl MirrorSlot {
    fn write(&self, kind: u32, attempt: u64, geometry: Option<NativeGeometry>) {
        self.kind.store(kind, Ordering::SeqCst);
        self.attempt.store(attempt, Ordering::SeqCst);
        if let Some(g) = geometry {
            self.bounds.write(g.bounds);
            self.dpi.store(g.dpi, Ordering::SeqCst);
            self.has_area
                .store(u32::from(g.work_area.is_some()), Ordering::SeqCst);
            if let Some(area) = g.work_area {
                self.work_area.write(area);
            }
        } else {
            self.dpi.store(0, Ordering::SeqCst);
            self.has_area.store(0, Ordering::SeqCst);
        }
    }

    fn read(&self, live: Option<NativeGeometry>) -> SlotView {
        let kind = self.kind.load(Ordering::SeqCst);
        SlotView {
            kind,
            attempt: self.attempt.load(Ordering::SeqCst),
            agrees: self.agrees(kind, live),
        }
    }

    fn agrees(&self, kind: u32, live: Option<NativeGeometry>) -> bool {
        if kind == 0 {
            return true;
        }
        if kind == MEASURING_IN_FLIGHT {
            return false;
        }
        let Some(g) = live else { return false };
        if g.dpi == 0 || self.bounds.read() != g.bounds || self.dpi.load(Ordering::SeqCst) != g.dpi
        {
            return false;
        }
        let area = (self.has_area.load(Ordering::SeqCst) != 0).then(|| self.work_area.read());
        match kind {
            ACTIVE => area == g.work_area,
            EMPTY_PUBLISHED => area.is_none() || area == g.work_area,
            REVOCATION_ONLY_MEASURED => true,
            _ => false,
        }
    }
}

fn fits_height(geometry: NativeGeometry, height: u32) -> bool {
    let Some(area) = geometry.work_area else {
        return false;
    };
    let client = geometry.bounds;
    height > 0
        && i32::try_from(height).is_ok()
        && client.width > 0
        && client.width <= area.width
        && client.y == area.y
        && i64::from(client.x) == i64::from(area.x) + i64::from((area.width - client.width) / 2)
        && height <= area.height
}

/// Holder of the active snapshot; readers always see one complete revision.
#[derive(Debug)]
pub struct RegionStore {
    mirror: AuthorityMirror,
    has_measured: AtomicBool,
    has_confirmed: AtomicBool,
    is_measuring: AtomicBool,
    pub(super) issued_attempt: AtomicU64,
    lost_session: AtomicU64,
    drifted_up_to: AtomicU64,
    live_attempt: AtomicU64,
    current: Mutex<Fenced>,
    // Only nested order: current (writer mutex) -> snapshot (rwlock).
    // Readers take just the latter for one Arc clone. No callbacks under either lock.
    snapshot: RwLock<Arc<RegionSnapshot>>,
}

impl RegionStore {
    /// Store with the empty revision-0 snapshot (everything click-through), no session and no
    /// document token: every bootstrap is refused until the first navigation.
    pub fn new() -> Self {
        Self {
            mirror: AuthorityMirror::default(),
            has_measured: AtomicBool::new(false),
            has_confirmed: AtomicBool::new(false),
            is_measuring: AtomicBool::new(false),
            issued_attempt: AtomicU64::new(0),
            lost_session: AtomicU64::new(0),
            drifted_up_to: AtomicU64::new(0),
            live_attempt: AtomicU64::new(0),
            snapshot: RwLock::new(Arc::new(RegionSnapshot {
                revision: 0,
                authority_generation: 0,
                geometry_generation: 0,
                dpi_scale: 1.0,
                regions: Vec::new(),
                ..RegionSnapshot::default()
            })),
            current: Mutex::new(Fenced {
                initial_pending: true,
                serial: 0,
                pending: None,
                committed: History::default(),
                lease_id: Weak::new(),
                watcher_epoch: 0,
                status: None,
                confirmed: None,
                measured: None,
                measuring: None,
                concurrent_sample: None,
                attempt: 0,
                #[cfg(test)]
                commit_gate: None,
                consecutive_retries: 0,
                blocked_since: None,
                issued: 0,
                session: None,
                generation: 0,
                active: None,
                last_nonce: None,
                exhausted: false,
            }),
        }
    }

    /// The active snapshot.
    pub fn load(&self) -> Arc<RegionSnapshot> {
        Arc::clone(&self.snapshot.read().unwrap_or_else(PoisonError::into_inner))
    }

    // None denotes a torn view. The epoch is also atomic across watch replacement.
    pub(super) fn owner_view(&self, live: Option<NativeGeometry>) -> (u64, Option<OwnerView>) {
        let m = &self.mirror;
        for _ in 0..8 {
            let seq = m.seq.load(Ordering::SeqCst);
            if seq & 1 == 0 {
                let epoch = m.epoch.load(Ordering::SeqCst);
                let published = m.published.read(live);
                let pending = m.pending.read(live);
                if m.seq.load(Ordering::SeqCst) == seq {
                    return (epoch, Some(OwnerView { published, pending }));
                }
            }
        }
        (m.epoch.load(Ordering::SeqCst), None)
    }

    fn set_measured(
        &self,
        state: &mut Fenced,
        value: Option<Measurement>,
        published: Option<&RegionSnapshot>,
    ) {
        state.measured = value;
        self.has_measured
            .store(state.measured.is_some(), Ordering::SeqCst);
        state.measuring = None;
        state.concurrent_sample = None;
        self.is_measuring.store(false, Ordering::SeqCst);
        self.mirror
            .sync(state, self.live_attempt.load(Ordering::SeqCst), published);
    }

    pub(super) fn has_measured(&self) -> bool {
        self.has_measured.load(Ordering::SeqCst)
    }

    pub(super) fn has_confirmed(&self) -> bool {
        self.has_confirmed.load(Ordering::SeqCst)
    }

    pub(super) fn has_authority_work(&self) -> bool {
        self.is_measuring.load(Ordering::SeqCst)
            || self.has_measured()
            || self.live_attempt.load(Ordering::SeqCst) != 0
    }

    pub(super) fn record_observed_drift(&self, cutoff: u64, live: Option<NativeGeometry>) -> bool {
        self.apply_observed_drift(&mut self.lock(), cutoff, live)
    }

    fn apply_observed_drift(
        &self,
        state: &mut Fenced,
        cutoff: u64,
        live: Option<NativeGeometry>,
    ) -> bool {
        let current = self.load();
        let published = (1..=cutoff).contains(&current.committed_attempt) && !current.agrees(live);
        let pending = state
            .measured
            .as_ref()
            .is_some_and(|m| m.attempt <= cutoff && !m.matches_observed(live));
        if published || pending {
            self.mark_drift_up_to(cutoff);
            self.consume_drift(state);
            return true;
        }
        if state.measuring.is_some_and(|a| a <= cutoff) {
            // Different samples in one read interval cannot both match.
            let sample = match state.concurrent_sample {
                Some((_, prior)) if prior != live => None,
                _ => live,
            };
            state.concurrent_sample = Some((cutoff, sample));
        }
        false
    }

    pub(super) fn current_attempt(&self, id: u64) -> bool {
        id != 0
            && id != u64::MAX
            && self.live_attempt.load(Ordering::SeqCst) == id
            && self.drifted_up_to.load(Ordering::SeqCst) < id
    }

    pub(super) fn mark_drift_up_to(&self, cutoff: u64) {
        self.drifted_up_to
            .fetch_max(cutoff.min(u64::MAX - 1), Ordering::SeqCst);
    }

    fn consume_drift(&self, state: &mut Fenced) -> bool {
        if let Some(status) = &state.status {
            let _ = status.drift_seen.swap(false, Ordering::SeqCst);
        }
        let cutoff = self.drifted_up_to.load(Ordering::SeqCst);
        let live = self.live_attempt.load(Ordering::SeqCst);
        let pending = state
            .measuring
            .or_else(|| state.measured.as_ref().map(|m| m.attempt));
        if pending.is_some_and(|a| a <= cutoff) {
            self.invalidate_geometry(state);
            return true;
        }
        if (1..=cutoff).contains(&live) {
            // Retire only the old publication when a newer proof already owns this generation.
            self.clear_geometry(state, pending.is_none());
            return pending.is_none();
        }
        false
    }

    pub(super) fn has_lost_session(&self) -> bool {
        self.lost_session.load(Ordering::Acquire) != 0
    }

    pub(super) fn take_lost_session(&self) -> Option<u64> {
        let session = self.lost_session.swap(0, Ordering::AcqRel);
        (session != 0).then_some(session)
    }

    pub(super) fn drain_drift(&self) {
        self.consume_drift(&mut self.lock());
    }

    fn revoke(&self, state: &mut Fenced, retain: Option<DocumentToken>) {
        let old = self.load();
        let empty = Arc::new(RegionSnapshot {
            watcher_epoch: state.watcher_epoch,
            revision: old.revision,
            authority_generation: old.authority_generation.saturating_add(1),
            geometry_generation: old.geometry_generation,
            dpi_scale: old.dpi_scale,
            regions: Vec::new(),
            ..RegionSnapshot::default()
        });
        // Finish allocation and acquire both locks before the infallible commit.
        let mut visible = self
            .snapshot
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        state.session = None;
        self.live_attempt.store(0, Ordering::SeqCst);
        self.set_measured(state, None, None);
        state.confirmed = None;
        self.has_confirmed.store(false, Ordering::SeqCst);
        state.active = retain;
        *visible = empty;
        drop(visible);
    }

    pub(super) fn geometry_changed(&self) {
        let mut writer = self.lock();
        self.invalidate_geometry(&mut writer);
    }

    #[cfg(test)]
    pub(super) fn invalidate_if_current(&self, observed: &Arc<RegionSnapshot>) -> bool {
        let mut state = self.lock();
        if !Arc::ptr_eq(&self.load(), observed) {
            return false;
        }
        self.invalidate_geometry(&mut state);
        true
    }

    fn invalidate_geometry(&self, writer: &mut Fenced) {
        self.set_measured(writer, None, Some(&self.load()));
        self.clear_geometry(writer, true);
    }

    fn clear_geometry(&self, writer: &mut Fenced, advance: bool) {
        self.live_attempt.store(0, Ordering::SeqCst);
        writer.confirmed = None;
        self.has_confirmed.store(false, Ordering::SeqCst);
        let old = self.load();
        if !old.regions.is_empty() {
            self.lost_session
                .store(old.webview_session, Ordering::Release);
        }
        if (advance && old.geometry_generation >= u64::MAX - 2)
            || old.geometry_generation >= u64::MAX - 1
        {
            self.exhaust(writer);
            return;
        }
        let next = Arc::new(RegionSnapshot {
            watcher_epoch: writer.watcher_epoch,
            geometry_generation: old.geometry_generation.saturating_add(u64::from(advance)),
            revision: old.revision,
            authority_generation: old.authority_generation,
            dpi_scale: old.dpi_scale,
            regions: Vec::new(),
            ..RegionSnapshot::default()
        });
        *self
            .snapshot
            .write()
            .unwrap_or_else(PoisonError::into_inner) = next;
        self.mirror.sync(writer, 0, None);
    }

    fn exhaust(&self, state: &mut Fenced) {
        state.exhausted = true;
        self.revoke(state, None);
    }

    pub(super) fn watch(
        &self,
        lease: &Arc<Lease>,
        status: Arc<WatcherStatus>,
    ) -> std::io::Result<()> {
        let mut state = self.lock();
        if let Some(old) = state.status.take() {
            old.deactivate();
        }
        let Some(epoch) = state.watcher_epoch.checked_add(1) else {
            self.exhaust(&mut state);
            return Err(std::io::Error::other("watcher epoch exhausted"));
        };
        let old = self.load();
        let empty = Arc::new(RegionSnapshot {
            watcher_epoch: epoch,
            revision: old.revision,
            authority_generation: old.authority_generation,
            geometry_generation: old.geometry_generation,
            dpi_scale: old.dpi_scale,
            ..RegionSnapshot::default()
        });
        state.watcher_epoch = epoch;
        state.status = Some(status);
        state.confirmed = None;
        self.has_confirmed.store(false, Ordering::SeqCst);
        self.live_attempt.store(0, Ordering::SeqCst);
        self.set_measured(&mut state, None, None);
        state.lease_id = Arc::downgrade(lease);
        *self
            .snapshot
            .write()
            .unwrap_or_else(PoisonError::into_inner) = empty;
        drop(state);
        Ok(())
    }

    pub(super) fn unwatch(&self, lease: &Weak<Lease>) {
        self.detach(&mut self.lock(), lease);
    }

    pub(super) fn try_unwatch(&self, lease: &Weak<Lease>) {
        let mut state = match self.current.try_lock() {
            Ok(state) => state,
            Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => return,
        };
        self.detach(&mut state, lease);
    }

    fn detach(&self, state: &mut Fenced, lease: &Weak<Lease>) {
        if state.lease_id.ptr_eq(lease) {
            if let Some(status) = state.status.take() {
                status.deactivate();
            }
            state.confirmed = None;
            self.has_confirmed.store(false, Ordering::SeqCst);
            self.live_attempt.store(0, Ordering::SeqCst);
            self.set_measured(state, None, None);
            state.lease_id = Weak::new();
        }
    }

    pub(super) fn observe(
        &self,
        snapshot: &Arc<RegionSnapshot>,
        lease: &Weak<Lease>,
        observed: Option<(u64, bool)>,
    ) {
        if snapshot.committed_attempt == 0 && !self.has_confirmed() {
            return;
        }
        let mut state = self.lock();
        if state.lease_id.ptr_eq(lease) && Arc::ptr_eq(snapshot, &self.load()) {
            state.confirmed = observed
                .filter(|&(seq, passive)| {
                    self.current_attempt(snapshot.committed_attempt)
                        && state.watcher_epoch != 0
                        && snapshot.watcher_epoch == state.watcher_epoch
                        && state.status.as_ref().and_then(|s| s.stable()) == Some(seq)
                        && state.session == Some(snapshot.webview_session)
                        && (passive || !snapshot.regions.is_empty())
                })
                .map(|(mutation_seq, passive)| ConfirmedState {
                    watcher_epoch: state.watcher_epoch,
                    mutation_seq,
                    snapshot: Arc::clone(snapshot),
                    lease_id: lease.clone(),
                    passive,
                });
            self.has_confirmed
                .store(state.confirmed.is_some(), Ordering::SeqCst);
        }
    }

    fn effective(
        &self,
        state: &Fenced,
        snapshot: &Arc<RegionSnapshot>,
        before: Option<u64>,
    ) -> Option<EffectiveReceipt> {
        let c = state.confirmed.as_ref()?;
        if !Arc::ptr_eq(&c.snapshot, snapshot) || !c.lease_id.ptr_eq(&state.lease_id) {
            return None;
        }
        let lease = c.lease_id.upgrade()?;
        let sample = state.measured.as_ref()?.sample;
        if sample.handle.is_some_and(|h| h.raw() != lease.raw()) {
            return None;
        }
        let style = sample.style?;
        let valid = if c.passive {
            style.matches_ignoring(true) && style.is_layered()
        } else {
            !snapshot.regions.is_empty() && style.matches_ignoring(false)
        };
        if !valid
            || state.watcher_epoch == 0
            || snapshot.watcher_epoch != state.watcher_epoch
            || c.watcher_epoch != state.watcher_epoch
            || before != Some(c.mutation_seq)
            || state.status.as_ref()?.stable()? != c.mutation_seq
            || !self.current_attempt(snapshot.committed_attempt)
        {
            return None;
        }
        Some(EffectiveReceipt {
            webview_session: snapshot.webview_session,
            geometry_generation: snapshot.geometry_generation,
            revision: snapshot.revision,
            committed_attempt: snapshot.committed_attempt,
            empty: snapshot.regions.is_empty(),
            passive: c.passive,
        })
    }

    pub(super) fn retry_current(&self, target: &tauri::Url) -> bool {
        self.lock()
            .pending
            .as_ref()
            .is_some_and(|p| !p.admitted && p.expected == *target)
    }

    pub(super) fn decide(&self, url: &tauri::Url, allowed: bool) -> Navigation {
        let mut state = self.lock();
        let initial = std::mem::take(&mut state.initial_pending);
        if !allowed || state.exhausted {
            return Navigation::Block;
        }
        if let Some(p) = state
            .pending
            .as_mut()
            .filter(|p| !p.admitted && p.expected == *url)
        {
            p.admitted = true;
            // Only the uniquely tagged target consumes one admission. A
            // superseded dispatch never entered WebView2's redirect chain.
            state.consecutive_retries += 1;
            return Navigation::Allow;
        }
        // A superseded retry cannot consume the budget or cancel the last pending target.
        let Some((fields, slot)) = app_fields(url, &state.committed) else {
            return Navigation::Block;
        };
        if let Some(blocked) = state.blocked_since {
            if blocked.elapsed() < std::time::Duration::from_secs(1) {
                return Navigation::Block;
            }
            state.blocked_since = None;
            state.consecutive_retries = 0;
        }
        if state.consecutive_retries >= MAX_NAV_RETRIES || state.serial == u64::MAX {
            state.blocked_since = Some(std::time::Instant::now());
            self.revoke(&mut state, None);
            state.pending = None;
            drop(state);
            return Navigation::Block;
        }
        let serial = state.serial + 1;
        let expected = if initial {
            url.clone()
        } else if let Some(target) = retag(url, serial, &fields) {
            target
        } else {
            return Navigation::Block;
        };
        self.revoke(&mut state, None);
        state.serial = serial;
        state.pending = Some(Transition {
            expected: expected.clone(),
            admitted: initial,
            entry: (!initial).then(|| HistoryEntry {
                serial,
                slot: slot.unwrap_or(serial),
                destination: destination(url, &fields),
            }),
        });
        if initial {
            return Navigation::Allow;
        }
        drop(state);
        Navigation::Retry(expected)
    }

    pub(super) fn finished(&self, url: &tauri::Url) {
        let mut state = self.lock();
        state.initial_pending = false;
        if state.pending.as_ref().is_some_and(|p| p.expected == *url) {
            // Finished without Started ends this particular navigation. A
            // superseded redirect's late completion cannot reset the budget
            // because it does not carry the current, uniquely tagged target.
            state.pending = None;
            state.consecutive_retries = 0;
        }
        drop(state);
    }

    pub(super) fn started(
        &self,
        url: &tauri::Url,
        allowed: bool,
        nonce: Option<[u8; 16]>,
    ) -> Result<DocumentToken, RegionError> {
        let mut state = self.lock();
        let initial = std::mem::take(&mut state.initial_pending);
        if !allowed || state.exhausted {
            return Err(RegionError::StaleDocument);
        }
        if initial {
            if app_fields(url, &state.committed).is_none() {
                return Err(RegionError::StaleDocument);
            }
            state.serial = 1;
        } else if !state
            .pending
            .as_ref()
            .is_some_and(|p| p.admitted && p.expected == *url)
        {
            return Err(RegionError::StaleDocument);
        }
        let entry = state.pending.take().and_then(|p| p.entry);
        let token = Self::issue(&mut state, nonce)?;
        if let Some(entry) = entry {
            state.committed.commit(entry);
        } else {
            // Serial one was never tagged. Keep its slot outside the alias cache.
            let mut root = url.clone();
            root.set_fragment(None);
            state.committed.cold_root = Some(root);
            state.committed.cursor = Some(0);
        }
        state.consecutive_retries = 0;
        drop(state);
        Ok(token)
    }

    // Direct store fixtures model one approved decision and its matching start.
    #[cfg(test)]
    pub(crate) fn begin_document(
        &self,
        nonce: Option<[u8; 16]>,
    ) -> Result<DocumentToken, RegionError> {
        let mut state = self.lock();
        self.revoke(&mut state, None);
        state.initial_pending = false;
        state.pending = None;
        let issued = Self::issue(&mut state, nonce);
        drop(state);
        issued
    }

    fn issue(state: &mut Fenced, nonce: Option<[u8; 16]>) -> Result<DocumentToken, RegionError> {
        if state.exhausted {
            return Err(RegionError::SessionExhausted);
        }
        let Some(generation) = state
            .generation
            .checked_add(1)
            .filter(|next| *next <= MAX_SAFE_REVISION)
        else {
            state.exhausted = true;
            return Err(RegionError::SessionExhausted);
        };
        state.generation = generation;
        let nonce = nonce
            .map(u128::from_le_bytes)
            .filter(|nonce| *nonce != 0 && Some(*nonce) != state.last_nonce)
            .ok_or(RegionError::InvalidDocument)?;
        let token = DocumentToken { generation, nonce };
        state.last_nonce = Some(nonce);
        state.active = Some(token);
        Ok(token)
    }

    /// The token script for `token` finished in some JavaScript context and reported
    /// `receipt`. Fails closed whenever the receipt does not show a fresh context taking it:
    /// - `Failed`: nobody holds `token`; it is revoked if still active.
    /// - `Held(g)`: `token` was not installed, so it is revoked if still active. If `g` is the
    ///   active generation, the context that holds the active token also ran another
    ///   navigation's script, so it may be an older document: the active token and its session
    ///   are revoked too.
    pub fn delivered(&self, token: DocumentToken, receipt: Receipt) -> bool {
        let mut state = self.lock();
        let revoke = match receipt {
            Receipt::Installed => false,
            Receipt::Failed => state.active == Some(token),
            Receipt::Held(held) => state
                .active
                .is_some_and(|active| active == token || active.generation == held),
        };
        if revoke {
            self.revoke(&mut state, None);
        }
        drop(state);
        revoke
    }

    /// Bootstrap of the document that holds `token`. Only the token the host gave the document
    /// of the latest navigation is accepted, generation and nonce together; each accepted
    /// bootstrap issues a new session and fences that document's older ones (D-033, F08-01).
    /// The revision is read under the same lock, so the seed and the fence describe one moment.
    ///
    /// # Errors
    /// - [`RegionError::StaleDocument`] for any other token. Nothing changes: no session is
    ///   issued or revoked.
    /// - [`RegionError::SessionExhausted`] when no unique session is left. The store then
    ///   revokes the last session and the token and refuses every later bootstrap and write for
    ///   good.
    pub fn begin_session(&self, token: DocumentToken) -> Result<RegionSeed, RegionError> {
        let mut state = self.lock();
        if state.exhausted {
            return Err(RegionError::SessionExhausted);
        }
        if state.active != Some(token) {
            return Err(RegionError::StaleDocument);
        }
        let Some(next) = state
            .issued
            .checked_add(1)
            .filter(|next| *next <= MAX_SAFE_REVISION)
        else {
            self.revoke(&mut state, None);
            state.exhausted = true;
            return Err(RegionError::SessionExhausted);
        };
        if state.session.is_some() {
            self.revoke(&mut state, Some(token));
        }
        let revision = self.load().revision;
        state.confirmed = None;
        self.has_confirmed.store(false, Ordering::SeqCst);
        state.issued = next;
        state.session = Some(next);
        drop(state);
        Ok(RegionSeed {
            webview_session: next,
            revision,
        })
    }

    fn exhaust_and_wake(
        &self,
        mut state: MutexGuard<'_, Fenced>,
        wake: impl FnOnce(),
    ) -> RegionError {
        self.exhaust(&mut state);
        drop(state);
        wake();
        RegionError::SessionExhausted
    }

    fn start_measurement(&self, state: &mut Fenced) -> u64 {
        state.attempt += 1;
        let attempt = state.attempt;
        state.measuring = Some(attempt);
        state.concurrent_sample = None;
        self.is_measuring.store(true, Ordering::SeqCst);
        state.measured = None;
        self.has_measured.store(false, Ordering::SeqCst);
        let current = self.load();
        self.mirror.sync(
            state,
            self.live_attempt.load(Ordering::SeqCst),
            Some(&current),
        );
        self.issued_attempt.store(attempt, Ordering::SeqCst);
        attempt
    }

    pub(super) fn measure(
        &self,
        session: u64,
        read: impl FnOnce() -> Option<Sample>,
        wake: impl Fn(),
    ) -> Result<(HostGeometry, String, Option<EffectiveReceipt>), RegionError> {
        let mut state = self.lock();
        if self.consume_drift(&mut state) {
            drop(state);
            wake();
            return Err(RegionError::StaleGeometry);
        }
        let before = self.load();
        if state.exhausted {
            return Err(RegionError::SessionExhausted);
        }
        if before.geometry_generation >= u64::MAX - 1 || state.attempt >= u64::MAX - 1 {
            return Err(self.exhaust_and_wake(state, wake));
        }
        if state.session != Some(session) {
            return Err(RegionError::StaleSession {
                got: session,
                current: state.session.unwrap_or(0),
            });
        }
        let attempt = self.start_measurement(&mut state);
        let start_epoch = state.watcher_epoch;
        let owner = state.lease_id.clone();
        let seq = state.status.as_ref().and_then(|s| s.stable());
        drop(state);
        let live = read();
        let read_cutoff = self.issued_attempt.load(Ordering::SeqCst);
        let mut state = self.lock();
        if state.measuring != Some(attempt) {
            let changed = start_epoch != 0
                && state.watcher_epoch == start_epoch
                && state.lease_id.ptr_eq(&owner)
                && self.apply_observed_drift(&mut state, read_cutoff, live.map(Sample::geometry));
            drop(state);
            if changed {
                wake();
            }
            return Err(RegionError::StaleGeometry);
        }
        if state
            .concurrent_sample
            .is_some_and(|(c, g)| c >= attempt && live.is_none_or(|v| !v.matches_exact(g)))
        {
            self.mark_drift_up_to(attempt);
        }
        if self.consume_drift(&mut state) {
            drop(state);
            wake();
            return Err(RegionError::StaleGeometry);
        }
        // A delayed cutoff may have cleared only the older snapshot during read.
        let mut current = self.load();
        if state.exhausted
            || state.session != Some(session)
            || state.attempt != attempt
            || !state.lease_id.ptr_eq(&owner)
            || current.watcher_epoch != before.watcher_epoch
            || current.geometry_generation != before.geometry_generation
        {
            self.set_measured(&mut state, None, Some(&current));
            return Err(RegionError::StaleGeometry);
        }
        let changed =
            current.client_bounds.is_some() && !current.agrees(live.map(Sample::geometry));
        if changed {
            self.clear_geometry(&mut state, true);
            current = self.load();
        }
        let result = live
            .filter(|_| !state.exhausted)
            .ok_or(RegionError::StaleGeometry)
            .and_then(|v| self.record(&mut state, &current, v, session, seq));
        if result.is_err() {
            self.set_measured(&mut state, None, Some(&current));
        }
        let drifted = self.consume_drift(&mut state);
        drop(state);
        if changed || drifted {
            wake();
        }
        if drifted {
            Err(RegionError::StaleGeometry)
        } else {
            result
        }
    }

    fn pin_sample(state: &Fenced, sample: Sample) -> Result<Option<Arc<Lease>>, RegionError> {
        if state.watcher_epoch == 0 && cfg!(test) {
            return Ok(None);
        }
        let lease = state.lease_id.upgrade().ok_or(RegionError::StaleGeometry)?;
        if !state.status.as_ref().is_some_and(|s| s.is_active())
            || sample
                .handle
                .map_or(!cfg!(test), |h| h.raw() != lease.raw())
        {
            return Err(RegionError::StaleGeometry);
        }
        Ok(Some(lease))
    }

    fn record(
        &self,
        state: &mut Fenced,
        before: &Arc<RegionSnapshot>,
        sample: Sample,
        session: u64,
        seq: Option<u64>,
    ) -> Result<(HostGeometry, String, Option<EffectiveReceipt>), RegionError> {
        let _lease = Self::pin_sample(state, sample)?;
        let attempt = state.attempt;
        let scale = f64::from(sample.dpi) / 96.0;
        let nonce = sample.nonce;
        if nonce == 0
            || sample.bounds.width == 0
            || sample.bounds.height == 0
            || !DPI_SCALE_RANGE.contains(&scale)
        {
            return Err(RegionError::StaleGeometry);
        }
        let generation = before.geometry_generation;
        let proof = format!("{session}-{generation}-{attempt}-{nonce:032x}");
        let watcher_epoch = state.watcher_epoch;
        self.set_measured(
            state,
            Some(Measurement {
                attempt,
                revocation_only: false,
                watcher_epoch,
                session,
                generation,
                proof: proof.clone(),
                sample,
            }),
            Some(&self.load()),
        );
        let effective = self.effective(state, before, seq);
        let geometry = HostGeometry {
            client_bounds: Some(sample.bounds),
            work_area: sample.work_area,
            scale_factor: Some(scale),
        };
        Ok((geometry, proof, effective))
    }

    /// Reserve a height-only operation against the latest confirmed empty layout.
    /// No Win32 setter or callbacks may run under the store lock.
    pub(super) fn reserve_height(
        &self,
        session: u64,
        proof: &str,
        handle: WindowHandle,
        height: u32,
    ) -> Result<NativeGeometry, RegionError> {
        let mut state = self.lock();
        if self.consume_drift(&mut state) || state.exhausted || state.session != Some(session) {
            return Err(RegionError::StaleGeometry);
        }
        let current = self.load();
        let measurement = state.measured.as_ref().ok_or(RegionError::StaleGeometry)?;
        let sample = measurement.sample;
        let expected = sample.geometry();
        let seq = state.status.as_ref().and_then(|s| s.stable());
        let ack = self.effective(&state, &current, seq);
        if measurement.revocation_only
            || measurement.proof != proof
            || measurement.session != session
            || measurement.generation != current.geometry_generation
            || measurement.attempt != state.attempt
            || measurement.watcher_epoch != state.watcher_epoch
            || sample.handle.is_none_or(|h| h.raw() != handle.raw())
            || !current.agrees(Some(expected))
            || !ack.is_some_and(|r| r.webview_session == session && r.empty && r.passive)
            || !fits_height(expected, height)
        {
            return Err(RegionError::StaleGeometry);
        }
        let _lease = Self::pin_sample(&state, sample)?;
        self.set_measured(&mut state, None, Some(&current));
        drop(state);
        Ok(expected)
    }

    pub(super) fn revalidate(
        &self,
        proof: Option<&str>,
        empty: bool,
        read: impl FnOnce(WindowHandle) -> Option<NativeGeometry>,
    ) -> bool {
        let state = self.lock();
        let Some(m) = state
            .measured
            .as_ref()
            .filter(|m| Some(m.proof.as_str()) == proof)
        else {
            return true;
        };
        let (attempt, sample) = (m.attempt, m.sample);
        let start_epoch = state.watcher_epoch;
        let owner = state.lease_id.clone();
        drop(state);
        let read_live = || match sample.handle {
            Some(handle) => read(handle),
            None if cfg!(test) => Some(NativeGeometry {
                bounds: sample.bounds,
                dpi: sample.dpi,
                work_area: sample.work_area,
            }),
            None => None,
        };
        let live = read_live();
        let read_cutoff = self.issued_attempt.load(Ordering::SeqCst).max(attempt);
        let mut state = self.lock();
        let Some(m) = state
            .measured
            .as_mut()
            .filter(|m| Some(m.proof.as_str()) == proof)
        else {
            if start_epoch != 0
                && state.watcher_epoch == start_epoch
                && state.lease_id.ptr_eq(&owner)
            {
                self.apply_observed_drift(&mut state, read_cutoff, live);
            }
            return false;
        };
        if let Some(g) = live.filter(|g| g.bounds == sample.bounds && g.dpi == sample.dpi) {
            if !m.revocation_only
                && m.sample.work_area.is_some()
                && m.sample.work_area == g.work_area
            {
                return true;
            }
            if empty {
                m.revocation_only = true;
                m.sample.work_area = g.work_area;
                let prior = self.live_attempt.load(Ordering::SeqCst);
                if prior != 0 && prior < m.attempt {
                    self.mark_drift_up_to(prior);
                    self.clear_geometry(&mut state, false);
                } else {
                    self.mirror.sync(
                        &state,
                        self.live_attempt.load(Ordering::SeqCst),
                        Some(&self.load()),
                    );
                }
                return true;
            }
        }
        self.invalidate_geometry(&mut state);
        drop(state);
        false
    }

    #[cfg(test)]
    fn fixture(&self, session: u64, width: u32, dpi: u32) -> Result<String, RegionError> {
        self.measure(
            session,
            || {
                Some(Sample {
                    bounds: PhysicalRect {
                        x: 0,
                        y: 0,
                        width,
                        height: 2_000_000,
                    },
                    work_area: Some(PhysicalRect {
                        x: 0,
                        y: 0,
                        width,
                        height: 2_000_000,
                    }),
                    style: None,
                    dpi,
                    nonce: 1,
                    handle: None,
                })
            },
            || {},
        )
        .map(|(_, proof, _)| proof)
    }

    // Direct store fixtures model a new measurement for each synthetic layout.
    #[cfg(test)]
    pub(crate) fn apply(
        &self,
        session: u64,
        revision: u64,
        scale: f64,
        regions: Vec<Region>,
    ) -> Result<Arc<RegionSnapshot>, RegionError> {
        validate(scale, &regions)?;
        if revision <= self.load().revision || revision > MAX_SAFE_REVISION {
            return self.publish(session, revision, scale, regions, None);
        }
        let dpi = (48..=768_u32)
            .find(|&n| (f64::from(n) / 96.0 - scale).abs() <= 1e-6)
            .ok_or(RegionError::StaleGeometry)?;
        let proof = match self.fixture(session, 2_000_000, dpi) {
            Ok(proof) => Some(proof),
            Err(RegionError::StaleSession { .. }) => None,
            Err(error) => return Err(error),
        };
        self.publish(session, revision, scale, regions, proof.as_deref())
    }

    /// Validates the whole payload, then replaces the snapshot in one step. The session check
    /// and the swap share one lock with [`Self::begin_session`] and navigation revocation,
    /// so no write of a fenced session lands after a newer bootstrap or a navigation.
    ///
    /// The active revision therefore never exceeds [`MAX_SAFE_REVISION`]: every reader,
    /// including the bootstrap seed, gets a value JavaScript can represent and increment.
    ///
    /// # Errors
    /// Returns a [`RegionError`] without applying the payload. Drift still revokes authority.
    pub(super) fn publish(
        &self,
        webview_session: u64,
        revision: u64,
        dpi_scale: f64,
        regions: Vec<Region>,
        proof: Option<&str>,
    ) -> Result<Arc<RegionSnapshot>, RegionError> {
        let empty = regions.is_empty();
        let validation = validate(dpi_scale, &regions);
        let mut current = self.lock();
        let result = validation.and_then(|()| {
            self.publish_checked(
                &mut current,
                webview_session,
                revision,
                dpi_scale,
                regions,
                proof,
            )
        });
        if empty
            && result.is_err()
            && current
                .measured
                .as_ref()
                .is_some_and(|m| m.revocation_only && proof.is_some_and(|p| m.proof == p))
        {
            self.invalidate_geometry(&mut current);
        }
        drop(current);
        result
    }

    fn publish_checked(
        &self,
        current: &mut Fenced,
        webview_session: u64,
        revision: u64,
        dpi_scale: f64,
        regions: Vec<Region>,
        proof: Option<&str>,
    ) -> Result<Arc<RegionSnapshot>, RegionError> {
        if self.consume_drift(current) {
            return Err(RegionError::StaleGeometry);
        }
        if current.exhausted {
            return Err(RegionError::SessionExhausted);
        }
        if current.session != Some(webview_session) {
            return Err(RegionError::StaleSession {
                got: webview_session,
                current: current.session.unwrap_or(0),
            });
        }
        let old = self.load();
        if old.geometry_generation >= u64::MAX - 1 || current.attempt == u64::MAX {
            self.exhaust(current);
            return Err(RegionError::SessionExhausted);
        }
        let active = old.revision;
        if active >= MAX_SAFE_REVISION {
            return Err(RegionError::RevisionExhausted { current: active });
        }
        if revision > MAX_SAFE_REVISION {
            return Err(RegionError::UnsafeRevision { got: revision });
        }
        if revision <= active {
            return Err(RegionError::StaleRevision {
                got: revision,
                current: active,
            });
        }
        let measured = current
            .measured
            .as_ref()
            .filter(|m| {
                m.session == webview_session
                    && m.watcher_epoch == current.watcher_epoch
                    && (regions.is_empty() || (!m.revocation_only && m.sample.work_area.is_some()))
                    && m.generation == old.geometry_generation
                    && Some(m.proof.as_str()) == proof
                    && (f64::from(m.sample.dpi) / 96.0 - dpi_scale).abs() <= 1e-6
            })
            .ok_or(RegionError::StaleGeometry)?;
        let _lease = Self::pin_sample(current, measured.sample)?;
        let bounds = measured.sample.bounds;
        let size = |n| i32::try_from(n).map_err(|_| RegionError::StaleGeometry);
        let next = Arc::new(RegionSnapshot {
            watcher_epoch: current.watcher_epoch,
            revision,
            authority_generation: old.authority_generation,
            geometry_generation: old.geometry_generation,
            webview_session,
            committed_attempt: measured.attempt,
            client_bounds: Some(bounds),
            work_area: measured.sample.work_area,
            native_dpi: measured.sample.dpi,
            dpi_scale,
            regions,
        });
        if !next.fits_within(size(bounds.width)?, size(bounds.height)?) {
            return Err(RegionError::StaleGeometry);
        }
        self.commit_snapshot(current, old.committed_attempt, next)
    }

    fn commit_snapshot(
        &self,
        current: &mut Fenced,
        prior: u64,
        next: Arc<RegionSnapshot>,
    ) -> Result<Arc<RegionSnapshot>, RegionError> {
        let mut visible = self
            .snapshot
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        if self.drifted_up_to.load(Ordering::SeqCst) >= next.committed_attempt {
            drop(visible);
            self.invalidate_geometry(current);
            return Err(RegionError::StaleGeometry);
        }
        // Retire the old attempt before its slot disappears from a delayed owner's view.
        if prior != 0 && prior < next.committed_attempt {
            self.mark_drift_up_to(prior);
        }
        // Publish the stricter empty-snapshot rules before the attempt goes live.
        // Keep has_measured set until live_attempt takes over for has_authority_work.
        current.measured = None;
        current.measuring = None;
        current.concurrent_sample = None;
        self.mirror
            .sync(current, next.committed_attempt, Some(&next));
        let installed = self
            .live_attempt
            .compare_exchange(
                prior,
                next.committed_attempt,
                Ordering::SeqCst,
                Ordering::SeqCst,
            )
            .is_ok();
        #[cfg(test)]
        if let Some(gate) = current.commit_gate.take() {
            gate.wait();
            gate.wait();
        }
        if !installed || self.drifted_up_to.load(Ordering::SeqCst) >= next.committed_attempt {
            drop(visible);
            self.invalidate_geometry(current);
            return Err(RegionError::StaleGeometry);
        }
        current.confirmed = None;
        self.has_confirmed.store(false, Ordering::SeqCst);
        self.has_measured.store(false, Ordering::SeqCst);
        self.is_measuring.store(false, Ordering::SeqCst);
        *visible = Arc::clone(&next);
        drop(visible);
        Ok(next)
    }

    #[cfg(test)]
    pub(super) fn pause_commit(&self, gate: Arc<std::sync::Barrier>) {
        self.lock().commit_gate = Some(gate);
    }

    #[cfg(test)]
    pub(super) fn hold_snapshot(&self) -> impl Drop + '_ {
        self.snapshot
            .write()
            .unwrap_or_else(PoisonError::into_inner)
    }

    #[cfg(test)]
    pub(super) fn hold_writer(&self) -> impl Drop + '_ {
        self.lock()
    }

    fn lock(&self) -> MutexGuard<'_, Fenced> {
        // Revocation has no fallible work between fence mutation and publication.
        self.current.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod interactive_regions {
    use super::*;

    fn region(id: &str, x: f64, y: f64, w: f64, h: f64) -> Region {
        Region {
            id: id.to_owned(),
            x,
            y,
            w,
            h,
            margin: 10.0,
        }
    }

    /// Random-source output `n` (little endian). Tests pick it; production draws it from the OS.
    fn nonce(n: u128) -> [u8; 16] {
        n.to_le_bytes()
    }

    /// A document starts loading with random output `n`; returns the token the host handed it.
    fn navigate(store: &RegionStore, n: u128) -> DocumentToken {
        let started = store.begin_document(Some(nonce(n)));
        assert!(started.is_ok(), "start with nonce {n}: {started:?}");
        started.unwrap_or(DocumentToken {
            generation: 0,
            nonce: 0,
        })
    }

    fn session(store: &RegionStore, token: DocumentToken) -> u64 {
        store
            .begin_session(token)
            .map_or(0, |seed| seed.webview_session)
    }

    /// Store with one started and bootstrapped document, as every webview starts.
    fn fenced() -> (RegionStore, u64) {
        let store = RegionStore::new();
        let token = navigate(&store, 1);
        let session = session(&store, token);
        (store, session)
    }

    fn ids(snapshot: &RegionSnapshot) -> Vec<&str> {
        snapshot.regions.iter().map(|r| r.id.as_str()).collect()
    }

    #[test]
    fn newer_revision_replaces_whole_snapshot() {
        let (store, s) = fenced();
        let first = vec![
            region("main-island", 620.0, 8.0, 126.0, 42.0),
            region("pill-1", 500.0, 8.0, 100.0, 36.0),
        ];
        assert!(store.apply(s, 1, 1.25, first).is_ok());
        let held = store.load();

        let second = vec![region("calendar-dock", 470.0, 58.0, 430.0, 260.0)];
        assert!(store.apply(s, 2, 1.5, second).is_ok());

        let now = store.load();
        assert_eq!(now.revision, 2);
        assert!((now.dpi_scale - 1.5).abs() < f64::EPSILON);
        assert_eq!(ids(&now), ["calendar-dock"]);
        // a reader that loaded revision 1 keeps a complete revision 1
        assert_eq!(held.revision, 1);
        assert_eq!(ids(&held), ["main-island", "pill-1"]);
    }

    #[test]
    fn stale_and_equal_revisions_are_rejected() {
        let (store, s) = fenced();
        assert!(
            store
                .apply(s, 5, 1.0, vec![region("a", 0.0, 0.0, 10.0, 10.0)])
                .is_ok()
        );
        for stale in [4, 5, 0] {
            let result = store.apply(s, stale, 2.0, vec![region("b", 0.0, 0.0, 10.0, 10.0)]);
            assert_eq!(
                result.map(|s| s.revision),
                Err(RegionError::StaleRevision {
                    got: stale,
                    current: 5
                })
            );
        }
        let now = store.load();
        assert_eq!(now.revision, 5);
        assert_eq!(ids(&now), ["a"]);
    }

    /// B2: 2^53 and above cannot be counted past by the frontend, so native refuses them.
    #[test]
    fn revisions_above_the_js_safe_integer_are_rejected() {
        assert_eq!(MAX_SAFE_REVISION, 9_007_199_254_740_991);
        let (store, s) = fenced();
        assert!(
            store
                .apply(s, 5, 1.0, vec![region("a", 0.0, 0.0, 10.0, 10.0)])
                .is_ok()
        );
        for unsafe_revision in [MAX_SAFE_REVISION + 1, MAX_SAFE_REVISION + 2, u64::MAX] {
            let result = store.apply(
                s,
                unsafe_revision,
                2.0,
                vec![region("b", 0.0, 0.0, 10.0, 10.0)],
            );
            assert_eq!(
                result.map(|s| s.revision),
                Err(RegionError::UnsafeRevision {
                    got: unsafe_revision
                })
            );
        }
        // nothing changed, and the next ordinary revision still goes through
        let now = store.load();
        assert_eq!(now.revision, 5);
        assert!((now.dpi_scale - 1.0).abs() < f64::EPSILON);
        assert_eq!(ids(&now), ["a"]);
        assert!(store.apply(s, 6, 1.0, Vec::new()).is_ok());
        assert_eq!(store.load().revision, 6);
    }

    /// B2: 2^53 - 1 is the last revision. After it every proposal gets the explicit
    /// exhaustion error and the snapshot stays whole; nothing wraps, resets or goes backwards.
    #[test]
    fn the_last_safe_revision_is_accepted_once_and_then_the_counter_is_exhausted() {
        let (store, s) = fenced();
        assert!(
            store
                .apply(s, MAX_SAFE_REVISION - 1, 1.0, Vec::new())
                .is_ok()
        );
        // strict monotonicity still holds right below the limit
        assert_eq!(
            store
                .apply(s, MAX_SAFE_REVISION - 1, 1.0, Vec::new())
                .map(|s| s.revision),
            Err(RegionError::StaleRevision {
                got: MAX_SAFE_REVISION - 1,
                current: MAX_SAFE_REVISION - 1
            })
        );
        let last = vec![region("last", 0.0, 0.0, 10.0, 10.0)];
        assert_eq!(
            store
                .apply(s, MAX_SAFE_REVISION, 1.0, last)
                .map(|s| s.revision),
            Ok(MAX_SAFE_REVISION)
        );

        let exhausted = Err(RegionError::RevisionExhausted {
            current: MAX_SAFE_REVISION,
        });
        for next in [MAX_SAFE_REVISION + 1, MAX_SAFE_REVISION, 1, 0, u64::MAX] {
            let result = store.apply(s, next, 2.0, vec![region("x", 0.0, 0.0, 1.0, 1.0)]);
            assert_eq!(result.map(|s| s.revision), exhausted, "proposal {next}");
        }
        let now = store.load();
        assert_eq!(now.revision, MAX_SAFE_REVISION);
        assert_eq!(ids(&now), ["last"]);
        // the seed handed to JavaScript is exact: it survives a round trip through f64
        #[expect(
            clippy::cast_precision_loss,
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "the test checks exactly that this cast loses nothing"
        )]
        let through_double = now.revision as f64 as u64;
        assert_eq!(through_double, now.revision);
    }

    #[test]
    fn one_invalid_region_rejects_entire_payload() {
        let (store, s) = fenced();
        assert!(
            store
                .apply(s, 1, 1.0, vec![region("a", 0.0, 0.0, 10.0, 10.0)])
                .is_ok()
        );

        let bad_geometry = vec![
            region("ok", 0.0, 0.0, 10.0, 10.0),
            region("bad", 0.0, 0.0, f64::NAN, 10.0),
        ];
        assert_eq!(
            store.apply(s, 2, 1.0, bad_geometry).map(|s| s.revision),
            Err(RegionError::InvalidGeometry {
                id: "bad".to_owned()
            })
        );
        let duplicate = vec![
            region("x", 0.0, 0.0, 1.0, 1.0),
            region("x", 5.0, 5.0, 1.0, 1.0),
        ];
        assert_eq!(
            store.apply(s, 2, 1.0, duplicate).map(|s| s.revision),
            Err(RegionError::DuplicateId("x".to_owned()))
        );
        assert_eq!(
            store
                .apply(s, 2, f64::INFINITY, Vec::new())
                .map(|s| s.revision),
            Err(RegionError::InvalidDpiScale(f64::INFINITY))
        );
        assert_eq!(
            store
                .apply(s, 2, 1.0, vec![region("", 0.0, 0.0, 1.0, 1.0)])
                .map(|s| s.revision),
            Err(RegionError::InvalidId { index: 0 })
        );
        let zero_width = vec![region("z", 0.0, 0.0, 0.0, 1.0)];
        assert!(store.apply(s, 2, 1.0, zero_width).is_err());

        // nothing above leaked into the active snapshot
        let now = store.load();
        assert_eq!(now.revision, 1);
        assert_eq!(ids(&now), ["a"]);
    }

    #[test]
    fn empty_region_list_is_a_valid_snapshot() {
        let (store, s) = fenced();
        assert!(store.apply(s, 1, 1.0, Vec::new()).is_ok());
        assert_eq!(store.load().nearest(10, 10), None);
    }

    #[test]
    fn hit_distance_maps_physical_to_logical_at_each_scale() {
        // logical rect x 100..200, y 10..50, margin 10 => hit box x 90..210, y 0..60
        for scale in [1.0, 1.25, 1.5, 2.0] {
            let snapshot = RegionSnapshot {
                authority_generation: 1,
                geometry_generation: 1,
                revision: 1,
                dpi_scale: scale,
                regions: vec![region("main-island", 100.0, 10.0, 100.0, 40.0)],
                ..RegionSnapshot::default()
            };
            let px = |logical: f64| {
                let physical = (logical * scale).round();
                assert!(physical.abs() < f64::from(i32::MAX));
                #[expect(
                    clippy::cast_possible_truncation,
                    reason = "test input, range asserted above"
                )]
                let physical = physical as i32;
                physical
            };
            let inside = snapshot.nearest(px(150.0), px(30.0));
            assert_eq!(inside, Some((0.0, "main-island")), "scale {scale}");
            let in_margin = snapshot.nearest(px(92.0), px(30.0));
            assert_eq!(in_margin.map(|hit| hit.0), Some(0.0), "scale {scale}");
            let outside = snapshot.nearest(px(40.0), px(30.0)).map(|hit| hit.0);
            assert!(
                outside.is_some_and(|d| (d - 50.0).abs() < 1.0),
                "scale {scale}: {outside:?}"
            );
        }
    }

    #[test]
    fn nearest_picks_the_closest_region() {
        let snapshot = RegionSnapshot {
            authority_generation: 1,
            geometry_generation: 1,
            revision: 1,
            dpi_scale: 1.0,
            regions: vec![
                region("left", 0.0, 0.0, 50.0, 20.0),
                region("right", 300.0, 0.0, 50.0, 20.0),
            ],
            ..RegionSnapshot::default()
        };
        assert_eq!(snapshot.nearest(250, 10).map(|hit| hit.1), Some("right"));
        assert_eq!(snapshot.nearest(90, 10).map(|hit| hit.1), Some("left"));
    }

    #[test]
    fn fits_within_uses_physical_client_size() {
        let snapshot = RegionSnapshot {
            authority_generation: 1,
            geometry_generation: 1,
            revision: 1,
            dpi_scale: 1.25,
            regions: vec![region("calendar-dock", 225.0, 58.0, 430.0, 260.0)],
            ..RegionSnapshot::default()
        };
        assert!(snapshot.fits_within(1100, 420)); // 880 x 336 logical
        assert!(!snapshot.fits_within(1100, 80)); // 64 logical px tall
    }

    #[test]
    fn error_serializes_with_stable_code() {
        let error = RegionError::StaleRevision { got: 1, current: 2 };
        let json = serde_json::to_value(&error).ok();
        assert_eq!(
            json.as_ref()
                .and_then(|v| v.get("code"))
                .and_then(|v| v.as_str()),
            Some("regions/stale-revision")
        );
        assert_eq!(
            RegionError::UnsafeRevision { got: 1 << 53 }.code(),
            "regions/unsafe-revision"
        );
        assert_eq!(
            RegionError::RevisionExhausted {
                current: MAX_SAFE_REVISION
            }
            .code(),
            "regions/revision-exhausted"
        );
        assert_eq!(
            RegionError::StaleSession { got: 1, current: 2 }.code(),
            "regions/stale-session"
        );
    }

    fn shape(id: &str) -> Vec<Region> {
        vec![region(id, 0.0, 0.0, 10.0, 10.0)]
    }

    /// Readback: the active revision and its region ids.
    fn readback(store: &RegionStore) -> (u64, Vec<String>) {
        let now = store.load();
        (
            now.revision,
            ids(&now).into_iter().map(str::to_owned).collect(),
        )
    }

    /// Last issued session and the accepted one, read under one lock.
    fn fence(store: &RegionStore) -> (u64, Option<u64>) {
        let state = store.lock();
        (state.issued, state.session)
    }

    fn stale(got: u64, current: u64) -> Result<u64, RegionError> {
        Err(RegionError::StaleSession { got, current })
    }

    /// R2 probe 1 and 10: OLD holds token A and a session; the navigation to NEW makes B the
    /// token. A is refused, no session is issued, and OLD's session writes nothing, whatever
    /// revision it carries. Only the accepted revision survives.
    #[test]
    fn r2_probe_1_old_token_is_refused_after_the_navigation() {
        let store = RegionStore::new();
        let a = navigate(&store, 0xA);
        let old = session(&store, a);
        assert_eq!(old, 1);
        assert!(store.apply(old, 1, 1.0, shape("old-document")).is_ok());

        let _b = navigate(&store, 0xB);
        let issued = store.lock().issued;
        assert_eq!(store.begin_session(a), Err(RegionError::StaleDocument));
        assert_eq!(store.lock().issued, issued, "no session issued to OLD");
        assert_eq!(store.lock().session, None);
        for revision in [2, 3, MAX_SAFE_REVISION] {
            let result = store.apply(old, revision, 1.0, shape("old-document"));
            assert_eq!(result.map(|s| s.revision), stale(old, 0), "rev {revision}");
        }
        assert_eq!(readback(&store), (1, Vec::new()));
    }

    #[test]
    fn snapshot_readers_pin_only_their_own_publication() -> Result<(), RegionError> {
        let store = RegionStore::new();
        let token = navigate(&store, 1);
        let first = session(&store, token);
        let before = store.apply(first, 7, 1.0, shape("a"))?;
        let pinned = Arc::downgrade(&before);
        let writer = store.lock();
        assert!(Arc::ptr_eq(&store.load(), &before));
        drop(writer);
        assert_eq!(before.nearest(5, 5), Some((0.0, "a")));
        store.geometry_changed();
        assert_eq!(readback(&store), (7, Vec::new()));
        assert_eq!(store.load().nearest(5, 5), None);
        assert!(store.apply(first, 7, 1.0, shape("a")).is_err());
        assert_eq!(store.load().nearest(5, 5), None);
        for _ in 0..256 {
            let old = Arc::downgrade(&store.load());
            store.geometry_changed();
            assert!(old.upgrade().is_none());
        }
        let moved = store.load();
        assert!(moved.geometry_generation > before.geometry_generation);
        assert_eq!(moved.authority_generation, before.authority_generation);
        drop(before);
        assert!(pinned.upgrade().is_none());
        let fresh = store.apply(first, 8, 1.0, shape("fresh"))?;
        assert_eq!(fresh.nearest(5, 5), Some((0.0, "fresh")));
        store.apply(first, 9, 1.0, Vec::new())?;
        assert_eq!(readback(&store), (9, Vec::new()));
        assert!(store.apply(first, 8, 1.0, shape("fresh")).is_err());
        let moved = store.apply(first, 10, 1.0, shape("b"))?;
        let seed = store.begin_session(token)?;
        let empty = store.load();
        assert_eq!(readback(&store), (10, Vec::new()));
        assert!(empty.authority_generation > moved.authority_generation);
        assert_eq!(empty.geometry_generation, moved.geometry_generation);
        let live = store.apply(seed.webview_session, 11, 1.0, shape("b"))?;
        assert!(store.delivered(token, Receipt::Failed));
        assert_eq!(readback(&store), (11, Vec::new()));
        assert!(store.load().authority_generation > live.authority_generation);
        Ok(())
    }

    #[test]
    fn lost_active_geometry_notifies_once_and_allows_a_fresh_measurement() -> Result<(), RegionError>
    {
        let (store, session) = fenced();
        let rect = || vec![region("pill", 10.0, 0.0, 10.0, 10.0)];
        let proof = store.fixture(session, 80, 96)?;
        let first = store.publish(session, 7, 1.0, rect(), Some(&proof))?;
        assert_eq!(store.take_lost_session(), None);
        assert!(store.record_observed_drift(first.committed_attempt, None));
        assert_eq!(store.take_lost_session(), Some(session));
        assert_eq!(store.take_lost_session(), None);
        assert_eq!(store.load().nearest(15, 5), None);
        let proof = store.fixture(session, 80, 96)?;
        let live = store.publish(session, 8, 1.0, rect(), Some(&proof))?;
        assert_eq!(live.nearest(15, 5), Some((0.0, "pill")));
        assert!(!store.record_observed_drift(first.committed_attempt, None));
        assert_eq!(store.take_lost_session(), None);
        Ok(())
    }

    #[test]
    fn delayed_geometry_requires_a_new_measurement() -> Result<(), RegionError> {
        let (store, s) = fenced();
        let rect = |x| vec![region("pill", x, 0.0, 10.0, 10.0)];
        let measure = |w| store.fixture(s, w, 96);
        let first = measure(80)?;
        store.publish(s, 7, 1.0, rect(10.0), Some(&first))?;
        let delayed = measure(80)?;
        store.geometry_changed();
        assert_eq!(
            store.publish(s, 8, 1.0, rect(10.0), Some(&delayed)),
            Err(RegionError::StaleGeometry)
        );
        let fresh = measure(160)?;
        for proof in [None, Some(delayed.as_str()), Some("forged")] {
            assert_eq!(
                store.publish(s, 8, 1.0, rect(10.0), proof),
                Err(RegionError::StaleGeometry)
            );
            assert_eq!(readback(&store), (7, Vec::new()));
            assert_eq!(store.load().nearest(15, 5), None);
        }
        let live = store.publish(s, 8, 1.0, rect(90.0), Some(&fresh))?;
        assert_eq!(live.nearest(95, 5), Some((0.0, "pill")));
        assert_ne!(live.nearest(15, 5), Some((0.0, "pill")));
        assert_eq!(
            store.publish(s, 9, 1.0, rect(10.0), Some(&fresh)),
            Err(RegionError::StaleGeometry)
        );
        assert_eq!(
            store.measure(
                s,
                || {
                    store.geometry_changed();
                    None
                },
                || {}
            ),
            Err(RegionError::StaleGeometry)
        );
        Ok(())
    }

    #[test]
    fn max_minus_two_exhausts_only_on_advance() -> Result<(), RegionError> {
        for advance in [false, true] {
            let (store, s) = fenced();
            let mut snap = (*store.apply(s, 7, 1., shape("a"))?).clone();
            snap.geometry_generation = u64::MAX - 2;
            let cutoff = snap.committed_attempt;
            *store
                .snapshot
                .write()
                .unwrap_or_else(PoisonError::into_inner) = Arc::new(snap);
            let proof = if advance {
                None
            } else {
                Some(store.fixture(s, 2_000_000, 96)?)
            };
            store.mark_drift_up_to(cutoff);
            store.drain_drift();
            assert_eq!(store.lock().exhausted, advance);
            assert!(!store.current_attempt(cutoff));
            if let Some(p) = proof {
                let next = store.publish(s, 8, 1., shape("b"), Some(&p))?;
                assert_eq!(next.geometry_generation, u64::MAX - 2);
            }
        }
        Ok(())
    }

    #[test]
    fn late_resize_and_counter_exhaustion_clear_hits() -> Result<(), RegionError> {
        let (store, s) = fenced();
        let proof = store.fixture(s, 80, 96)?;
        store.publish(s, 7, 1.0, shape("a"), Some(&proof))?;
        assert_eq!(store.load().nearest(15, 5), Some((0.0, "a")));
        let old = store.fixture(s, 80, 96)?;
        let fresh = store.fixture(s, 160, 96)?;
        assert_eq!(store.load().regions.len(), 0);
        assert!(store.publish(s, 8, 1.0, shape("b"), Some(&old)).is_err());
        store.publish(s, 8, 1.0, shape("b"), Some(&fresh))?;
        let mut last = (*store.load()).clone();
        last.geometry_generation = u64::MAX - 1;
        *store
            .snapshot
            .write()
            .unwrap_or_else(PoisonError::into_inner) = Arc::new(last);
        let woke = std::cell::Cell::new(false);
        assert!(store.measure(s, || None, || woke.set(true)).is_err());
        assert!(woke.get() && store.lock().exhausted);
        assert_eq!(store.load().regions.len(), 0);
        assert!(store.apply(s, 9, 1.0, shape("a")).is_err());
        Ok(())
    }

    #[test]
    fn exhausted_attempt_cancels_outer_read() -> Result<(), RegionError> {
        let (store, s) = fenced();
        store.apply(s, 7, 1.0, shape("a"))?;
        store.lock().attempt = u64::MAX - 2;
        let result = store.measure(
            s,
            || {
                assert!(store.fixture(s, 80, 96).is_err());
                Some(Sample {
                    bounds: PhysicalRect {
                        x: 0,
                        y: 0,
                        width: 80,
                        height: 32,
                    },
                    work_area: None,
                    style: None,
                    dpi: 96,
                    nonce: 2,
                    handle: None,
                })
            },
            || {},
        );
        assert!(result.is_err() && store.lock().measured.is_none());
        assert!(store.lock().exhausted && store.load().regions.is_empty());
        assert!(store.fixture(s, 80, 96).is_err());
        Ok(())
    }

    #[test]
    fn retry_loses_both_before_navigate_and_at_admission() -> anyhow::Result<()> {
        let store = RegionStore::new();
        let url = "http://tauri.localhost/".parse()?;
        store.started(&url, true, Some(nonce(1)))?;
        let retry = || -> anyhow::Result<tauri::Url> {
            let Navigation::Retry(target) = store.decide(&url, true) else {
                anyhow::bail!("missing retry");
            };
            Ok(target)
        };
        let a = retry()?;
        assert!(store.retry_current(&a));
        let b = retry()?;
        assert!(!store.retry_current(&a));
        assert!(matches!(store.decide(&b, true), Navigation::Allow));
        let token = store.started(&b, true, Some(nonce(2)))?;
        let s = session(&store, token);
        store.apply(s, 1, 1.0, shape("live"))?;
        assert!(!store.retry_current(&a));
        assert!(store.started(&a, true, Some(nonce(3))).is_err());
        assert!(matches!(store.decide(&a, true), Navigation::Block));
        assert_eq!(store.lock().session, Some(s));
        assert_eq!(readback(&store), (1, vec![String::from("live")]));
        let _first = retry()?;
        let _second = retry()?;
        let last = retry()?;
        assert!(matches!(store.decide(&a, true), Navigation::Block));
        assert!(store.retry_current(&last));
        Ok(())
    }

    #[test]
    fn four_superseded_dispatches_do_not_consume_admissions() -> anyhow::Result<()> {
        let store = RegionStore::new();
        let url = "http://tauri.localhost/layout".parse()?;
        let token = store.started(&url, true, Some([1; 16]))?;
        let old = session(&store, token);
        let mut delayed = Vec::new();
        for _ in 0..4 {
            let Navigation::Retry(target) = store.decide(&url, true) else {
                anyhow::bail!("pre-dispatch request consumed a retry");
            };
            delayed.push(target);
        }
        let Navigation::Retry(fresh) = store.decide(&url, true) else {
            anyhow::bail!("independent navigation blocked");
        };
        for stale in delayed {
            assert!(!store.retry_current(&stale));
            assert!(matches!(store.decide(&stale, true), Navigation::Block));
            store.finished(&stale);
            assert!(store.started(&stale, true, Some([2; 16])).is_err());
        }
        assert!(store.retry_current(&fresh));
        assert!(matches!(store.decide(&fresh, true), Navigation::Allow));
        let next = store.started(&fresh, true, Some([3; 16]))?;
        let fresh_session = session(&store, next);
        assert!(fresh_session > old);
        store.apply(fresh_session, 1, 1.0, shape("fresh"))?;
        Ok(())
    }

    #[test]
    fn stripping_redirects_stop_after_three_retries() -> anyhow::Result<()> {
        let store = RegionStore::new();
        let url = "http://tauri.localhost/layout".parse()?;
        let token = store.started(&url, true, Some([1; 16]))?;
        store.apply(session(&store, token), 7, 1.0, shape("old"))?;
        let mut last = url.clone();
        for _ in 0..MAX_NAV_RETRIES {
            let Navigation::Retry(target) = store.decide(&url, true) else {
                anyhow::bail!("retry missing");
            };
            assert!(matches!(store.decide(&target, true), Navigation::Allow));
            // A late Finished from the previous target is not a cancellation
            // of this redirect and must not refill its retry budget.
            store.finished(&last);
            last = target;
        }
        let before = store.load();
        assert!(matches!(store.decide(&url, true), Navigation::Block));
        assert!(store.load().authority_generation > before.authority_generation);
        assert_eq!(readback(&store), (7, Vec::new()));
        assert!(store.started(&last, true, Some([2; 16])).is_err());
        assert!(matches!(store.decide(&url, true), Navigation::Block));
        // No automatic retry. Only a new trusted request after the cooldown.
        store.lock().blocked_since =
            std::time::Instant::now().checked_sub(std::time::Duration::from_secs(2));
        assert!(matches!(store.decide(&last, true), Navigation::Block));
        let Navigation::Retry(next) = store.decide(&url, true) else {
            anyhow::bail!("independent trusted navigation did not recover");
        };
        assert!(matches!(store.decide(&next, true), Navigation::Allow));
        assert!(store.started(&next, true, Some([3; 16])).is_ok());
        Ok(())
    }

    #[test]
    fn decoded_markers_share_one_classifier() -> anyhow::Result<()> {
        let Some(t) = super::super::INSTANCE_TAG.as_deref() else {
            anyhow::bail!("no instance tag");
        };
        let mut history = History::default();
        let parse = |q: &str| tauri::Url::parse(&format!("http://tauri.localhost/?{q}#frag"));
        let app = "%5F%5Freva_nav=app&&x=a%2Bb&";
        for serial in [2, 3] {
            history.commit(HistoryEntry {
                serial,
                slot: serial,
                destination: destination(&parse(app)?, &[app]),
            });
        }
        for suffix in [
            "",
            "0",
            "+2",
            "%2B2",
            "02",
            "4",
            "x",
            "18446744073709551616",
        ] {
            for key in [MARKER, "%5F%5Freva_nav"] {
                let url = parse(&format!("{key}={t}%2D{suffix}"))?;
                assert!(app_fields(&url, &history).is_none());
            }
        }
        for id in [2, 3, 4] {
            let url = parse(&format!("{MARKER}={t}-2&__reva_transition_{t}_={t}-{id}"))?;
            assert!(app_fields(&url, &history).is_none());
        }
        let url = parse(&format!("%5F%5Freva_nav={t}%2D2&{app}"))?;
        let Some((fields, _)) = app_fields(&url, &history) else {
            anyhow::bail!("committed entry");
        };
        let Some(target) = retag(&url, 4, &fields) else {
            anyhow::bail!("retag");
        };
        let expected = format!("__reva_transition_{t}={t}-4&{app}");
        assert_eq!(target.query(), Some(expected.as_str()));
        assert_eq!(target.fragment(), Some("frag"));
        Ok(())
    }

    #[test]
    fn cold_root_traversal_and_branch() -> anyhow::Result<()> {
        let root = tauri::Url::parse("http://tauri.localhost/")?;
        for direct in [true, false] {
            let store = RegionStore::new();
            if !direct {
                assert!(matches!(store.decide(&root, true), Navigation::Allow));
            }
            store.started(&root, true, Some(nonce(1)))?;
            let visit = |url: &tauri::Url, n| -> anyhow::Result<tauri::Url> {
                let Navigation::Retry(next) = store.decide(url, true) else {
                    anyhow::bail!("missing navigation");
                };
                assert!(matches!(store.decide(&next, true), Navigation::Allow));
                store.started(&next, true, Some(nonce(n)))?;
                Ok(next)
            };
            let a = visit(&root.join("a")?, 2)?;
            let b = visit(&root.join("b")?, 3)?;
            visit(&root, 4)?;
            assert_eq!(store.lock().committed.cursor, Some(0));
            let alias = visit(&a, 5)?;
            visit(&root, 6)?;
            visit(&root.join("c")?, 7)?;
            for old in [a, alias, b] {
                assert!(matches!(store.decide(&old, true), Navigation::Block));
            }
        }
        Ok(())
    }

    #[test]
    fn foreign_serial_must_be_canonical() -> anyhow::Result<()> {
        let tag = "0123456789ABCDEF0123456789ABCDEF";
        let history = History::default();
        for suffix in ["cart", "", "0", "02", "%2B2", "18446744073709551616", "2"] {
            let query = format!("{MARKER}={tag}-{suffix}&&x=a%2Bb");
            let url = tauri::Url::parse(&format!("http://tauri.localhost/?{query}"))?;
            let fields = app_fields(&url, &history).map(|(raw, _)| raw.join("&"));
            assert_eq!(fields, (suffix != "2").then_some(query));
        }
        Ok(())
    }

    #[test]
    fn history_evicts_old_serials() -> anyhow::Result<()> {
        let mut history = History::default();
        for serial in 1..=65 {
            history.commit(HistoryEntry {
                serial,
                slot: serial,
                destination: "http://tauri.localhost/".parse()?,
            });
        }
        assert_eq!(history.entries.len(), 64);
        assert_eq!(history.entries.first().map(|e| e.serial), Some(2));
        Ok(())
    }

    /// R2 probe 2 and 10: after OLD was refused, NEW bootstraps with B, writes and reads back;
    /// OLD is still refused afterwards and its session still writes nothing.
    #[test]
    fn r2_probe_2_new_document_bootstraps_writes_and_reads_back_after_old_is_refused() {
        let store = RegionStore::new();
        let a = navigate(&store, 0xA);
        let old = session(&store, a);
        assert!(store.apply(old, 1, 1.0, shape("old-document")).is_ok());
        let b = navigate(&store, 0xB);
        assert_eq!(store.begin_session(a), Err(RegionError::StaleDocument));

        assert_eq!(
            store.begin_session(b),
            Ok(RegionSeed {
                webview_session: 2,
                revision: 1
            })
        );
        assert!(store.apply(2, 2, 1.0, shape("new-document")).is_ok());
        assert_eq!(readback(&store), (2, vec!["new-document".to_owned()]));

        assert_eq!(store.begin_session(a), Err(RegionError::StaleDocument));
        assert_eq!(store.lock().session, Some(2), "the refusal revoked nothing");
        assert_eq!(
            store
                .apply(old, 3, 1.0, shape("old-document"))
                .map(|s| s.revision),
            stale(old, 2)
        );
        assert!(store.apply(2, 3, 1.0, shape("new-document")).is_ok());
        assert_eq!(readback(&store), (3, vec!["new-document".to_owned()]));
    }

    /// R2 probe 3 and 10 (R1-T2-01): OLD never bootstrapped before the navigation; its first
    /// bootstrap arrives after NEW started. Refused, no session issued, NEW's slot not taken.
    #[test]
    fn r2_probe_3_first_bootstrap_of_old_after_new_started_is_refused() {
        let store = RegionStore::new();
        let a = navigate(&store, 0xA); // OLD started and holds A, but never bootstrapped
        let b = navigate(&store, 0xB); // NEW started
        assert_eq!(store.begin_session(a), Err(RegionError::StaleDocument));
        assert_eq!(fence(&store), (0, None));
        for session in [0, 1, 2] {
            assert_eq!(
                store
                    .apply(session, 1, 1.0, shape("old-document"))
                    .map(|s| s.revision),
                stale(session, 0)
            );
        }
        assert_eq!(readback(&store), (0, Vec::new()));

        let new = session(&store, b);
        assert_eq!(new, 1);
        assert!(store.apply(new, 1, 1.0, shape("new-document")).is_ok());
        assert_eq!(store.begin_session(a), Err(RegionError::StaleDocument));
        assert_eq!(store.lock().session, Some(new));
        assert!(store.apply(new, 2, 1.0, shape("new-document")).is_ok());
        assert_eq!(readback(&store), (2, vec!["new-document".to_owned()]));
    }

    /// R2 probe 4 and 10 (R1-T2-02): 70 navigations, every second document never bootstraps.
    /// Every earlier token stays refused without any history; no refusal issues or revokes a
    /// session, and no session an earlier document held writes. The current document works.
    #[test]
    fn r2_probe_4_no_earlier_token_regains_authority_after_seventy_navigations() {
        const NAVIGATIONS: u64 = 70;
        let store = RegionStore::new();
        let mut tokens = Vec::new();
        let mut held = Vec::new();
        for n in 1..=NAVIGATIONS {
            let token = navigate(&store, u128::from(n));
            assert_eq!(token.generation(), n);
            if n % 2 == 1 {
                let s = session(&store, token);
                assert!(s > 0, "document {n}");
                assert!(store.apply(s, n, 1.0, shape(&format!("doc-{n}"))).is_ok());
                held.push(s);
            }
            tokens.push(token);
        }
        let before = fence(&store);
        let (current, earlier) = tokens
            .split_last()
            .map_or((None, [].as_slice()), |(c, e)| (Some(*c), e));
        for token in earlier {
            assert_eq!(
                store.begin_session(*token),
                Err(RegionError::StaleDocument),
                "{token:?}"
            );
        }
        assert_eq!(fence(&store), before);
        for s in &held {
            assert_eq!(
                store
                    .apply(*s, NAVIGATIONS + 1, 1.0, shape("old-document"))
                    .map(|s| s.revision),
                stale(*s, 0)
            );
        }
        assert_eq!(readback(&store), (69, Vec::new()));

        let s = current.map_or(0, |token| session(&store, token));
        assert!(store.apply(s, 70, 1.0, shape("doc-70")).is_ok());
        assert!(
            earlier
                .first()
                .is_some_and(|first| store.begin_session(*first) == Err(RegionError::StaleDocument)),
            "still refused once the current document holds a session"
        );
        assert_eq!(readback(&store), (70, vec!["doc-70".to_owned()]));
    }

    /// R3 (R2-T2-01) A -> B -> A: the third start repeats nonce A at generation 3. The token
    /// OLD received at generation 1, (1, A), stays refused; its session writes nothing; the
    /// document of generation 3 bootstraps, writes and reads back.
    #[test]
    fn r3_a_b_a_the_first_generation_token_is_refused_after_the_nonce_returns() {
        let store = RegionStore::new();
        let first = navigate(&store, 0xA);
        let old = session(&store, first);
        assert!(store.apply(old, 1, 1.0, shape("old-document")).is_ok());
        let _b = navigate(&store, 0xB);
        let third = navigate(&store, 0xA);
        assert_eq!((first.generation(), third.generation()), (1, 3));
        assert_ne!(first, third);

        let issued = store.lock().issued;
        assert_eq!(store.begin_session(first), Err(RegionError::StaleDocument));
        assert_eq!(store.lock().issued, issued);
        assert_eq!(
            store
                .apply(old, 2, 1.0, shape("old-document"))
                .map(|s| s.revision),
            stale(old, 0)
        );
        assert_eq!(readback(&store), (1, Vec::new()));

        let new = session(&store, third);
        assert!(store.apply(new, 2, 1.0, shape("third-document")).is_ok());
        assert_eq!(store.begin_session(first), Err(RegionError::StaleDocument));
        assert_eq!(readback(&store), (2, vec!["third-document".to_owned()]));
    }

    /// R3 A -> A -> A: a repeating source is refused on the second and the third start, and no
    /// token of either becomes active; the first document's token and session are revoked.
    #[test]
    fn r3_a_a_a_repeats_are_refused_and_activate_nothing() {
        let store = RegionStore::new();
        let first = navigate(&store, 0xA);
        let old = session(&store, first);
        assert!(store.apply(old, 1, 1.0, shape("first")).is_ok());
        for generation in [2, 3] {
            assert_eq!(
                store.begin_document(Some(nonce(0xA))),
                Err(RegionError::InvalidDocument),
                "start {generation}"
            );
            assert_eq!(store.lock().active, None);
            assert_eq!(
                store.lock().generation,
                generation,
                "the start was consumed"
            );
            for token in [
                first,
                DocumentToken {
                    generation,
                    nonce: 0xA,
                },
            ] {
                assert_eq!(store.begin_session(token), Err(RegionError::StaleDocument));
            }
            assert_eq!(
                store
                    .apply(old, generation, 1.0, shape("first"))
                    .map(|s| s.revision),
                stale(old, 0)
            );
        }
        assert_eq!(readback(&store), (1, Vec::new()));
        let fourth = navigate(&store, 0xC);
        assert_eq!(fourth.generation(), 4);
        assert!(store.begin_session(fourth).is_ok());
    }

    /// R3 zero nonce: sixteen zero bytes are refused; the previous token and session are
    /// revoked, nothing becomes active, and the zero token is not even well-formed on the wire.
    #[test]
    fn r3_zero_nonce_is_refused_and_revokes() {
        let store = RegionStore::new();
        let a = navigate(&store, 0xA);
        let old = session(&store, a);
        assert!(store.apply(old, 1, 1.0, shape("doc")).is_ok());
        assert_eq!(
            store.begin_document(Some([0; 16])),
            Err(RegionError::InvalidDocument)
        );
        assert_eq!(store.lock().active, None);
        let zero = DocumentToken {
            generation: 2,
            nonce: 0,
        };
        assert_eq!(store.begin_session(zero), Err(RegionError::StaleDocument));
        assert_eq!(store.begin_session(a), Err(RegionError::StaleDocument));
        assert_eq!(
            DocumentToken::parse(&zero.to_wire()),
            Err(RegionError::InvalidDocument)
        );
        assert_eq!(
            store.apply(old, 2, 1.0, Vec::new()).map(|s| s.revision),
            stale(old, 0)
        );
        assert_eq!(readback(&store), (1, Vec::new()));
        // Zero did not become the remembered nonce, and a fresh one works.
        let b = navigate(&store, 0xA + 1);
        assert_eq!(b.generation(), 3);
        assert!(store.begin_session(b).is_ok());
    }

    /// R3 random-source failure: the start is refused and consumed, the previous token and
    /// session are revoked; the last valid nonce is still remembered, so the source repeating it
    /// right after is refused too; a fresh nonce recovers.
    #[test]
    fn r3_rng_failure_revokes_consumes_the_generation_and_keeps_the_last_nonce() {
        let store = RegionStore::new();
        let a = navigate(&store, 0xA);
        let old = session(&store, a);
        assert!(store.apply(old, 1, 1.0, shape("a")).is_ok());
        assert_eq!(
            store.begin_document(None),
            Err(RegionError::InvalidDocument)
        );
        assert_eq!(readback(&store), (1, Vec::new()));
        assert_eq!(store.lock().generation, 2);
        assert_eq!(store.begin_session(a), Err(RegionError::StaleDocument));
        assert_eq!(
            store.apply(old, 1, 1.0, Vec::new()).map(|s| s.revision),
            stale(old, 0)
        );
        assert_eq!(
            store.begin_document(Some(nonce(0xA))),
            Err(RegionError::InvalidDocument)
        );
        let b = navigate(&store, 0xB);
        assert_eq!(b.generation(), 4);
        let s = session(&store, b);
        assert!(store.apply(s, 2, 1.0, shape("recovered")).is_ok());
        assert_eq!(readback(&store), (2, vec!["recovered".to_owned()]));
    }

    /// R3 generation exhaustion: generation `MAX_SAFE_INTEGER` is the last one. The next start
    /// revokes token and session for good; every later start, bootstrap and write gets
    /// `regions/session-exhausted`.
    #[test]
    fn r3_generation_exhaustion_at_max_safe_integer_fails_closed_for_good() {
        let store = RegionStore::new();
        store.lock().generation = MAX_SAFE_REVISION - 1;
        let last = navigate(&store, 1);
        assert_eq!(last.generation(), MAX_SAFE_REVISION);
        assert_eq!(
            DocumentToken::parse(&last.to_wire()),
            Ok(last),
            "the last generation is still exact on the wire"
        );
        let s = session(&store, last);
        assert!(store.apply(s, 1, 1.0, shape("last")).is_ok());
        assert_eq!(
            store.begin_document(Some(nonce(2))),
            Err(RegionError::SessionExhausted)
        );
        assert_eq!(store.lock().generation, MAX_SAFE_REVISION);
        assert_eq!(fence(&store).1, None);
        for n in 3..6 {
            assert_eq!(
                store.begin_document(Some(nonce(n))),
                Err(RegionError::SessionExhausted)
            );
            assert_eq!(
                store.begin_session(last),
                Err(RegionError::SessionExhausted)
            );
            assert_eq!(
                store.apply(s, 2, 1.0, Vec::new()).map(|s| s.revision),
                Err(RegionError::SessionExhausted)
            );
        }
        assert_eq!(readback(&store), (1, Vec::new()));
    }

    /// Generation and nonce are checked together: the active nonce with another generation, or
    /// the active generation with another nonce, is refused.
    #[test]
    fn r3_generation_and_nonce_must_both_match() {
        let store = RegionStore::new();
        let _a = navigate(&store, 0xA);
        let b = navigate(&store, 0xB);
        for forged in [
            DocumentToken {
                generation: 1,
                nonce: 0xB,
            },
            DocumentToken {
                generation: 3,
                nonce: 0xB,
            },
            DocumentToken {
                generation: 2,
                nonce: 0xA,
            },
        ] {
            assert_eq!(store.begin_session(forged), Err(RegionError::StaleDocument));
        }
        assert_eq!(fence(&store), (0, None));
        assert!(store.begin_session(b).is_ok());
    }

    /// The receipt from the context the token script ran in: only a fresh install keeps the
    /// token. `Held` by the active generation means the active token's context also ran an
    /// older script, so the active token and its session are revoked.
    #[test]
    fn r3_receipts_fail_closed_unless_a_fresh_context_installed_the_token() {
        let store = RegionStore::new();
        let a = navigate(&store, 0xA);
        store.delivered(a, Receipt::Installed);
        let a_session = session(&store, a);
        assert!(store.apply(a_session, 1, 1.0, shape("a")).is_ok());

        // Failed or held: the active token went nowhere usable.
        store.delivered(a, Receipt::Failed);
        assert_eq!(store.begin_session(a), Err(RegionError::StaleDocument));
        assert_eq!(
            store
                .apply(a_session, 2, 1.0, Vec::new())
                .map(|s| s.revision),
            stale(a_session, 0)
        );
        let b = navigate(&store, 0xB);
        store.delivered(b, Receipt::Held(1));
        assert_eq!(store.begin_session(b), Err(RegionError::StaleDocument));

        // An older script reports that its context holds the active generation: revoke.
        let c = navigate(&store, 0xC);
        let c_session = session(&store, c);
        store.delivered(b, Receipt::Held(c.generation()));
        assert_eq!(store.begin_session(c), Err(RegionError::StaleDocument));
        assert_eq!(
            store
                .apply(c_session, 2, 1.0, shape("c"))
                .map(|s| s.revision),
            stale(c_session, 0)
        );

        // Late receipts of older tokens that do not involve the active generation change nothing.
        let d = navigate(&store, 0xD);
        let d_session = session(&store, d);
        store.delivered(a, Receipt::Failed);
        store.delivered(b, Receipt::Held(c.generation()));
        store.delivered(c, Receipt::Installed);
        assert!(store.apply(d_session, 2, 1.0, shape("d")).is_ok());
        assert_eq!(readback(&store), (2, vec!["d".to_owned()]));
    }

    #[test]
    fn r2_the_current_document_may_bootstrap_again_and_fences_its_older_session() {
        let store = RegionStore::new();
        let token = navigate(&store, 7);
        let first = session(&store, token);
        let second = session(&store, token);
        assert_eq!((first, second), (1, 2));
        assert_eq!(
            store.apply(first, 1, 1.0, Vec::new()).map(|s| s.revision),
            Err(RegionError::StaleSession { got: 1, current: 2 })
        );
        assert!(store.apply(second, 1, 1.0, Vec::new()).is_ok());
    }

    /// R1 P2-2, kept: the last safe session is issued once; the next bootstrap exhausts the
    /// store, revokes that session and the token, and every later bootstrap and write is
    /// refused, across navigations too.
    #[test]
    fn r1_session_exhaustion_fails_closed_for_good() {
        let store = RegionStore::new();
        let token = navigate(&store, 1);
        store.lock().issued = MAX_SAFE_REVISION - 1;
        assert_eq!(
            store.begin_session(token),
            Ok(RegionSeed {
                webview_session: MAX_SAFE_REVISION,
                revision: 0
            })
        );
        assert!(
            store
                .apply(MAX_SAFE_REVISION, 1, 1.0, shape("last"))
                .is_ok()
        );

        assert_eq!(
            store.begin_session(token),
            Err(RegionError::SessionExhausted)
        );
        assert_eq!(readback(&store), (1, Vec::new()));
        assert_eq!(store.lock().active, None);
        assert_eq!(
            store
                .apply(MAX_SAFE_REVISION, 2, 1.0, Vec::new())
                .map(|s| s.revision),
            Err(RegionError::SessionExhausted)
        );
        for n in 2..=21 {
            assert_eq!(
                store.begin_document(Some(nonce(n))),
                Err(RegionError::SessionExhausted)
            );
            assert_eq!(
                store.begin_session(token),
                Err(RegionError::SessionExhausted)
            );
        }
        for session in [0, 1, MAX_SAFE_REVISION] {
            assert_eq!(
                store.apply(session, 3, 1.0, Vec::new()).map(|s| s.revision),
                Err(RegionError::SessionExhausted)
            );
        }
        assert_eq!(store.load().revision, 1);
    }

    /// Astra's barrier probe, kept: a session issued before a navigation loses the race.
    #[test]
    fn r1_lock_order_fences_a_previously_issued_token() {
        let store = Arc::new(RegionStore::new());
        let first = navigate(&store, 1);
        let old = session(&store, first);
        let barrier = Arc::new(std::sync::Barrier::new(2));
        let worker = {
            let (store, barrier) = (Arc::clone(&store), Arc::clone(&barrier));
            std::thread::spawn(move || {
                barrier.wait();
                store.apply(old, 2, 1.0, Vec::new()).map(|s| s.revision)
            })
        };
        let second = navigate(&store, 2);
        let fresh = session(&store, second);
        assert!(store.apply(fresh, 1, 1.0, Vec::new()).is_ok());
        barrier.wait();
        assert!(matches!(
            worker.join().map_err(|_| "worker panicked"),
            Ok(Err(RegionError::StaleSession { .. }))
        ));
        assert_eq!(store.load().revision, 1);
    }

    #[test]
    fn r3_document_tokens_and_region_ids_are_canonical() {
        let wire = "3-0f8e2c1a3b4d4e5f8a9b0c1d2e3f4a5b";
        let token = DocumentToken::parse(wire);
        assert_eq!(
            token.clone().map(DocumentToken::to_wire),
            Ok(wire.to_owned())
        );
        assert_eq!(token.map(DocumentToken::generation), Ok(3));
        let small = DocumentToken {
            generation: 1,
            nonce: 1,
        };
        assert_eq!(
            small.to_wire(),
            format!("1-{}1", "0".repeat(31)),
            "leading zeros of the nonce are kept"
        );
        let shown = format!("{small:?}");
        assert_eq!(shown, "DocumentToken(1, [redacted])");
        let nonce_hex = "0f8e2c1a3b4d4e5f8a9b0c1d2e3f4a5b";
        let max = format!("{MAX_SAFE_REVISION}-{nonce_hex}");
        assert!(DocumentToken::parse(&max).is_ok());
        for bad in [
            String::new(),
            "SyntheticSecret123".to_owned(),
            nonce_hex.to_owned(),
            format!("0-{nonce_hex}"),
            format!("03-{nonce_hex}"),
            format!("+3-{nonce_hex}"),
            format!("{}-{nonce_hex}", MAX_SAFE_REVISION + 1),
            format!("3-{}", nonce_hex.to_uppercase()),
            format!("3-{}", nonce_hex.get(1..).unwrap_or_default()),
            format!("3-{nonce_hex}0"),
            format!("3-{}", "0".repeat(32)),
            format!("3--{nonce_hex}"),
            "0f8e2c1a-3b4d-4e5f-8a9b-0c1d2e3f4a5b".to_owned(),
        ] {
            assert_eq!(
                DocumentToken::parse(&bad),
                Err(RegionError::InvalidDocument),
                "{bad:?}"
            );
        }
        for good in ["main-island", "pill-1", "arc-slot-0", "feature:12", "a"] {
            assert!(is_canonical_id(good), "{good}");
        }
        for bad in [
            "",
            "SyntheticSecret123",
            "has space",
            "-lead",
            "under_score",
            &"a".repeat(65),
        ] {
            assert!(!is_canonical_id(bad), "{bad:?}");
        }
        let (store, s) = fenced();
        assert_eq!(
            store
                .apply(
                    s,
                    1,
                    1.0,
                    vec![region("SyntheticSecret123", 0.0, 0.0, 1.0, 1.0)]
                )
                .map(|s| s.revision),
            Err(RegionError::InvalidId { index: 0 })
        );
    }
}

/// Astra's T2 R1 probes (`mandatory-regions-probes.rs`), kept under their names with the minimum
/// adaptation to the R3 API: each document start is `begin_document(Some(nonce))` and returns
/// the token that document received; a document's bootstrap carries that token. The `retired`
/// list (removed in R2) is no longer inspected. Every safety assertion is unchanged.
#[cfg(test)]
mod astra_r1_probes {
    use super::*;

    fn old_shape() -> Vec<Region> {
        vec![Region {
            id: "old-document".into(),
            x: 0.0,
            y: 0.0,
            w: 10.0,
            h: 10.0,
            margin: 0.0,
        }]
    }

    /// Document start with random output `n`; the token it received.
    fn start(store: &RegionStore, n: u128) -> DocumentToken {
        let started = store.begin_document(Some(n.to_le_bytes()));
        assert!(started.is_ok());
        started.unwrap_or(DocumentToken {
            generation: 0,
            nonce: 0,
        })
    }

    #[test]
    fn mandatory_unclaimed_old_bootstrap_must_not_gain_write_authority() {
        let store = RegionStore::new();
        let old = start(&store, 1); // old document
        let new = start(&store, 2); // old first bootstrap remained queued across navigation
        let seed = store.begin_session(old);
        assert_eq!(seed, Err(RegionError::StaleDocument));
        for token in [0, 1, 2] {
            let result = store.apply(token, 1, 1.0, old_shape());
            assert!(
                result.is_err(),
                "old first bootstrap obtained usable write authority"
            );
        }
        assert_eq!(store.load().revision, 0);
        assert!(
            store.begin_session(new).is_ok(),
            "new document not locked out"
        );
    }

    #[test]
    fn mandatory_evicted_retired_document_must_not_regain_write_authority() {
        let store = RegionStore::new();
        let first = start(&store, 1);
        let old = store.begin_session(first).map(|s| s.webview_session);
        assert_eq!(old, Ok(1));
        assert!(store.apply(1, 1, 1.0, old_shape()).is_ok());
        for doc in 2..=17_u64 {
            let token = start(&store, u128::from(doc));
            let seed = store.begin_session(token).map(|s| s.webview_session);
            assert!(seed.is_ok());
            assert!(store.apply(seed.unwrap_or(0), doc, 1.0, vec![]).is_ok());
        }
        let _ = start(&store, 18); // total 17 earlier documents
        let stale_token = store.apply(1, 18, 1.0, old_shape());
        assert!(stale_token.is_err());
        let reacquired = store.begin_session(first);
        assert_eq!(reacquired, Err(RegionError::StaleDocument));
        for token in [1, 18, 19] {
            let result = store.apply(token, 18, 1.0, old_shape());
            assert!(
                result.is_err(),
                "evicted document obtained a fresh valid session"
            );
        }
        assert_eq!(store.load().revision, 17);
        assert_eq!(store.load().regions, Vec::<Region>::new());
    }

    #[test]
    fn mandatory_recent_retired_document_is_refused_before_new_bootstrap() {
        let store = RegionStore::new();
        let first = start(&store, 1);
        let seed = store.begin_session(first);
        assert!(seed.is_ok());
        let _ = start(&store, 2);
        assert_eq!(store.begin_session(first), Err(RegionError::StaleDocument));
        assert!(store.apply(1, 1, 1.0, old_shape()).is_err());
        assert_eq!(store.load().revision, 0);
    }

    #[test]
    fn mandatory_exhaustion_remains_permanent_after_navigation() {
        let store = RegionStore::new();
        let first = start(&store, 1);
        store.lock().issued = MAX_SAFE_REVISION - 1;
        let seed = store.begin_session(first).map(|s| s.webview_session);
        assert_eq!(seed, Ok(MAX_SAFE_REVISION));
        assert!(store.apply(MAX_SAFE_REVISION, 1, 1.0, vec![]).is_ok());
        assert_eq!(
            store.begin_session(first),
            Err(RegionError::SessionExhausted)
        );
        assert_eq!(store.lock().session, None);
        for id in 1..=20_u128 {
            assert_eq!(
                store.begin_document(Some((id + 100).to_le_bytes())),
                Err(RegionError::SessionExhausted)
            );
            assert_eq!(
                store.begin_session(first),
                Err(RegionError::SessionExhausted)
            );
            for token in [0, 1, MAX_SAFE_REVISION] {
                assert_eq!(
                    store.apply(token, 2, 1.0, vec![]).map(|s| s.revision),
                    Err(RegionError::SessionExhausted)
                );
            }
        }
        assert_eq!(store.load().revision, 1);
    }
}

/// Astra's T2 R2 probes (`independent_r2`, probes/src/regions.rs:1339), adapted to the R3 API
/// with the minimum change: `t(n)` passed to a bootstrap is the token the document received
/// from its start; `begin_document` now returns that token or an error. Assertion meaning is
/// unchanged except where the R3 brief changes the rule itself, marked `R3 brief`.
#[cfg(test)]
mod astra_r2_probes {
    use super::*;

    fn n(value: u128) -> [u8; 16] {
        value.to_le_bytes()
    }

    #[test]
    fn nonconsecutive_repeat_must_not_restore_old_authority() {
        let s = RegionStore::new();
        let a1 = s.begin_document(Some(n(1)));
        let old = a1.clone().and_then(|token| s.begin_session(token));
        assert!(old.is_ok());
        assert!(s.begin_document(Some(n(2))).is_ok());
        assert!(a1.clone().and_then(|token| s.begin_session(token)).is_err());
        assert!(s.begin_document(Some(n(1))).is_ok());
        // The old document still holds the token it received in the first generation.
        let stale = a1.and_then(|token| s.begin_session(token));
        let result = stale.and_then(|seed| {
            s.apply(
                seed.webview_session,
                1,
                1.,
                vec![Region {
                    id: "old-document".into(),
                    x: 0.,
                    y: 0.,
                    w: 1.,
                    h: 1.,
                    margin: 0.,
                }],
            )
        });
        assert!(
            result.is_err(),
            "A from the first generation regained write authority"
        );
    }

    #[test]
    fn zero_rng_output_must_not_issue_authority() {
        let s = RegionStore::new();
        let start = s.begin_document(Some(n(0)));
        // R3 brief: zero output is refused at the start already.
        assert_eq!(start, Err(RegionError::InvalidDocument));
        let claim = s.begin_session(DocumentToken {
            generation: 1,
            nonce: 0,
        });
        assert!(
            claim.is_err(),
            "zero RNG output is an accepted predictable token"
        );
    }

    #[test]
    fn repeated_failure_must_not_reenable_the_same_token() {
        let s = RegionStore::new();
        assert!(s.begin_document(Some(n(1))).is_ok());
        assert!(s.begin_document(Some(n(1))).is_err());
        let third = s.begin_document(Some(n(1)));
        assert!(third.is_err());
        for generation in [1, 2, 3] {
            let claim = s.begin_session(DocumentToken {
                generation,
                nonce: 1,
            });
            assert!(claim.is_err());
        }
    }

    #[test]
    fn rng_failure_revokes_and_recovers_on_distinct_token() {
        let s = RegionStore::new();
        let a = s.begin_document(Some(n(1)));
        let old = a.clone().and_then(|token| s.begin_session(token));
        assert!(old.is_ok());
        // R3 brief: a failed source is an error, not a silent empty start.
        assert!(s.begin_document(None).is_err());
        assert!(a.and_then(|token| s.begin_session(token)).is_err());
        let old_session = old.map_or(0, |seed| seed.webview_session);
        assert!(s.apply(old_session, 1, 1., vec![]).is_err());
        let b = s.begin_document(Some(n(2)));
        assert!(b.and_then(|token| s.begin_session(token)).is_ok());
    }

    /// R3 brief 2C.1 caps the generation at `MAX_SAFE_INTEGER` (R2 used `u64::MAX`). Kept: the
    /// generation is internal state, exhaustion at the cap is permanent, and every start,
    /// bootstrap and write after it is refused.
    #[test]
    fn generation_is_u64_and_is_not_the_wire_nonce() {
        let s = RegionStore::new();
        s.lock().generation = MAX_SAFE_REVISION - 1;
        assert!(s.begin_document(Some(n(1))).is_ok());
        assert_eq!(s.lock().generation, MAX_SAFE_REVISION);
        assert!(s.begin_document(Some(n(2))).is_err());
        for _ in 0..3 {
            assert_eq!(
                s.begin_document(Some(n(3))),
                Err(RegionError::SessionExhausted)
            );
            assert_eq!(
                s.begin_session(DocumentToken {
                    generation: MAX_SAFE_REVISION,
                    nonce: 1
                }),
                Err(RegionError::SessionExhausted)
            );
            assert_eq!(
                s.apply(1, 1, 1., vec![]).map(|snapshot| snapshot.revision),
                Err(RegionError::SessionExhausted)
            );
        }
    }
}

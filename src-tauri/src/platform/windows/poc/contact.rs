//! Derive impacts from the same accepted geometry as click-through. Only a
//! crossing goes to the island, never the raw desktop cursor stream.
use super::{PocState, regions::Region};
use std::time::Instant;
use tauri::{AppHandle, Emitter as _, Manager as _};
use windows::Win32::{Foundation::POINT, UI::WindowsAndMessaging::GetCursorPos};

type Point = (f64, f64);

#[derive(Default)]
pub struct Tracker {
    previous: Option<(Instant, Point, u64, u64)>,
}

fn entry(r: &Region, from: Point, to: Point) -> Option<[f64; 2]> {
    let radius = (r.h.min(r.w) * 0.5).min(33.);
    let inside = |(x, y): Point| {
        let dx = (x - r.x - r.w / 2.).abs() - (r.w / 2. - radius);
        let dy = (y - r.y - r.h / 2.).abs() - (r.h / 2. - radius);
        dx.max(0.).hypot(dy.max(0.)) <= radius
    };
    if inside(from) {
        return None;
    }
    let at = |t: f64| {
        (
            (to.0 - from.0).mul_add(t, from.0),
            (to.1 - from.1).mul_add(t, from.1),
        )
    };
    // Catch from complete crossing between two polls, even if both endpoints
    // were click-through. Narrow the range before refining the contact.
    let (mut lo, mut hi) = (0_f64, 1_f64);
    for (start, delta, min, max) in [
        (from.0, to.0 - from.0, r.x, r.x + r.w),
        (from.1, to.1 - from.1, r.y, r.y + r.h),
    ] {
        if delta.abs() < f64::EPSILON {
            if !(min..=max).contains(&start) {
                return None;
            }
        } else {
            let (near, far) = ((min - start) / delta, (max - start) / delta);
            lo = lo.max(near.min(far));
            hi = hi.min(near.max(far));
        }
    }
    if lo > hi {
        return None;
    }
    if !inside(at(lo)) {
        let middle = f64::midpoint(lo, hi);
        if inside(at(middle)) {
            hi = middle;
        } else if !inside(at(hi)) {
            return None;
        }
        for _ in 0..9 {
            let mid = f64::midpoint(lo, hi);
            if inside(at(mid)) {
                hi = mid;
            } else {
                lo = mid;
            }
        }
        lo = hi;
    }
    let (x, y) = at(lo);
    Some([
        ((x - r.x) / r.w).clamp(0., 1.),
        ((y - r.y) / r.h).clamp(0., 1.),
    ])
}

impl Tracker {
    pub fn sample(&mut self, app: &AppHandle, now: Instant) {
        let last = self.previous.take();
        let mut cursor = POINT::default();
        // SAFETY: one read of the current position into a local value.
        if unsafe { GetCursorPos(&raw mut cursor) }.is_err() {
            return;
        }
        let snapshot = app.state::<PocState>().store.load();
        let Some(area) = snapshot.client_bounds else {
            return;
        };
        let Some(main) = snapshot.regions.iter().find(|r| r.id == "main") else {
            return;
        };
        let dpi = snapshot.dpi_scale;
        if !dpi.is_finite() || dpi <= 0. {
            return;
        }
        let pt = (
            f64::from(cursor.x.saturating_sub(area.x)) / dpi,
            f64::from(cursor.y.saturating_sub(area.y)) / dpi,
        );
        let session = snapshot.webview_session;
        let geometry = snapshot.geometry_generation;
        self.previous = Some((now, pt, session, geometry));
        let Some((then, prev, doc, epoch)) = last else {
            return;
        };
        let dt = now.saturating_duration_since(then).as_secs_f64();
        if session != doc || geometry != epoch || !(0.001..=0.105).contains(&dt) {
            return;
        }
        let (dx, dy) = ((pt.0 - prev.0) / dt, (pt.1 - prev.1) / dt);
        let speed = dx.hypot(dy);
        if !(520.0..=18_000.0).contains(&speed) {
            return;
        }
        if let Some([u, v]) = entry(main, prev, pt) {
            let scale = (2400. / speed).min(1.);
            let _ = app.emit_to("island", "island:impact", [dx * scale, dy * scale, u, v]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn outside_crossings_repeat_and_pick_the_incoming_edge() -> Result<(), &'static str> {
        let capsule = Region {
            id: "main".into(),
            x: 10.,
            y: 10.,
            w: 220.,
            h: 44.,
            margin: 3.,
        };
        for _ in 0..3 {
            let [u, v] =
                entry(&capsule, (-30., 32.), (260., 32.)).ok_or("segment must cross capsule")?;
            assert!(u < 0.001 && (v - 0.5).abs() < 0.001);
            assert!(
                entry(&capsule, (260., 32.), (-30., 32.)).ok_or("segment must cross capsule")?[0]
                    > 0.999
            );
        }
        assert!(entry(&capsule, (10., 9.), (12., 12.)).is_none());
        assert!(entry(&capsule, (80., 32.), (232., 32.)).is_none());
        assert!(
            entry(&capsule, (115., 120.), (115., 17.)).ok_or("segment must cross capsule")?[1]
                > 0.999
        );
        Ok(())
    }
}

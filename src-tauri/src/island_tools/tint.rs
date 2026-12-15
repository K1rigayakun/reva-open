//! Only fixed, window-relative regions are sampled. The UI may not supply pixel
//! coordinates. A single permission lease covers the whole visible group.
use super::{CLOSED, FAIL, access};
use crate::{app::AppCore, error::ErrorCode as _, policy::leases::Cleanup};
use tauri::{Manager as _, WebviewWindow};
use windows::Win32::Graphics::Gdi::{GetDC, GetPixel, ReleaseDC};

type Region = [(i32, i32); 4];

const fn around(x: i32, y: i32, r: i32) -> Region {
    let left = x.saturating_sub(r);
    let right = x.saturating_add(r);
    let top = y.saturating_sub(6);
    let bottom = y.saturating_add(6);
    [(left, top), (left, bottom), (right, top), (right, bottom)]
}

fn regions(window: &WebviewWindow, layout: Option<&str>) -> Result<Vec<Region>, String> {
    let origin = window.inner_position().map_err(|_| FAIL)?;
    let size = window.inner_size().map_err(|_| FAIL)?;
    let mid = origin.x.saturating_add_unsigned(size.width / 2);
    if window.label() != "island" {
        // Read outside the frame, never the tint already painted on the panel.
        let left = origin.x.saturating_sub(14);
        let right = origin
            .x
            .saturating_add_unsigned(size.width)
            .saturating_add(14);
        let y = origin.y.saturating_add_unsigned(size.height.min(240) / 3);
        let y2 = y.saturating_add(32);
        return Ok(vec![[(left, y), (right, y), (left, y2), (right, y2)]]);
    }
    let dpi = window.scale_factor().map_err(|_| FAIL)?;
    let base = tauri::LogicalSize::new(1120., 414.).to_physical::<u32>(dpi);
    let scale = (u64::from(size.width) * 1000 / 1120)
        .min(u64::from(size.height) * 1000 / 414)
        .min(u64::from(base.width) * 1000 / 1120);
    let scale = i32::try_from(scale).map_err(|_| FAIL)?;
    let px = |n: i32| n.saturating_mul(scale) / 1000;
    let local = |x, y, r| {
        around(
            mid.saturating_add(px(x)),
            origin.y.saturating_add(px(y)),
            px(r),
        )
    };
    let mut list = vec![local(
        0,
        if layout == Some("wheel") { 160 } else { 37 },
        if layout == Some("reply") { 274 } else { 190 },
    )];
    match layout {
        Some("wheel") => {
            list.push(local(-267, 160, 80));
            for (x, y) in [(289, 48), (331, 97), (346, 160), (331, 223), (289, 272)] {
                list.push(local(x, y, 30));
            }
        }
        Some("calendar" | "alerts") => list.push(local(0, 168, 294)),
        _ => {}
    }
    Ok(list)
}

pub(super) fn sample(window: &WebviewWindow, layout: Option<&str>) -> Result<Vec<[u8; 3]>, String> {
    let label = window.label();
    if !(matches!(label, "island" | "settings" | "transcript") || label.starts_with("reader-"))
        || !window.is_visible().unwrap_or(false)
        || window.is_minimized().unwrap_or(true)
    {
        return Err(CLOSED.into());
    }
    let core = window.state::<AppCore>();
    let auth = access(&core, 219, "calculate")?;
    let areas = regions(window, layout)?;
    let monitor = window.current_monitor().map_err(|_| FAIL)?.ok_or(CLOSED)?;
    let origin = monitor.position();
    let extent = monitor.size();
    let permit = core
        .acquire(&auth, || Cleanup::Confirmed)
        .map_err(|e| e.code())?;
    let signal = permit.stop_signal();
    let mut colors = Vec::with_capacity(areas.len());
    let lease = permit
        .start(|| {
            if !signal.admit() {
                return Err(CLOSED.to_owned());
            }
            // SAFETY: the screen DC is borrowed and released on this thread. Only
            // darkened, averaged RGB values leave the sampling block.
            unsafe {
                let dc = GetDC(None);
                if dc.is_invalid() {
                    return Err(FAIL.to_owned());
                }
                for points in areas {
                    let mut totals = [0u32; 3];
                    let mut count = 0;
                    for (x, y) in points {
                        if signal.is_set() {
                            break;
                        }
                        if x < origin.x
                            || y < origin.y
                            || x.abs_diff(origin.x) >= extent.width
                            || y.abs_diff(origin.y) >= extent.height
                        {
                            continue;
                        }
                        let color = GetPixel(dc, x, y).0;
                        if color != u32::MAX {
                            for (a, c) in totals.iter_mut().zip(color.to_le_bytes()) {
                                *a += u32::from(c);
                            }
                            count += 1;
                        }
                    }
                    let peak = totals.iter().copied().max().unwrap_or(0).max(110 * count);
                    colors.push(if peak == 0 {
                        [72, 72, 72]
                    } else {
                        totals.map(|n| u8::try_from(14 + n * 106 / peak).unwrap_or(32))
                    });
                }
                let _ = ReleaseDC(None, dc);
            }
            Ok(())
        })
        .map_err(|_| FAIL)?;
    let allowed = !signal.is_set();
    core.release(lease, Cleanup::Confirmed);
    if !allowed {
        return Err(CLOSED.into());
    }
    Ok(colors)
}

//! D-031 startup placement. All coordinates and sizes are physical pixels.

use std::fmt;

use tauri::{PhysicalPosition, PhysicalSize, Runtime, WebviewWindow};

type Size = PhysicalSize<u32>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Bounds {
    position: PhysicalPosition<i32>,
    size: Size,
}

#[derive(Debug)]
pub(super) enum PlacementError {
    Window(tauri::Error),
    NoMonitor,
    EmptyWorkArea,
    OutOfRange,
    InvalidWindowSize,
    WorkAreaChanged,
    FocusGained,
    Mismatch { expected: Bounds, actual: Bounds },
}

impl fmt::Display for PlacementError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Window(error) => write!(f, "window operation failed: {error}"),
            Self::NoMonitor => f.write_str("no current monitor"),
            Self::EmptyWorkArea => f.write_str("empty monitor work area"),
            Self::OutOfRange => f.write_str("work area exceeds Win32 coordinate or size range"),
            Self::InvalidWindowSize => f.write_str("invalid outer or client size"),
            Self::WorkAreaChanged => f.write_str("work area changed during placement"),
            Self::FocusGained => f.write_str("overlay gained focus during placement"),
            Self::Mismatch { expected, actual } => {
                write!(f, "expected outer bounds {expected:?}, got {actual:?}")
            }
        }
    }
}

impl std::error::Error for PlacementError {}

impl From<tauri::Error> for PlacementError {
    fn from(error: tauri::Error) -> Self {
        Self::Window(error)
    }
}

fn target(area: Bounds, outer: Size) -> Result<Bounds, PlacementError> {
    let Bounds { position, size } = area;
    if size.width == 0 || size.height == 0 {
        return Err(PlacementError::EmptyWorkArea);
    }
    // The exclusive right/bottom edges and the extents must all fit signed Win32 values.
    for (origin, extent) in [(position.x, size.width), (position.y, size.height)] {
        let span = i32::try_from(extent).map_err(|_| PlacementError::OutOfRange)?;
        origin.checked_add(span).ok_or(PlacementError::OutOfRange)?;
    }
    if outer.width == 0 || outer.height == 0 {
        return Err(PlacementError::InvalidWindowSize);
    }

    let width = outer.width.min(size.width);
    let height = outer.height.min(size.height);
    // Divide the nonnegative gap before adding the signed screen origin.
    let x = position
        .x
        .checked_add_unsigned((size.width - width) / 2)
        .ok_or(PlacementError::OutOfRange)?;
    Ok(Bounds {
        position: PhysicalPosition::new(x, position.y),
        size: Size::new(width, height),
    })
}

// Tauri's set_size takes a client size. Preserve the non-client frame on each axis.
fn client_target(outer: Size, inner: Size, wanted: Size) -> Result<Size, PlacementError> {
    fn axis(outer: u32, inner: u32, wanted: u32) -> Result<u32, PlacementError> {
        outer
            .checked_sub(inner)
            .and_then(|frame| wanted.checked_sub(frame))
            .filter(|&value| value > 0)
            .ok_or(PlacementError::InvalidWindowSize)
    }

    Ok(Size::new(
        axis(outer.width, inner.width, wanted.width)?,
        axis(outer.height, inner.height, wanted.height)?,
    ))
}

fn work_area<R: Runtime>(window: &WebviewWindow<R>) -> Result<Bounds, PlacementError> {
    let monitor = window.current_monitor()?.ok_or(PlacementError::NoMonitor)?;
    let area = monitor.work_area();
    Ok(Bounds {
        position: area.position,
        size: area.size,
    })
}

fn verify(expected: Bounds, actual: Bounds) -> Result<(), PlacementError> {
    if actual != expected {
        return Err(PlacementError::Mismatch { expected, actual });
    }
    Ok(())
}

pub(super) fn place<R: Runtime>(window: &WebviewWindow<R>) -> Result<(), PlacementError> {
    let area = work_area(window)?;
    let outer = window.outer_size()?;
    let expected = target(area, outer)?;
    let focused = window.is_focused()?;

    // Use the Windows backend's non-activating geometry setters on the setup thread.
    if expected.size != outer {
        window.set_size(client_target(outer, window.inner_size()?, expected.size)?)?;
    }
    if window.outer_position()? != expected.position {
        window.set_position(expected.position)?;
    }

    // A successful setter alone does not prove that Windows honored the requested bounds.
    let actual = Bounds {
        position: window.outer_position()?,
        size: window.outer_size()?,
    };
    if !focused && window.is_focused()? {
        return Err(PlacementError::FocusGained);
    }
    if work_area(window)? != area {
        return Err(PlacementError::WorkAreaChanged);
    }
    verify(expected, actual)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bounds(x: i32, y: i32, width: u32, height: u32) -> Bounds {
        Bounds {
            position: PhysicalPosition::new(x, y),
            size: Size::new(width, height),
        }
    }

    #[test]
    fn negative_origin_and_odd_gap_leave_extra_pixel_on_right() -> Result<(), PlacementError> {
        let area = bounds(-1920, -840, 1919, 800);
        assert_eq!(
            target(area, Size::new(600, 100))?,
            bounds(-1261, -840, 600, 100)
        );
        Ok(())
    }

    #[test]
    fn clamps_both_axes_before_centering() -> Result<(), PlacementError> {
        let area = bounds(-800, 40, 800, 560);
        assert_eq!(target(area, Size::new(1201, 900))?, area);
        assert_eq!(target(area, Size::new(801, 90))?, bounds(-800, 40, 800, 90));
        assert_eq!(
            target(area, Size::new(301, 900))?,
            bounds(-551, 40, 301, 560)
        );
        Ok(())
    }

    #[test]
    fn physical_pixels_at_175_percent_are_used_once() -> Result<(), PlacementError> {
        // 400 x 80 logical pixels at 168 DPI already arrive as 700 x 140.
        let area = bounds(35, 70, 2451, 1260);
        assert_eq!(
            target(area, Size::new(700, 140))?,
            bounds(910, 70, 700, 140)
        );
        Ok(())
    }

    #[test]
    fn rejects_empty_work_area_or_window() {
        for size in [Size::new(0, 1), Size::new(1, 0)] {
            assert!(matches!(
                target(bounds(0, 0, size.width, size.height), Size::new(1, 1)),
                Err(PlacementError::EmptyWorkArea)
            ));
            assert!(matches!(
                target(bounds(0, 0, 1, 1), size),
                Err(PlacementError::InvalidWindowSize)
            ));
        }
    }

    #[test]
    fn rejects_overflow_even_when_the_window_itself_would_fit() {
        for area in [
            bounds(i32::MAX - 3, 0, 4, 1),
            bounds(0, i32::MAX - 3, 1, 4),
            bounds(i32::MIN, 0, u32::MAX, 1),
            bounds(0, i32::MIN, 1, u32::MAX),
        ] {
            assert!(matches!(
                target(area, Size::new(1, 1)),
                Err(PlacementError::OutOfRange)
            ));
        }
    }

    #[test]
    fn accepts_representable_boundary_pixels() -> Result<(), PlacementError> {
        let area = bounds(i32::MIN, i32::MAX - 1, 1, 1);
        assert_eq!(target(area, Size::new(2, 2))?, area);
        Ok(())
    }

    #[test]
    fn preserves_frame_and_rejects_no_room_for_client() -> Result<(), PlacementError> {
        let outer = Size::new(820, 640);
        let inner = Size::new(800, 600);
        assert_eq!(
            client_target(outer, inner, Size::new(720, 500))?,
            Size::new(700, 460)
        );
        for size in [Size::new(19, 500), Size::new(720, 40)] {
            assert!(matches!(
                client_target(outer, inner, size),
                Err(PlacementError::InvalidWindowSize)
            ));
        }
        Ok(())
    }

    #[test]
    fn readback_requires_exact_position_and_size() {
        let expected = bounds(-50, 20, 100, 40);
        assert!(verify(expected, expected).is_ok());
        for actual in [
            bounds(-49, 20, 100, 40),
            bounds(-50, 21, 100, 40),
            bounds(-50, 20, 101, 40),
            bounds(-50, 20, 100, 41),
        ] {
            assert!(matches!(
                verify(expected, actual),
                Err(PlacementError::Mismatch { .. })
            ));
        }
    }
}

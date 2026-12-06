//! Small geometry types shared by the layout math and the Windows engine.
//!
//! `Point`/`Size` are layout-space (float) values; `Rect` is physical pixels,
//! matching how the .NET app scales a layout onto a monitor's work area.

/// A point in layout space.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

impl Point {
    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }

    pub fn scale(self, fx: f32, fy: f32) -> Self {
        Self {
            x: self.x * fx,
            y: self.y * fy,
        }
    }
}

/// A size in layout space.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Size {
    pub width: f32,
    pub height: f32,
}

impl Size {
    pub const fn new(width: f32, height: f32) -> Self {
        Self { width, height }
    }

    pub fn scale(self, fx: f32, fy: f32) -> Self {
        Self {
            width: self.width * fx,
            height: self.height * fy,
        }
    }
}

/// A physical-pixel rectangle, `right`/`bottom` exclusive.
///
/// The arithmetic saturates rather than overflowing. Layout coordinates come
/// from a user-editable file and are only bounded by `i32::MAX`, so a corrupt
/// (but in-range) layout can otherwise turn a geometric sum into a panic in
/// debug builds and a wrapped, meaningless rectangle in release ones. Real
/// rectangles are nowhere near the bounds, so every operation returns exactly
/// what it returned before.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Rect {
    pub const fn new(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }

    pub const fn from_size(x: i32, y: i32, width: i32, height: i32) -> Self {
        Self {
            left: x,
            top: y,
            right: x.saturating_add(width),
            bottom: y.saturating_add(height),
        }
    }

    pub fn width(self) -> i32 {
        self.right.saturating_sub(self.left)
    }

    pub fn height(self) -> i32 {
        self.bottom.saturating_sub(self.top)
    }

    /// The centre of the rectangle, rounded down.
    pub fn center(self) -> (i32, i32) {
        let center = |start: i32, length: i32| {
            i64::from(start)
                .saturating_add(i64::from(length / 2))
                .clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
        };
        (
            center(self.left, self.width()),
            center(self.top, self.height()),
        )
    }

    pub fn is_empty(self) -> bool {
        self.right <= self.left || self.bottom <= self.top
    }

    /// Inclusive on the top/left edges, exclusive on bottom/right.
    pub fn contains(self, x: i32, y: i32) -> bool {
        x >= self.left && x < self.right && y >= self.top && y < self.bottom
    }

    pub fn offset(self, dx: i32, dy: i32) -> Self {
        Self {
            left: self.left.saturating_add(dx),
            top: self.top.saturating_add(dy),
            right: self.right.saturating_add(dx),
            bottom: self.bottom.saturating_add(dy),
        }
    }

    /// Shrinks the rectangle on every side. Returns an empty rect when the
    /// padding consumes it.
    pub fn inset(self, dx: i32, dy: i32) -> Self {
        let rect = Self {
            left: self.left.saturating_add(dx),
            top: self.top.saturating_add(dy),
            right: self.right.saturating_sub(dx),
            bottom: self.bottom.saturating_sub(dy),
        };
        if rect.is_empty() {
            Self::default()
        } else {
            rect
        }
    }

    /// Expands the rectangle on every side.
    pub fn expand(self, dx: i32, dy: i32) -> Self {
        Self {
            left: self.left.saturating_sub(dx),
            top: self.top.saturating_sub(dy),
            right: self.right.saturating_add(dx),
            bottom: self.bottom.saturating_add(dy),
        }
    }
}

/// A line of a layout: a vertical or horizontal split.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
#[derive(Default)]
pub enum SplitDirection {
    #[default]
    Vertical,
    Horizontal,
}

/// Whether `window` covers its own monitor closely enough to count as
/// fullscreen.
///
/// Fullscreen means "filling the monitor it is on", not "filling the desktop
/// box": on a multi-monitor setup the desktop box spans every monitor, so an
/// exact comparison against it never matched a fullscreen app on a secondary
/// screen — and on a single monitor with an auto-hide taskbar the *work area*
/// can equal the desktop box, so a maximised window did match. Comparing
/// against the window's own `rcMonitor` is the test both cases need.
///
/// The tolerance is for the frame: a fullscreen window can be reported one or
/// two pixels inside (or outside) the monitor rectangle by DWM's invisible
/// borders, while a maximised window on a normal taskbar stops at the work
/// area, which is at least a caption height short. A window that only *starts*
/// on the monitor and overflows it (dragged across two screens) is not
/// fullscreen.
pub fn fills_monitor(window: Rect, monitor: Rect) -> bool {
    const TOLERANCE: i64 = 2;

    if window.is_empty() || monitor.is_empty() {
        return false;
    }

    let within = |window_edge: i32, monitor_edge: i32| {
        (i64::from(window_edge) - i64::from(monitor_edge)).abs() <= TOLERANCE
    };

    // A window covering several monitors is not "fullscreen on this one", even
    // though it covers it: a span across two screens is a moved window. The
    // overhang is allowed only up to the same tolerance, so a frame reported a
    // pixel outside still counts and a genuinely larger window does not.
    if i64::from(window.right) > i64::from(monitor.right) + TOLERANCE
        || i64::from(window.bottom) > i64::from(monitor.bottom) + TOLERANCE
    {
        return false;
    }

    within(window.left, monitor.left)
        && within(window.top, monitor.top)
        && within(window.right, monitor.right)
        && within(window.bottom, monitor.bottom)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rect_contains_uses_exclusive_edges() {
        let rect = Rect::new(10, 10, 20, 20);
        assert!(rect.contains(10, 10));
        assert!(rect.contains(19, 19));
        assert!(!rect.contains(20, 19));
        assert!(!rect.contains(19, 20));
    }

    #[test]
    fn inset_collapses_to_empty() {
        let rect = Rect::new(0, 0, 10, 10);
        assert!(rect.inset(5, 5).is_empty());
        assert_eq!(rect.inset(1, 2), Rect::new(1, 2, 9, 8));
    }

    #[test]
    fn a_fullscreen_window_fills_its_monitor() {
        let monitor = Rect::new(1920, 0, 3840, 1080);
        assert!(fills_monitor(monitor, monitor));
        // DWM can report the frame a pixel into the monitor on each side.
        assert!(fills_monitor(Rect::new(1918, -2, 3842, 1082), monitor));
    }

    #[test]
    fn a_maximised_window_on_a_taskbar_monitor_is_not_fullscreen() {
        // A 1080p monitor with an auto-hide taskbar: the work area is the
        // monitor, so this is the case that fooled the desktop-box comparison.
        let monitor = Rect::new(0, 0, 1920, 1080);
        let maximised = Rect::new(0, 0, 1920, 1040);
        assert!(!fills_monitor(maximised, monitor));
    }

    #[test]
    fn a_window_on_another_monitor_is_not_fullscreen_here() {
        // The primary monitor's rect is the first screen; a fullscreen window
        // lives on the second. Comparing against the desktop box would need
        // the window to cover both.
        let primary = Rect::new(0, 0, 1920, 1080);
        let secondary = Rect::new(1920, 0, 3840, 1080);
        assert!(!fills_monitor(secondary, primary));
        assert!(fills_monitor(secondary, secondary));
        // over the whole desktop: it is not "fullscreen on the primary" either
        assert!(!fills_monitor(Rect::new(0, 0, 3840, 1080), primary));
    }

    #[test]
    fn an_empty_window_never_fills_a_monitor() {
        let monitor = Rect::new(0, 0, 1920, 1080);
        assert!(!fills_monitor(Rect::default(), monitor));
        assert!(!fills_monitor(monitor, Rect::default()));
    }
}

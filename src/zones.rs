//! Zone math: port of the .NET app's `Math/FindRectangle` algorithm plus the
//! layout-to-monitor scaling used by `SnapControl`.
//!
//! A layout is a set of split lines. The rectangle finder turns those lines
//! (and the four screen edges) into non-overlapping snap areas. Layout
//! overlays are additional, explicitly-positioned merged zones drawn on top.

use std::collections::{HashMap, HashSet};

use crate::geometry::{Rect, SplitDirection};
use crate::settings::Layout;

const TOP: u8 = 1;
const BOTTOM: u8 = 2;
const LEFT: u8 = 4;
const RIGHT: u8 = 8;

/// A merged overlay zone: `full` is the snap target, `mini` is the normal
/// state preview rectangle (the .NET `SnapOverlay` / `SnapFullOverlay` pair).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OverlayZone {
    pub full: Rect,
    pub mini: Rect,
}

/// A scaled layout split line, used to draw the .NET `SnapBorder` bands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SplitLine {
    pub start: (i32, i32),
    pub end: (i32, i32),
    pub direction: SplitDirection,
}

/// Which zone the pointer is over.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ZoneRef {
    Area(usize),
    Overlay(usize),
}

/// The hovered zone across every monitor overlay.
///
/// `window` indexes the engine's overlay windows (one per monitor); `zone` is
/// the zone inside that monitor's [`MonitorZones`]. They are two different
/// index spaces, and the merged-zone hit test needs the zone's own index.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hover {
    pub window: usize,
    pub zone: ZoneRef,
}

impl Hover {
    /// The merged-zone index this hover keeps armed on `window`.
    pub fn armed_overlay(self, window: usize) -> Option<usize> {
        match self.zone {
            ZoneRef::Overlay(index) if self.window == window => Some(index),
            _ => None,
        }
    }
}

/// Zones for one monitor, in coordinates local to its work area.
#[derive(Clone, Debug, Default)]
pub struct MonitorZones {
    pub areas: Vec<Rect>,
    pub overlays: Vec<OverlayZone>,
    pub lines: Vec<SplitLine>,
    /// Physical width of the translucent split-line band (12 DIP in .NET).
    pub line_band: i32,
    /// Physical width of the 1 DIP reference line inside the band.
    pub line_width: i32,
}

impl MonitorZones {
    pub fn build(width: i32, height: i32, layout: Option<&Layout>) -> Self {
        Self::build_scaled(width, height, layout, 1.0)
    }

    /// `dpi_scale` is the monitor scale factor (96 DPI = 1.0). The .NET app
    /// keeps `AreaPadding` in DIPs while layout lines scale with the work
    /// area, so padding must be scaled by DPI, not by the layout factor.
    pub fn build_scaled(width: i32, height: i32, layout: Option<&Layout>, dpi_scale: f32) -> Self {
        let dpi_scale = dpi_scale.max(0.0);
        let line_band = (12.0 * dpi_scale).round().max(1.0) as i32;
        let line_width = dpi_scale.round().max(1.0) as i32;
        let full = Rect::from_size(0, 0, width.max(0), height.max(0));
        let Some(layout) = layout else {
            return Self {
                areas: vec![full],
                overlays: Vec::new(),
                lines: Vec::new(),
                line_band,
                line_width,
            };
        };

        let (fx, fy) = layout.scaled_lines(width, height);
        let mut segments = Vec::with_capacity(layout.layout_lines.len());

        for line in &layout.layout_lines {
            let start = line.point.scale(fx, fy);
            let size = line.size.scale(fx, fy);
            let (a, b) = match line.split_direction {
                SplitDirection::Vertical => (
                    (pixel(start.x), pixel(start.y)),
                    (pixel(start.x), pixel(start.y + size.height)),
                ),
                SplitDirection::Horizontal => (
                    (pixel(start.x), pixel(start.y)),
                    (pixel(start.x + size.width), pixel(start.y)),
                ),
            };
            segments.push(Segment {
                a,
                b,
                orientation: line.split_direction,
            });
        }

        let lines = segments
            .iter()
            .map(|segment| SplitLine {
                start: segment.a,
                end: segment.b,
                direction: segment.orientation,
            })
            .collect();

        let mut areas = find_rectangles(width.max(0), height.max(0), &segments);
        // The padding reaches `Rect::inset`, whose subtraction can overflow an
        // `i32` for a padding this large; clamp before narrowing.
        let pad_x = pixel_rounded(layout.area_padding * f64::from(dpi_scale));
        let pad_y = pad_x;
        if pad_x != 0 || pad_y != 0 {
            areas = areas
                .into_iter()
                .map(|rect| rect.inset(pad_x, pad_y))
                .filter(|rect| !rect.is_empty())
                .collect();
        }

        // Deterministic order: the .NET HashSet order is arbitrary and nothing
        // depends on it, but stable output keeps tests and dumps readable.
        areas.sort_by_key(|rect| (rect.top, rect.left));

        let mut overlays = Vec::with_capacity(layout.layout_overlays.len());
        for overlay in &layout.layout_overlays {
            let full = Rect::from_size(
                pixel(overlay.point.x * fx),
                pixel(overlay.point.y * fy),
                pixel(overlay.size.width * fx),
                pixel(overlay.size.height * fy),
            );
            if full.is_empty() {
                continue;
            }

            let mini = match &overlay.mini_overlay {
                Some(mini) => Rect::from_size(
                    pixel(mini.point.x * fx),
                    pixel(mini.point.y * fy),
                    pixel(mini.size.width * fx),
                    pixel(mini.size.height * fy),
                ),
                None => {
                    // SnapOverlay.SetPos(null): 30% of the full zone, centred.
                    let width = pixel(full.width() as f32 * 0.3);
                    let height = pixel(full.height() as f32 * 0.3);
                    Rect::from_size(
                        full.left + (full.width() - width) / 2,
                        full.top + (full.height() - height) / 2,
                        width,
                        height,
                    )
                }
            };

            overlays.push(OverlayZone { full, mini });
        }

        Self {
            areas,
            overlays,
            lines,
            line_band,
            line_width,
        }
    }

    /// Visual hit test. A mini overlay is the merged zone's pointer handle and
    /// always wins. Once that overlay is the current one, its `full` rect also
    /// stays selected while the pointer is nearer to the mini's centre than to
    /// the centre of the snap area underneath. Moving toward a cell centre
    /// hands the selection back to that cell, so a merged column or band does
    /// not swallow the areas it spans. `current_overlay` is the overlay
    /// already selected on this monitor, if any.
    pub fn hit_test(&self, x: i32, y: i32, current_overlay: Option<usize>) -> Option<ZoneRef> {
        for (index, overlay) in self.overlays.iter().enumerate().rev() {
            if overlay.mini.contains(x, y) {
                return Some(ZoneRef::Overlay(index));
            }
        }

        if let Some(index) = current_overlay
            && let Some(overlay) = self.overlays.get(index)
            && overlay.full.contains(x, y)
        {
            let keep = match self.areas.iter().find(|area| area.contains(x, y)) {
                Some(area) => {
                    distance_sq(overlay.mini.center(), x, y) <= distance_sq(area.center(), x, y)
                }
                None => true,
            };
            if keep {
                return Some(ZoneRef::Overlay(index));
            }
        }

        self.areas
            .iter()
            .position(|area| area.contains(x, y))
            .map(ZoneRef::Area)
    }

    pub fn target(&self, zone: ZoneRef) -> Option<Rect> {
        match zone {
            ZoneRef::Area(index) => self.areas.get(index).copied(),
            ZoneRef::Overlay(index) => self.overlays.get(index).map(|overlay| overlay.full),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.areas.is_empty() && self.overlays.is_empty()
    }
}

fn distance_sq(origin: (i32, i32), x: i32, y: i32) -> i64 {
    let dx = i64::from(origin.0) - i64::from(x);
    let dy = i64::from(origin.1) - i64::from(y);
    dx * dx + dy * dy
}

/// Narrows a layout coordinate to physical pixels, truncating toward zero the
/// way the `as i32` cast it replaces did (the .NET app's integer conversion
/// truncates too), and clamping instead of wrapping.
///
/// An `f32 as i32` cast already saturates at the bounds but turns `NaN` into
/// `0`; the settings parser rejects both, so this is the second line of
/// defence for the values computed here (the scaled 30% previews) rather than
/// read from disk. A zone at the coordinate extreme is a wrong zone, not a
/// panicking engine.
fn pixel(value: f32) -> i32 {
    narrow(f64::from(value).trunc())
}

/// [`pixel`] for a fractional value rounded to the nearest pixel first: the
/// area padding is a fractional DIP count and the .NET app rounds it.
fn pixel_rounded(value: f64) -> i32 {
    narrow(value.round())
}

fn narrow(value: f64) -> i32 {
    if value.is_nan() {
        0
    } else {
        value.clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32
    }
}

// ---------------------------------------------------------------------------
// Rectangle finder (Cyotek Slice Rectangle Sample, as used by SnapIt)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Segment {
    a: (i32, i32),
    b: (i32, i32),
    orientation: SplitDirection,
}

fn find_rectangles(width: i32, height: i32, extra: &[Segment]) -> Vec<Rect> {
    let mut segments = Vec::with_capacity(extra.len() + 4);
    segments.push(Segment {
        a: (0, 0),
        b: (width, 0),
        orientation: SplitDirection::Horizontal,
    });
    segments.push(Segment {
        a: (0, height),
        b: (width, height),
        orientation: SplitDirection::Horizontal,
    });
    segments.push(Segment {
        a: (0, 0),
        b: (0, height),
        orientation: SplitDirection::Vertical,
    });
    segments.push(Segment {
        a: (width, 0),
        b: (width, height),
        orientation: SplitDirection::Vertical,
    });
    segments.extend_from_slice(extra);

    fix_points(&mut segments);
    segments.sort_by_key(|segment| (segment.a.0, segment.a.1));

    let points = calculate_points(&segments);
    calculate_rectangles(&points)
}

fn fix_points(segments: &mut [Segment]) {
    let mut xs = Vec::with_capacity(segments.len() * 2);
    let mut ys = Vec::with_capacity(segments.len() * 2);
    for segment in segments.iter() {
        xs.push(segment.a.0);
        ys.push(segment.a.1);
        xs.push(segment.b.0);
        ys.push(segment.b.1);
    }

    const TOLERANCE: i32 = 4;
    // The comparison runs in `i64`: `value + TOLERANCE` overflows an `i32` at
    // `i32::MAX`, which debug builds panic on and release builds wrap into a
    // negative bound. A coordinate that large is only reachable through a
    // corrupt layout, but a corrupt layout must not take the engine down.
    let in_range = |value: i32, candidate: i32| {
        let value = i64::from(value);
        let candidate = i64::from(candidate);
        let tolerance = i64::from(TOLERANCE);
        value - tolerance < candidate && candidate < value + tolerance
    };

    for segment in segments.iter_mut().skip(4) {
        let location_x = xs.iter().copied().find(|&x| in_range(segment.a.0, x));
        let location_y = ys.iter().copied().find(|&y| in_range(segment.a.1, y));
        let end_x = xs.iter().copied().find(|&x| in_range(segment.b.0, x));
        let end_y = ys.iter().copied().find(|&y| in_range(segment.b.1, y));

        segment.a = (
            location_x.unwrap_or(segment.a.0),
            location_y.unwrap_or(segment.a.1),
        );
        segment.b = (end_x.unwrap_or(segment.b.0), end_y.unwrap_or(segment.b.1));
    }
}

fn update_point(points: &mut HashMap<(i32, i32), u8>, location: (i32, i32), flags: u8) {
    points
        .entry(location)
        .and_modify(|connections| *connections |= flags)
        .or_insert(flags);
}

fn calculate_points(segments: &[Segment]) -> HashMap<(i32, i32), u8> {
    let mut points = HashMap::new();

    for (index, segment) in segments.iter().enumerate() {
        let start_flags = match segment.orientation {
            SplitDirection::Horizontal => LEFT,
            SplitDirection::Vertical => TOP,
        };
        let end_flags = match segment.orientation {
            SplitDirection::Horizontal => RIGHT,
            SplitDirection::Vertical => BOTTOM,
        };
        update_point(&mut points, segment.a, start_flags);
        update_point(&mut points, segment.b, end_flags);

        for (other_index, other) in segments.iter().enumerate() {
            if index == other_index {
                continue;
            }

            let Some(intersection) = find_line_intersection(segment.a, segment.b, other.a, other.b)
            else {
                continue;
            };

            // The original treats Point.Empty (0,0) as "no intersection".
            if intersection == (0, 0) {
                continue;
            }

            let mut flags = 0;
            if intersection != segment.a && intersection != segment.b {
                flags |= match segment.orientation {
                    SplitDirection::Horizontal => LEFT | RIGHT,
                    SplitDirection::Vertical => TOP | BOTTOM,
                };
            } else if intersection != other.a && intersection != other.b {
                flags |= match other.orientation {
                    SplitDirection::Horizontal => LEFT | RIGHT,
                    SplitDirection::Vertical => TOP | BOTTOM,
                };
            }

            if flags != 0 {
                update_point(&mut points, intersection, flags);
            }
        }
    }

    points
}

fn calculate_rectangles(points: &HashMap<(i32, i32), u8>) -> Vec<Rect> {
    let mut horizontal: Vec<((i32, i32), u8)> = points
        .iter()
        .map(|(point, flags)| (*point, *flags))
        .collect();
    horizontal.sort_by_key(|(point, _)| point.0);

    let mut vertical = horizontal.clone();
    vertical.sort_by_key(|(point, _)| point.1);

    let mut by_coord = HashMap::with_capacity(points.len());
    for (point, flags) in points {
        by_coord.insert(*point, *flags);
    }

    let mut seen = HashSet::new();
    let mut rectangles = Vec::new();

    let mut top_lefts: Vec<((i32, i32), u8)> = points
        .iter()
        .map(|(point, flags)| (*point, *flags))
        .collect();
    top_lefts.sort_by_key(|(point, _)| (point.0, point.1));

    for (top_left, flags) in top_lefts {
        if flags & (LEFT | TOP) != LEFT | TOP {
            continue;
        }

        let top_right = horizontal.iter().find(|((x, y), other)| {
            *x > top_left.0 && *y == top_left.1 && (*other & (RIGHT | TOP) == RIGHT | TOP)
        });

        let Some((top_right, _)) = top_right else {
            continue;
        };

        let bottom_left = vertical.iter().find(|((x, y), other)| {
            *x == top_left.0 && *y > top_left.1 && (*other & (LEFT | BOTTOM) == LEFT | BOTTOM)
        });

        let Some((bottom_left, _)) = bottom_left else {
            continue;
        };

        let bottom_right = (top_right.0, bottom_left.1);
        let Some(bottom_right_flags) = by_coord.get(&bottom_right) else {
            continue;
        };

        if *bottom_right_flags & (RIGHT | BOTTOM) != RIGHT | BOTTOM {
            continue;
        }

        let rect = Rect::new(top_left.0, top_left.1, bottom_right.0, bottom_right.1);
        if !rect.is_empty() && seen.insert((rect.left, rect.top, rect.right, rect.bottom)) {
            rectangles.push(rect);
        }
    }

    rectangles
}

/// Integer line intersection, matching the original C# implementation
/// (including truncating integer division).
fn find_line_intersection(
    start1: (i32, i32),
    end1: (i32, i32),
    start2: (i32, i32),
    end2: (i32, i32),
) -> Option<(i32, i32)> {
    // Every difference and product below is an `i32` overflow waiting to
    // happen at the coordinate extremes, so the algebra runs in `i64` and the
    // result is narrowed only after the range check.
    let [x1, y1, x2, y2, x3, y3, x4, y4] = [
        i64::from(start1.0),
        i64::from(start1.1),
        i64::from(end1.0),
        i64::from(end1.1),
        i64::from(start2.0),
        i64::from(start2.1),
        i64::from(end2.0),
        i64::from(end2.1),
    ];

    let denom = (x2 - x1) * (y4 - y3) - (y2 - y1) * (x4 - x3);
    if denom == 0 {
        return None;
    }

    let numer = (y1 - y3) * (x4 - x3) - (x1 - x3) * (y4 - y3);
    let r = numer / denom;

    let numer2 = (y1 - y3) * (x2 - x1) - (x1 - x3) * (y2 - y1);
    let s = numer2 / denom;

    if (0..=1).contains(&r) && (0..=1).contains(&s) {
        // `r` is 0 or 1 here, so both points are on the segment between two
        // `i32` endpoints; narrow with a saturating cast for the arithmetic's
        // sake, never because the values need clamping.
        Some(((x1 + r * (x2 - x1)) as i32, (y1 + r * (y2 - y1)) as i32))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shipped_layout() -> Layout {
        crate::settings::parse_native(include_str!(
            "../packaging/windows/settings/snapit/layouts/3PartHorizontal.json"
        ))
        .expect("layout parse")
    }

    #[test]
    fn no_layout_is_one_full_screen_area() {
        let zones = MonitorZones::build(1920, 1040, None);
        assert_eq!(zones.areas, vec![Rect::new(0, 0, 1920, 1040)]);
        assert!(zones.overlays.is_empty());
    }

    #[test]
    fn three_part_layout_produces_five_areas() {
        let layout = shipped_layout();
        let zones = MonitorZones::build(2752, 1104, Some(&layout));

        assert_eq!(zones.areas.len(), 5, "areas: {:?}", zones.areas);
        assert_eq!(
            zones.areas,
            vec![
                Rect::new(0, 0, 917, 552),
                Rect::new(917, 0, 1834, 1104),
                Rect::new(1834, 0, 2752, 552),
                Rect::new(0, 552, 917, 1104),
                Rect::new(1834, 552, 2752, 1104),
            ]
        );
        assert_eq!(zones.overlays.len(), 6);
    }

    #[test]
    fn layout_scales_to_other_resolutions() {
        let layout = shipped_layout();
        let zones = MonitorZones::build(1376, 552, Some(&layout));
        assert_eq!(zones.areas.len(), 5);
        assert_eq!(zones.areas[1], Rect::new(458, 0, 917, 552));
        assert_eq!(zones.areas[4], Rect::new(917, 276, 1376, 552));
    }

    #[test]
    fn area_padding_shrinks_zones() {
        let mut layout = shipped_layout();
        layout.area_padding = 10.0;
        let zones = MonitorZones::build(2752, 1104, Some(&layout));
        assert_eq!(zones.areas[0], Rect::new(10, 10, 907, 542));
    }

    #[test]
    fn area_padding_follows_dpi_scale() {
        let mut layout = shipped_layout();
        layout.area_padding = 10.0;
        let zones = MonitorZones::build_scaled(2752, 1104, Some(&layout), 1.5);
        assert_eq!(zones.areas[0], Rect::new(15, 15, 902, 537));
    }

    #[test]
    fn a_mini_wins_and_a_selected_overlay_holds_near_it() {
        let layout = shipped_layout();
        let zones = MonitorZones::build(2752, 1104, Some(&layout));

        // The first mini overlay sits inside the left third.
        let mini = zones.overlays[0].mini;
        let x = mini.left + mini.width() / 2;
        let y = mini.top + mini.height() / 2;
        assert_eq!(zones.hit_test(x, y, None), Some(ZoneRef::Overlay(0)));

        // Just outside the mini but still close to its centre, the selected
        // overlay keeps the target.
        assert_eq!(
            zones.hit_test(mini.right + 12, y, Some(0)),
            Some(ZoneRef::Overlay(0))
        );

        // Toward the cell centre the cell wins, even though the pointer is
        // still inside the overlay's full rect.
        let full = zones.overlays[0].full;
        let x = full.left + 5;
        let y = full.bottom - 5;
        assert_eq!(zones.hit_test(x, y, Some(0)), Some(ZoneRef::Area(3)));
        assert_eq!(zones.hit_test(x, y, None), Some(ZoneRef::Area(3)));
    }

    #[test]
    fn a_merged_column_does_not_swallow_its_cells() {
        let zones = MonitorZones {
            areas: vec![Rect::new(0, 0, 100, 50), Rect::new(0, 50, 100, 100)],
            overlays: vec![OverlayZone {
                full: Rect::new(0, 0, 100, 100),
                mini: Rect::new(10, 10, 40, 30),
            }],
            ..MonitorZones::default()
        };

        assert_eq!(zones.hit_test(25, 20, None), Some(ZoneRef::Overlay(0)));
        assert_eq!(zones.hit_test(25, 70, Some(0)), Some(ZoneRef::Area(1)));
        assert_eq!(zones.hit_test(80, 20, Some(0)), Some(ZoneRef::Area(0)));

        // Between the mini and the top cell centre the overlay still holds,
        // so the merged column is not lost as soon as the pointer leaves the
        // mini.
        assert_eq!(zones.hit_test(25, 45, Some(0)), Some(ZoneRef::Overlay(0)));
        assert_eq!(zones.hit_test(25, 45, None), Some(ZoneRef::Area(0)));
    }

    #[test]
    fn mini_overlays_are_above_any_full_overlay() {
        let zones = MonitorZones {
            areas: vec![Rect::new(0, 0, 100, 100)],
            overlays: vec![
                OverlayZone {
                    full: Rect::new(0, 0, 50, 50),
                    mini: Rect::new(40, 40, 45, 45),
                },
                OverlayZone {
                    full: Rect::new(0, 0, 100, 100),
                    mini: Rect::new(10, 10, 20, 20),
                },
            ],
            ..MonitorZones::default()
        };

        // (42, 42) is inside overlay 0's mini and overlay 1's full area; the
        // mini is visually on top in the .NET control tree.
        assert_eq!(zones.hit_test(42, 42, None), Some(ZoneRef::Overlay(0)));
    }

    #[test]
    fn empty_layout_still_yields_the_screen_area() {
        let layout = Layout::default();
        let zones = MonitorZones::build(800, 600, Some(&layout));
        assert_eq!(zones.areas, vec![Rect::new(0, 0, 800, 600)]);
    }

    /// A line at the coordinate extreme used to take the zone finder down:
    /// `fix_points` computed `value + TOLERANCE` in `i32` (a debug panic and a
    /// release wrap), and `find_line_intersection` multiplied `i32`
    /// differences into an overflow. Both run in `i64` now; this only has to
    /// not panic and still produce a sane area.
    #[test]
    fn a_layout_at_the_coordinate_extreme_does_not_overflow() {
        let layout = Layout {
            size: crate::geometry::Size::new(100.0, 100.0),
            layout_lines: vec![
                crate::settings::LayoutLine {
                    point: crate::geometry::Point::new(i32::MAX as f32, 0.0),
                    size: crate::geometry::Size::new(0.0, i32::MAX as f32),
                    split_direction: SplitDirection::Vertical,
                },
                crate::settings::LayoutLine {
                    point: crate::geometry::Point::new(i32::MIN as f32, 0.0),
                    size: crate::geometry::Size::new(i32::MAX as f32, 0.0),
                    split_direction: SplitDirection::Horizontal,
                },
            ],
            layout_overlays: vec![crate::settings::LayoutOverlay {
                point: crate::geometry::Point::new(i32::MAX as f32, i32::MIN as f32),
                size: crate::geometry::Size::new(i32::MAX as f32, i32::MAX as f32),
                mini_overlay: None,
            }],
            area_padding: i32::MAX as f64,
            ..Layout::default()
        };

        let zones = MonitorZones::build(1920, 1080, Some(&layout));
        // Whatever it computes, it must still be a rectangle inside (or at
        // least representable at) the screen, never a wrapped one.
        for area in &zones.areas {
            assert!(!area.is_empty());
            assert!(area.left <= area.right && area.top <= area.bottom);
        }
    }

    /// `TOLERANCE` sits on both sides of the comparison in `fix_points`; the
    /// i64 form must not overflow at the bound.
    #[test]
    fn the_tolerance_does_not_overflow_at_the_bounds() {
        let segments = [
            Segment {
                a: (i32::MAX, 0),
                b: (i32::MAX, i32::MAX),
                orientation: SplitDirection::Vertical,
            },
            Segment {
                a: (i32::MIN, i32::MIN),
                b: (i32::MAX, i32::MIN),
                orientation: SplitDirection::Horizontal,
            },
        ];
        // Only the absence of a panic matters: the shapes are degenerate, the
        // arithmetic is not.
        let _ = find_rectangles(1920, 1080, &segments);
    }

    #[test]
    fn a_hover_arms_only_the_zone_inside_its_own_window() {
        let hover = Hover {
            window: 1,
            zone: ZoneRef::Overlay(3),
        };
        assert_eq!(hover.armed_overlay(1), Some(3));
        // The window index is not a zone index: another monitor must not see
        // this zone armed.
        assert_eq!(hover.armed_overlay(0), None);

        let area = Hover {
            window: 0,
            zone: ZoneRef::Area(2),
        };
        assert_eq!(area.armed_overlay(0), None);
    }

    #[test]
    fn every_merged_zone_holds_after_its_own_mini() {
        let layout = shipped_layout();
        let zones = MonitorZones::build(2752, 1104, Some(&layout));

        for (index, overlay) in zones.overlays.iter().enumerate() {
            let (cx, cy) = overlay.mini.center();
            assert_eq!(
                zones.hit_test(cx, cy, None),
                Some(ZoneRef::Overlay(index)),
                "mini of overlay {index} must select it"
            );

            // A few pixels off the mini, still nearer its centre than the
            // centre of the cell underneath, keeps that same merged zone.
            let x = cx + 8;
            let y = cy;
            assert!(
                overlay.full.contains(x, y),
                "overlay {index} full rect must contain a point beside its mini"
            );
            assert_eq!(
                zones.hit_test(x, y, Some(index)),
                Some(ZoneRef::Overlay(index)),
                "overlay {index} must stay selected next to its mini"
            );
        }
    }
}

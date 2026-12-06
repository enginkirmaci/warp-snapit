//! SnapIt settings and layout files.
//!
//! The native files are versioned snake_case. The importer still accepts the
//! old .NET shape (`%USERPROFILE%\.warp\snapit\Settings.json`) with its
//! quirks: numbers may be strings, points/sizes are `"x,y"` strings, colours
//! are `"#AARRGGBB"`, and `AreaPadding`/`BorderThickness` may be a number or a
//! `Thickness`-style string.

use std::collections::HashMap;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use serde::de::{self, Error as _, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::config;
use crate::geometry::{Point, Size, SplitDirection};
use crate::log;

// ---------------------------------------------------------------------------
// Enums
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MouseButton {
    Left,
    Right,
    #[default]
    Middle,
    XButton1,
    XButton2,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HoldKey {
    #[default]
    Control,
    Alt,
    Shift,
    Win,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HoldKeyBehaviour {
    #[default]
    HoldToEnable,
    HoldToDisable,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MatchRule {
    #[default]
    Contains,
    Exact,
    Wildcard,
}

// ---------------------------------------------------------------------------
// Colour
// ---------------------------------------------------------------------------

/// An ARGB colour. The .NET app stores these as `"#AARRGGBB"`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Color {
    pub a: u8,
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Color {
    pub const fn new(a: u8, r: u8, g: u8, b: u8) -> Self {
        Self { a, r, g, b }
    }

    /// Multiplies the alpha channel by `opacity` (the theme's window opacity).
    pub fn with_opacity(self, opacity: f64) -> Self {
        let a = (self.a as f64 * opacity).clamp(0.0, 255.0).round() as u8;
        Self { a, ..self }
    }

    fn parse(value: &str) -> Option<Self> {
        let hex = value.trim().trim_start_matches('#');
        // non-ASCII can never be hex, and the byte slicing below would panic
        // inside a multi-byte char — a user-edited "€aaaaa" must not abort
        // startup inside serde
        if !hex.is_ascii() {
            return None;
        }
        let (a, r, g, b) = match hex.len() {
            8 => (
                u8::from_str_radix(&hex[0..2], 16).ok()?,
                u8::from_str_radix(&hex[2..4], 16).ok()?,
                u8::from_str_radix(&hex[4..6], 16).ok()?,
                u8::from_str_radix(&hex[6..8], 16).ok()?,
            ),
            6 => (
                255,
                u8::from_str_radix(&hex[0..2], 16).ok()?,
                u8::from_str_radix(&hex[2..4], 16).ok()?,
                u8::from_str_radix(&hex[4..6], 16).ok()?,
            ),
            _ => return None,
        };
        Some(Self::new(a, r, g, b))
    }

    fn to_hex(self) -> String {
        format!("#{:02X}{:02X}{:02X}{:02X}", self.a, self.r, self.g, self.b)
    }
}

impl Default for Color {
    fn default() -> Self {
        Self::new(0, 0, 0, 0)
    }
}

impl Serialize for Color {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_hex())
    }
}

impl<'de> Deserialize<'de> for Color {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ColorVisitor;

        impl<'de> Visitor<'de> for ColorVisitor {
            type Value = Color;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a colour string like \"#AARRGGBB\" or [a, r, g, b]")
            }

            fn visit_str<E: de::Error>(self, value: &str) -> Result<Color, E> {
                Color::parse(value).ok_or_else(|| E::custom(format!("invalid colour: {value}")))
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Color, A::Error> {
                let a = seq.next_element::<u8>()?.unwrap_or(255);
                let r = seq.next_element::<u8>()?.unwrap_or(0);
                let g = seq.next_element::<u8>()?.unwrap_or(0);
                let b = seq.next_element::<u8>()?.unwrap_or(0);
                Ok(Color::new(a, r, g, b))
            }
        }

        deserializer.deserialize_any(ColorVisitor)
    }
}

// ---------------------------------------------------------------------------
// Point / Size
// ---------------------------------------------------------------------------

/// The largest magnitude a layout coordinate may carry. `zones` narrows these
/// into `i32` pixels, so a larger value is not representable there.
///
/// The bound is stated in `f32` terms on purpose: `f32` cannot represent
/// `i32::MAX` exactly, so `i32::MAX as f32` is 2^31 and a coordinate written
/// as `2147483647` arrives as that. Everything up to it is accepted, and
/// `zones` clamps the 2^31 edge onto `i32::MAX` when it narrows.
const MAX_ABS_COORDINATE: f64 = i32::MAX as f32 as f64;

/// Validates one coordinate of a `"x,y"` pair: a layout is user data, and
/// `"inf,0"` or `"1e40,0"` would otherwise reach the pixel arithmetic.
fn coordinate<E: de::Error>(field: &str, value: f32) -> Result<f32, E> {
    if !value.is_finite() {
        return Err(E::custom(format!(
            "{field} must be a finite number, got {value}"
        )));
    }
    if f64::from(value).abs() > MAX_ABS_COORDINATE {
        return Err(E::custom(format!("{field} is out of range: {value}")));
    }
    Ok(value)
}

fn pair_from_str<E: de::Error>(value: &str, field: &str) -> Result<(f32, f32), E> {
    let mut parts = value.split(',');
    let first = parts
        .next()
        .ok_or_else(|| E::custom(format!("{field}: expected \"x,y\"")))?
        .trim()
        .parse::<f32>()
        .map_err(|_| E::custom(format!("{field}: invalid number in \"{value}\"")))?;
    let second = parts
        .next()
        .ok_or_else(|| E::custom(format!("{field}: expected \"x,y\"")))?
        .trim()
        .parse::<f32>()
        .map_err(|_| E::custom(format!("{field}: invalid number in \"{value}\"")))?;
    Ok((coordinate(field, first)?, coordinate(field, second)?))
}

impl Serialize for Point {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&format!("{},{}", self.x, self.y))
    }
}

impl<'de> Deserialize<'de> for Point {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct PointVisitor;

        impl<'de> Visitor<'de> for PointVisitor {
            type Value = Point;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a point string like \"10,20\"")
            }

            fn visit_str<E: de::Error>(self, value: &str) -> Result<Point, E> {
                let (x, y) = pair_from_str(value, "point")?;
                Ok(Point::new(x, y))
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Point, A::Error> {
                let x = seq.next_element::<f32>()?.unwrap_or(0.0);
                let y = seq.next_element::<f32>()?.unwrap_or(0.0);
                Ok(Point::new(coordinate("point", x)?, coordinate("point", y)?))
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Point, A::Error> {
                let mut x = 0.0;
                let mut y = 0.0;
                while let Some(key) = map.next_key::<String>()? {
                    match key.to_ascii_lowercase().as_str() {
                        "x" => x = map.next_value()?,
                        "y" => y = map.next_value()?,
                        _ => {
                            let _ = map.next_value::<de::IgnoredAny>()?;
                        }
                    }
                }
                Ok(Point::new(coordinate("point", x)?, coordinate("point", y)?))
            }
        }

        deserializer.deserialize_any(PointVisitor)
    }
}

impl Serialize for Size {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&format!("{},{}", self.width, self.height))
    }
}

impl<'de> Deserialize<'de> for Size {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct SizeVisitor;

        impl<'de> Visitor<'de> for SizeVisitor {
            type Value = Size;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a size string like \"100,200\"")
            }

            fn visit_str<E: de::Error>(self, value: &str) -> Result<Size, E> {
                let (width, height) = pair_from_str(value, "size")?;
                Ok(Size::new(width, height))
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Size, A::Error> {
                let width = seq.next_element::<f32>()?.unwrap_or(0.0);
                let height = seq.next_element::<f32>()?.unwrap_or(0.0);
                Ok(Size::new(
                    coordinate("size", width)?,
                    coordinate("size", height)?,
                ))
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Size, A::Error> {
                let mut width = 0.0;
                let mut height = 0.0;
                while let Some(key) = map.next_key::<String>()? {
                    match key.to_ascii_lowercase().as_str() {
                        "width" => width = map.next_value()?,
                        "height" => height = map.next_value()?,
                        _ => {
                            let _ = map.next_value::<de::IgnoredAny>()?;
                        }
                    }
                }
                Ok(Size::new(
                    coordinate("size", width)?,
                    coordinate("size", height)?,
                ))
            }
        }

        deserializer.deserialize_any(SizeVisitor)
    }
}

// ---------------------------------------------------------------------------
// Flexible numbers
// ---------------------------------------------------------------------------

/// The largest magnitude a numeric setting may carry. Everything this schema
/// stores as a number is a pixel, DIP or millisecond value, so nothing
/// legitimate comes near `i32::MAX`; a larger value could only saturate the
/// `i32` arithmetic in `zones`.
const MAX_ABS_NUMBER: f64 = i32::MAX as f64;

/// Accepts a JSON number or a numeric string (System.Text.Json writes numbers
/// as strings in some SnapIt versions).
pub fn number_from_value<E: de::Error>(value: &serde_json::Value) -> Result<f64, E> {
    number_from_value_for(value, "number")
}

/// [`number_from_value`] with the field named in the error.
///
/// A user-edited `"inf"` or `"NaN"` parses as an `f64` but is not a number the
/// engine can use: `NaN` compares false against every bound and `inf` overflows
/// the pixel arithmetic it is later narrowed into. Both are refused here, at
/// the parse edge, where the error can name the key.
fn number_from_value_for<E: de::Error>(value: &serde_json::Value, field: &str) -> Result<f64, E> {
    let number = match value {
        serde_json::Value::Number(n) => n
            .as_f64()
            .ok_or_else(|| E::custom(format!("{field}: number out of range")))?,
        serde_json::Value::String(s) => s
            .trim()
            .parse::<f64>()
            .map_err(|_| E::custom(format!("{field}: invalid number: {s}")))?,
        other => {
            return Err(E::custom(format!(
                "{field}: expected a number, got {other}"
            )));
        }
    };

    finite_in_range(number, field)
}

/// The shared bound every flexible number takes: finite, and small enough to
/// survive being narrowed into the engine's `i32` pixel and millisecond fields.
fn finite_in_range<E: de::Error>(number: f64, field: &str) -> Result<f64, E> {
    if !number.is_finite() {
        return Err(E::custom(format!(
            "{field}: must be a finite number, got {number}"
        )));
    }
    if number.abs() > MAX_ABS_NUMBER {
        return Err(E::custom(format!("{field}: number out of range: {number}")));
    }
    Ok(number)
}

fn de_f64_flexible<'de, D: Deserializer<'de>>(deserializer: D) -> Result<f64, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    number_from_value_for(&value, "opacity")
}

fn de_i32_flexible<'de, D: Deserializer<'de>>(deserializer: D) -> Result<i32, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    let number = number_from_value_for(&value, "mouse_drag_delay")?;
    // `number_from_value_for` already bounds the magnitude, but rounding can
    // still land one past `i32::MAX`; cast only after the check.
    let rounded = number.round();
    if !(f64::from(i32::MIN)..=f64::from(i32::MAX)).contains(&rounded) {
        return Err(D::Error::custom(format!(
            "mouse_drag_delay: out of range: {number}"
        )));
    }
    Ok(rounded as i32)
}

/// `Thickness` is written as `1`, `"1"`, `"1,2"` or `"1,2,3,4"`; only the
/// uniform value matters to SnapIt.
fn de_thickness_for<'de, D: Deserializer<'de>>(
    deserializer: D,
    field: &str,
) -> Result<f64, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    match &value {
        serde_json::Value::String(s) => {
            let first = s.split(',').next().unwrap_or(s).trim();
            // "inf" is a valid f64 and not a valid thickness, so the string
            // takes the same finite/range check a bare number does
            let parsed = first
                .parse::<f64>()
                .map_err(|_| D::Error::custom(format!("{field}: invalid thickness: {s}")))?;
            finite_in_range(parsed, field)
        }
        _ => number_from_value_for(&value, field),
    }
}

fn de_border_thickness<'de, D: Deserializer<'de>>(deserializer: D) -> Result<f64, D::Error> {
    de_thickness_for(deserializer, "border_thickness")
}

fn de_area_padding<'de, D: Deserializer<'de>>(deserializer: D) -> Result<f64, D::Error> {
    de_thickness_for(deserializer, "area_padding")
}

// ---------------------------------------------------------------------------
// Settings
// ---------------------------------------------------------------------------

/// `SnapAreaTheme` from the .NET app.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(default, rename_all = "snake_case", deny_unknown_fields)]
pub struct Theme {
    pub highlight_color: Color,
    pub overlay_color: Color,
    pub border_color: Color,
    #[serde(deserialize_with = "de_border_thickness")]
    pub border_thickness: f64,
    #[serde(deserialize_with = "de_f64_flexible")]
    pub opacity: f64,
}

impl Default for Theme {
    fn default() -> Self {
        Self {
            // The shipped seed's values, not `SnapAreaTheme`'s constructor:
            // `Settings::default()` only reaches a run with no seed folder
            // (a plain `target\release` build, say), and the two must describe
            // the same snapping. `parses_shipped_settings` pins the pair.
            highlight_color: Color::new(200, 0, 0, 0),
            overlay_color: Color::new(50, 255, 255, 255),
            border_color: Color::new(200, 150, 150, 150),
            border_thickness: 1.0,
            opacity: 0.6,
        }
    }
}

/// `settings.json`.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(default, rename_all = "snake_case", deny_unknown_fields)]
pub struct Settings {
    pub enable_mouse: bool,
    pub drag_by_title: bool,
    pub mouse_button: MouseButton,
    #[serde(deserialize_with = "de_i32_flexible")]
    pub mouse_drag_delay: i32,
    pub enable_hold_key: bool,
    pub hold_key: HoldKey,
    pub hold_key_behaviour: HoldKeyBehaviour,
    pub disable_for_fullscreen: bool,
    pub disable_for_modal: bool,
    pub enable_automatic_window_cornering: bool,
    pub screens_layouts: HashMap<String, String>,
    pub deactivated_screens: Vec<String>,
    pub theme: Theme,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            enable_mouse: true,
            // The shipped seed's values; see `Theme::default`.
            drag_by_title: false,
            mouse_button: MouseButton::Middle,
            mouse_drag_delay: 20,
            enable_hold_key: false,
            hold_key: HoldKey::Control,
            hold_key_behaviour: HoldKeyBehaviour::HoldToEnable,
            disable_for_fullscreen: true,
            disable_for_modal: true,
            enable_automatic_window_cornering: false,
            screens_layouts: HashMap::new(),
            deactivated_screens: Vec::new(),
            theme: Theme::default(),
        }
    }
}

// ---------------------------------------------------------------------------
// Layouts
// ---------------------------------------------------------------------------

/// A `LayoutLines` entry.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, rename_all = "snake_case", deny_unknown_fields)]
pub struct LayoutLine {
    pub point: Point,
    pub size: Size,
    pub split_direction: SplitDirection,
}

impl Default for LayoutLine {
    fn default() -> Self {
        Self {
            point: Point::default(),
            size: Size::default(),
            split_direction: SplitDirection::Vertical,
        }
    }
}

/// A `LayoutOverlays` entry; `mini_overlay` is where the normal-state preview
/// is drawn, while `point`/`size` describe the merged zone itself.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, rename_all = "snake_case", deny_unknown_fields)]
pub struct LayoutOverlay {
    pub point: Point,
    pub size: Size,
    pub mini_overlay: Option<MiniOverlay>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, rename_all = "snake_case", deny_unknown_fields)]
pub struct MiniOverlay {
    pub point: Point,
    pub size: Size,
}

/// A layout file from `layouts/*.json`.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, rename_all = "snake_case", deny_unknown_fields)]
pub struct Layout {
    pub guid: String,
    pub name: String,
    pub size: Size,
    pub layout_lines: Vec<LayoutLine>,
    pub layout_overlays: Vec<LayoutOverlay>,
    #[serde(deserialize_with = "de_area_padding")]
    pub area_padding: f64,
}

impl Layout {
    pub fn scaled_lines(&self, work_width: i32, work_height: i32) -> (f32, f32) {
        let fx = if self.size.width > 0.0 {
            work_width as f32 / self.size.width
        } else {
            1.0
        };
        let fy = if self.size.height > 0.0 {
            work_height as f32 / self.size.height
        } else {
            1.0
        };
        (fx, fy)
    }
}

// ---------------------------------------------------------------------------
// Excluded applications
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, rename_all = "snake_case", deny_unknown_fields)]
pub struct ExcludedApplication {
    pub keyword: String,
    pub match_rule: MatchRule,
    pub mouse: bool,
}

impl ExcludedApplication {
    fn new(keyword: &str, match_rule: MatchRule, mouse: bool) -> Self {
        Self {
            keyword: keyword.to_string(),
            match_rule,
            mouse,
        }
    }

    /// Mirrors `WindowsService.IsExcludedApplication`: `Contains` is
    /// case-insensitive, `Exact` is case-sensitive, and `Wildcard` is the
    /// unanchored, case-insensitive regex the .NET code builds from the glob.
    pub fn matches(&self, title: &str) -> bool {
        if self.keyword.trim().is_empty() {
            return false;
        }

        match self.match_rule {
            MatchRule::Contains => title.to_lowercase().contains(&self.keyword.to_lowercase()),
            MatchRule::Exact => title == self.keyword,
            MatchRule::Wildcard => wildcard_match(&self.keyword, title),
        }
    }
}

/// True when any mouse exclusion rule matches. The .NET app builds this list
/// once at startup (`Applications.Where(i => i.Mouse)`).
pub fn is_excluded(rules: &[ExcludedApplication], title: &str) -> bool {
    rules.iter().any(|rule| rule.mouse && rule.matches(title))
}

/// Glob matcher with `*` and `?`, case-insensitive. The pattern is implicitly
/// wrapped in `*...*` because `Regex.IsMatch` is unanchored.
pub fn wildcard_match(pattern: &str, input: &str) -> bool {
    let pattern: Vec<char> = format!("*{pattern}*").to_lowercase().chars().collect();
    let input: Vec<char> = input.to_lowercase().chars().collect();

    let mut pattern_index = 0;
    let mut input_index = 0;
    let mut star: Option<usize> = None;
    let mut star_input = 0;

    while input_index < input.len() {
        if pattern_index < pattern.len()
            && (pattern[pattern_index] == '?' || pattern[pattern_index] == input[input_index])
        {
            pattern_index += 1;
            input_index += 1;
        } else if pattern_index < pattern.len() && pattern[pattern_index] == '*' {
            star = Some(pattern_index);
            star_input = input_index;
            pattern_index += 1;
        } else if let Some(star_index) = star {
            pattern_index = star_index + 1;
            star_input += 1;
            input_index = star_input;
        } else {
            return false;
        }
    }

    while pattern_index < pattern.len() && pattern[pattern_index] == '*' {
        pattern_index += 1;
    }

    pattern_index == pattern.len()
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, rename_all = "snake_case", deny_unknown_fields)]
pub struct ExcludedApplicationSettings {
    pub applications: Vec<ExcludedApplication>,
}

// ---------------------------------------------------------------------------
// Retired keys
// ---------------------------------------------------------------------------

/// The keys the native schema has retired: the .NET fields this port never
/// read (its version marker, the keyboard toggle, the main-window and app-theme
/// switches, the six shortcuts, the update-check flags) and the two native
/// fields dropped along with them. A file that still carries one loads; it is
/// not written back.
const RETIRED_KEYS: &[&str] = &[
    "version",
    "enable_keyboard",
    "show_main_window",
    "app_theme",
    "move_up_shortcut",
    "move_down_shortcut",
    "move_left_shortcut",
    "move_right_shortcut",
    "cycle_layouts_shortcut",
    "start_stop_shortcut",
    "is_version3000_message_shown",
    "check_for_new_version",
    "run_as_admin",
    "mouse_hover_animation",
    // `ExcludedApplication`'s .NET field; this port filters on the mouse only
    "keyboard",
];

/// Keys whose values are user data, so the strip pass leaves them alone.
const OPAQUE_KEYS: &[&str] = &["screens_layouts"];

/// Reads a versioned document held in memory the way a store reads a file: the
/// version marker and the retired keys are dropped before the strict struct
/// sees it. The probes pin the shipped fixtures through this, where no store
/// path is in play.
#[cfg(test)]
pub(crate) fn parse_native<T: de::DeserializeOwned>(text: &str) -> Option<T> {
    let mut value: serde_json::Value = serde_json::from_str(config::strip_bom(text)).ok()?;
    value.as_object_mut()?.remove(config::VERSION_KEY);
    config::strip_keys(&mut value, RETIRED_KEYS, OPAQUE_KEYS);
    serde_json::from_value(value).ok()
}

// ---------------------------------------------------------------------------
// Paths and loading
// ---------------------------------------------------------------------------

/// `%USERPROFILE%`, falling back to `$HOME` for tests on Linux.
fn home_dir() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("."))
}

/// `%USERPROFILE%\.warp` (falls back to `$HOME` for tests on Linux).
pub fn user_data_root() -> PathBuf {
    home_dir().join(".warp")
}

/// `%USERPROFILE%\.warp\snapit` — shared with Warp Station.
pub fn snapit_root() -> PathBuf {
    user_data_root().join("snapit")
}

/// Whether `path` names a JSON document, matched case-insensitively.
///
/// Windows hands out names in whatever case the file was created with, and a
/// user renaming a layout in Explorer can end up with `LAYOUT.JSON`. The
/// extension check used to demand the exact lowercase spelling, so such a file
/// was skipped without a word — not imported, not listed, not loaded. The
/// platform is case-insensitive there, so the check is too.
fn is_json_file(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
}

/// `%USERPROFILE%\.devtools\snapit` — the pre-suite folder the .NET companion
/// kept `Settings.json` and the layouts in.
fn legacy_snapit_dir() -> PathBuf {
    home_dir().join(".devtools").join("snapit")
}

/// The native files this build writes.
pub fn settings_file() -> PathBuf {
    snapit_root().join("settings.json")
}

pub fn excluded_applications_file() -> PathBuf {
    snapit_root().join("excluded_applications.json")
}

pub fn layouts_dir() -> PathBuf {
    snapit_root().join("layouts")
}

/// The .NET-shaped files an upgrade imports once.
fn legacy_settings_file() -> PathBuf {
    snapit_root().join("Settings.json")
}

fn legacy_excluded_applications_file() -> PathBuf {
    snapit_root().join("ExcludedApplicationSettings.json")
}

/// True only when both paths canonicalise to the same existing file.
///
/// The comparison must be positive: comparing `Option`s let two *failed*
/// canonicalisations read as one file (`None == None`), so a locked or
/// vanished pair looked like a collision. `retire_legacy` would then keep a
/// genuine legacy file forever, and the import path would believe two distinct
/// files were the same. A pair that cannot be canonicalised is "not known to
/// be one file", which is the answer both callers need.
fn same_file(left: &Path, right: &Path) -> bool {
    matches!(
        (fs::canonicalize(left), fs::canonicalize(right)),
        (Ok(a), Ok(b)) if a == b
    )
}

/// True only when `legacy` is *known* to be a different file from `current`.
///
/// The two callers read the legacy file instead of the current one, so an
/// unprovable comparison must not choose it: a `current` file that exists but
/// cannot be canonicalised (locked, permission denied) is read itself rather
/// than shop the import a possibly-unrelated `legacy` path.
fn legacy_is_separate(legacy: &Path, current: &Path) -> bool {
    legacy.exists() && current.exists() && !same_file(legacy, current)
}

fn retire_legacy(legacy: &Path, current: &Path) {
    // Deleting needs positive proof that the two are different: on Windows
    // `Settings.json` and `settings.json` are one file, and a pair we cannot
    // canonicalise could be exactly that pair. Leaving an unprovable legacy
    // file behind costs one import attempt; deleting the wrong one costs the
    // user's settings.
    if legacy_is_separate(legacy, current) {
        let _ = fs::remove_file(legacy);
    }
}

/// `<exe dir>\settings\snapit` — shipped defaults used to seed the user folder.
pub fn install_defaults_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("."))
        .join("settings")
        .join("snapit")
}

/// Moves the pre-suite `~/.devtools/snapit` folder into the shared
/// `~/.warp/snapit` one, the way `warpui_kit_platform::paths::adopt_legacy_dir`
/// does: a missing target renames the whole folder, an existing one moves its
/// children over — the new layout wins a file collision, a folder collision
/// keeps both sides — and a missing legacy folder is a no-op, so this runs on
/// every start. It runs before the seed: a seeded `settings.json` would block
/// Warp Station's own `.devtools` merge and strand the old files.
fn adopt_legacy_snapit() {
    adopt_legacy_dir(&legacy_snapit_dir(), &snapit_root());
}

/// The testable body of [`adopt_legacy_snapit`].
fn adopt_legacy_dir(legacy: &Path, target: &Path) {
    if !legacy.is_dir() || legacy == target {
        return;
    }
    if !target.exists() {
        // the suite root may not exist yet on a machine whose only SnapIt
        // data is the pre-suite folder; rename needs the parent in place
        if let Some(parent) = target.parent()
            && let Err(err) = fs::create_dir_all(parent)
        {
            log::line(&format!("could not create {}: {err}", parent.display()));
            return;
        }
        match fs::rename(legacy, target) {
            Ok(()) => log::line(&format!(
                "moved the pre-suite SnapIt folder {} to {}",
                legacy.display(),
                target.display()
            )),
            Err(err) => log::line(&format!(
                "could not move the pre-suite SnapIt folder {}: {err}",
                legacy.display()
            )),
        }
        return;
    }
    let Ok(entries) = fs::read_dir(legacy) else {
        return;
    };
    let mut moved = 0usize;
    let mut kept = false;
    for entry in entries.flatten() {
        let source = entry.path();
        let destination = target.join(entry.file_name());
        if destination.exists() {
            if source.is_dir() {
                // a folder collision could hold live layouts — keep both
                // sides for a manual pass instead of deleting either
                log::line(&format!(
                    "keeping the pre-suite {}: {} already exists",
                    source.display(),
                    destination.display()
                ));
                kept = true;
                continue;
            }
            // the new layout wins: the pre-suite copy is superseded
            let _ = fs::remove_file(&source);
            continue;
        }
        match fs::rename(&source, &destination) {
            Ok(()) => moved += 1,
            Err(err) => log::line(&format!(
                "could not move the pre-suite {}: {err}",
                source.display()
            )),
        }
    }
    if moved > 0 {
        log::line(&format!(
            "moved {moved} pre-suite item(s) into {}",
            target.display()
        ));
    }
    if !kept {
        // remove_dir only succeeds once the folder is empty: a leftover keeps
        // the legacy folder for the next start
        let _ = fs::remove_dir(legacy);
    }
}

fn copy_missing(source: &Path, destination: &Path) {
    if destination.exists() {
        return;
    }
    if let Some(parent) = destination.parent()
        && let Err(err) = fs::create_dir_all(parent)
    {
        log::line(&format!("could not create {}: {err}", parent.display()));
    }
    if let Err(err) = fs::copy(source, destination) {
        // without this the app runs on built-in defaults with no trace of why
        log::line(&format!("could not seed {}: {err}", destination.display()));
    }
}

/// One-time seed from the shipped defaults; existing user files win.
pub fn seed_from_install_defaults() {
    let source = install_defaults_dir();
    if !source.is_dir() {
        // The built-in defaults now equal the seed's settings, but the folder
        // also carries the layouts and the exclusion list: without it a run
        // silently has no layout and snaps to the full screen. Say so once, in
        // the log the app's docs call the field diagnostic.
        static ABSENT: std::sync::Once = std::sync::Once::new();
        ABSENT.call_once(|| {
            log::line(&format!(
                "no shipped settings seed at {}; using the built-in defaults with no layouts",
                source.display()
            ));
        });
        return;
    }

    if let Ok(entries) = fs::read_dir(&source) {
        for entry in entries.flatten() {
            let path = entry.path();
            if is_json_file(&path)
                && let Some(name) = path.file_name()
            {
                // A .NET file is the user's real settings; the importer must
                // see it instead of a freshly seeded native default.
                let legacy = match name.to_str() {
                    Some("settings.json") => Some(legacy_settings_file()),
                    Some("excluded_applications.json") => Some(legacy_excluded_applications_file()),
                    _ => None,
                };
                if legacy.is_some_and(|path| path.exists()) {
                    continue;
                }
                copy_missing(&path, &snapit_root().join(name));
            }
        }
    }

    let source_layouts = source.join("layouts");
    if let Ok(entries) = fs::read_dir(source_layouts) {
        for entry in entries.flatten() {
            let path = entry.path();
            if is_json_file(&path)
                && let Some(name) = path.file_name()
            {
                copy_missing(&path, &snapit_root().join("layouts").join(name));
            }
        }
    }
}

fn read_legacy_value(path: &Path) -> Option<serde_json::Value> {
    let text = fs::read_to_string(path).ok()?;
    serde_json::from_str(config::strip_bom(&text)).ok()
}

/// `settings.json`'s store: the retired keys are stripped before the strict
/// structs see the document.
fn settings_store(path: PathBuf) -> config::Store<Settings> {
    config::Store::new(path)
        .retired(RETIRED_KEYS)
        .opaque(OPAQUE_KEYS)
}

fn excluded_store(path: PathBuf) -> config::Store<ExcludedApplicationSettings> {
    config::Store::new(path).retired(RETIRED_KEYS)
}

fn layout_store(path: PathBuf) -> config::Store<Layout> {
    config::Store::new(path).retired(RETIRED_KEYS)
}

fn import_settings(path: &Path) -> Option<Settings> {
    let mut value = read_legacy_value(path)?;
    config::rename_keys(&mut value, &["screens_layouts"]).ok()?;
    config::move_key(&mut value, "deactived_screens", "deactivated_screens");
    config::map_value(
        &mut value,
        "mouse_button",
        &[
            ("Left", "left"),
            ("Right", "right"),
            ("Middle", "middle"),
            ("XButton1", "x_button1"),
            ("XButton2", "x_button2"),
        ],
    );
    config::map_value(
        &mut value,
        "hold_key",
        &[
            ("Control", "control"),
            ("Alt", "alt"),
            ("Shift", "shift"),
            ("Win", "win"),
        ],
    );
    config::map_value(
        &mut value,
        "hold_key_behaviour",
        &[
            ("HoldToEnable", "hold_to_enable"),
            ("HoldToDisable", "hold_to_disable"),
        ],
    );
    config::strip_keys(&mut value, RETIRED_KEYS, OPAQUE_KEYS);
    serde_json::from_value(value).ok()
}

fn import_excluded(path: &Path) -> Option<ExcludedApplicationSettings> {
    let mut value = read_legacy_value(path)?;
    config::rename_keys(&mut value, &[]).ok()?;
    if let Some(applications) = value
        .get_mut("applications")
        .and_then(serde_json::Value::as_array_mut)
    {
        for application in applications {
            config::map_value(
                application,
                "match_rule",
                &[
                    ("Contains", "contains"),
                    ("Exact", "exact"),
                    ("Wildcard", "wildcard"),
                ],
            );
        }
    }
    config::strip_keys(&mut value, RETIRED_KEYS, &[]);
    serde_json::from_value(value).ok()
}

fn import_layout(path: &Path) -> Option<Layout> {
    let mut value = read_legacy_value(path)?;
    config::rename_keys(&mut value, &[]).ok()?;
    if let Some(lines) = value
        .get_mut("layout_lines")
        .and_then(serde_json::Value::as_array_mut)
    {
        for line in lines {
            config::map_value(
                line,
                "split_direction",
                &[("Vertical", "vertical"), ("Horizontal", "horizontal")],
            );
        }
    }
    config::strip_keys(&mut value, RETIRED_KEYS, &[]);
    serde_json::from_value(value).ok()
}

/// Replace `path` with `contents` atomically: a uniquely named temp file next
/// to the target, then rename over it (atomic on the same volume), so a crash
/// mid-write never leaves a truncated file behind. Both Warp Station and this
/// companion read these files; the notes app's writer is the family's
/// reference, duplicated here rather than reached across apps.
///
/// The temp file is opened with `create_new`, so a same-user process that
/// guessed the name cannot have planted a symlink there first: the open fails
/// instead of writing the settings through the link to a path of its choosing.
/// A name that is already taken is retried with a fresh one, which is also
/// what makes two writers in the same nanosecond safe.
pub fn write_atomically(path: &Path, contents: &str) -> std::io::Result<()> {
    if let Some(dir) = path.parent()
        && !dir.as_os_str().is_empty()
    {
        fs::create_dir_all(dir)?;
    }
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "file".into());
    let tmp = create_temp_file(path, &file_name, contents)?;
    // On failure the temp file stays: it is a complete copy, and the
    // destination is untouched. Do not delete the destination to force the
    // rename through — a retry that failed after the delete would leave no
    // settings file at all.
    replace_file(&tmp, path)
}

/// Writes `contents` to a brand-new temp file beside `path` and returns its
/// name.
///
/// `create_new` is the whole point: `File::open`-style creation of a path that
/// already exists would follow a symlink an attacker in the same profile
/// planted, and the rename would then move *their* file over the settings —
/// or worse, the write would land on the link target. The open either creates
/// a file nobody else can claim, or fails with `AlreadyExists`, which is
/// retried with a new name.
fn create_temp_file(path: &Path, file_name: &str, contents: &str) -> std::io::Result<PathBuf> {
    use std::io::Write as _;

    let pid = std::process::id();
    for attempt in 0..16u32 {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        // the attempt joins the name so two writers that read the same clock
        // ticket still ask for different files
        let tmp = path.with_file_name(format!("{file_name}.{nanos:x}-{pid}-{attempt}.tmp"));
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
        {
            Ok(mut file) => {
                // A failed write must not leave a half-written temp beside the
                // settings: `create_new` made this name ours, so removing it
                // cannot take anyone else's file.
                match file.write_all(contents.as_bytes()) {
                    Ok(()) => return Ok(tmp),
                    Err(err) => {
                        drop(file);
                        let _ = fs::remove_file(&tmp);
                        return Err(err);
                    }
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        format!(
            "no unique temp name beside {} after 16 attempts",
            path.display()
        ),
    ))
}

/// Moves `tmp` over `path`, replacing an existing destination in one call.
///
/// Windows gets `MoveFileExW(MOVEFILE_REPLACE_EXISTING)`: unlike deleting the
/// destination first, the old file is swapped out atomically and is never
/// absent, even when the call fails. Other platforms keep `fs::rename`, which
/// already replaces the destination.
fn replace_file(tmp: &Path, path: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        use windows::Win32::Storage::FileSystem::{MOVEFILE_REPLACE_EXISTING, MoveFileExW};
        use windows::core::HSTRING;

        let from = HSTRING::from(tmp);
        let to = HSTRING::from(path);
        // SAFETY: both strings are live, NUL-terminated and only read for the
        // duration of the call.
        unsafe { MoveFileExW(&from, &to, MOVEFILE_REPLACE_EXISTING) }
            .map_err(|err| std::io::Error::other(format!("replace {}: {err}", path.display())))
    }
    #[cfg(not(windows))]
    {
        fs::rename(tmp, path)
    }
}

/// Reads `settings.json`; an old `Settings.json` is imported once, then
/// retired. A missing file gets the defaults written.
pub fn load_settings() -> Settings {
    load_settings_into(&mut Vec::new(), false)
}

/// The body of [`load_settings`], collecting a fallback-to-defaults note.
///
/// The note is one named line — the file and the parse error — because the
/// whole file is replaced in the engine with the defaults when it fails: an
/// owner who cannot see why every setting "reset" needs the exact file and the
/// exact key serde refused.
fn load_settings_into(problems: &mut Vec<String>, read_only: bool) -> Settings {
    load_settings_paths(settings_file(), legacy_settings_file(), problems, read_only)
}

/// [`load_settings_into`] with the paths passed in, so a probe can drive the
/// failure path without touching the real `%USERPROFILE%\.warp\snapit`.
///
/// `read_only` skips every write this function would otherwise make (the
/// first-run seed, the one-time import rewrite, retiring the legacy file): the
/// `--dump-zones` diagnostic must not change the state it describes.
fn load_settings_paths(
    path: PathBuf,
    legacy: PathBuf,
    problems: &mut Vec<String>,
    read_only: bool,
) -> Settings {
    let store = settings_store(path.clone());

    if !path.exists() {
        if legacy.exists() {
            if let Some(settings) = import_settings(&legacy) {
                if read_only {
                    return settings;
                }
                if store.save(&settings).is_ok() {
                    retire_legacy(&legacy, &path);
                    return settings;
                }
            }
            fall_back(
                problems,
                &legacy,
                "the old settings file could not be imported; the built-in defaults apply",
            );
            return Settings::default();
        }
        let settings = Settings::default();
        if !read_only {
            let _ = store.save(&settings);
        }
        return settings;
    }

    match store.load() {
        Ok(settings) => settings,
        Err(err) if err.needs_import() => {
            let source = if legacy_is_separate(&legacy, &path) {
                legacy.clone()
            } else {
                path.clone()
            };
            let Some(settings) = import_settings(&source) else {
                fall_back(
                    problems,
                    &source,
                    "the settings file could not be imported; the built-in defaults apply",
                );
                return Settings::default();
            };
            if read_only {
                return settings;
            }
            if store.save(&settings).is_ok() {
                retire_legacy(&legacy, &path);
            }
            settings
        }
        Err(err) => {
            fall_back(
                problems,
                &path,
                &format!(
                    "the settings file could not be read ({err}); the built-in defaults apply"
                ),
            );
            Settings::default()
        }
    }
}

/// Logs one named line and remembers it for `--dump-zones`.
fn fall_back(problems: &mut Vec<String>, path: &Path, what: &str) {
    let message = format!("{what}: {}", path.display());
    log::line(&message);
    problems.push(message);
}

pub fn load_excluded_applications() -> Vec<ExcludedApplication> {
    load_excluded_applications_into(false)
}

/// The body of [`load_excluded_applications`]; `read_only` skips the seed, the
/// import rewrite and the legacy retire, for `--dump-zones`.
fn load_excluded_applications_into(read_only: bool) -> Vec<ExcludedApplication> {
    let path = excluded_applications_file();
    let legacy = legacy_excluded_applications_file();
    let store = excluded_store(path.clone());

    if !path.exists() {
        if legacy.exists() {
            match import_excluded(&legacy) {
                Some(settings) if read_only => {
                    return with_program_manager(settings.applications);
                }
                Some(settings) if store.save(&settings).is_ok() => {
                    retire_legacy(&legacy, &path);
                }
                _ => log::line(&format!(
                    "could not import {}; keeping it for a manual pass",
                    legacy.display()
                )),
            }
        } else if !read_only {
            let _ = store.save(&ExcludedApplicationSettings::default());
        }
    } else {
        match store.load() {
            Ok(_) => {}
            Err(err) if err.needs_import() => {
                let source = if legacy_is_separate(&legacy, &path) {
                    legacy.clone()
                } else {
                    path.clone()
                };
                match import_excluded(&source) {
                    Some(settings) if read_only => {
                        return with_program_manager(settings.applications);
                    }
                    Some(settings) => {
                        if store.save(&settings).is_ok() {
                            retire_legacy(&legacy, &path);
                        }
                    }
                    None => log::line(&format!(
                        "could not import {}; keeping it for a manual pass",
                        source.display()
                    )),
                }
            }
            Err(err) => log::line(&format!("could not read {}: {err}", path.display())),
        }
    }

    let applications = store
        .load()
        .map(|settings| settings.applications)
        .unwrap_or_default();
    with_program_manager(applications)
}

/// Match the .NET SettingService: always exclude the desktop shell.
fn with_program_manager(mut applications: Vec<ExcludedApplication>) -> Vec<ExcludedApplication> {
    if !applications
        .iter()
        .any(|app| app.keyword.eq_ignore_ascii_case("Program Manager"))
    {
        applications.push(ExcludedApplication::new(
            "Program Manager",
            MatchRule::Contains,
            true,
        ));
    }

    applications
}

/// Loads every parseable `layouts/*.json`, sorted by name. An old
/// PascalCase layout is imported in place and rewritten versioned.
pub fn load_layouts() -> Vec<Layout> {
    load_layouts_into(false)
}

/// The body of [`load_layouts`]; `read_only` skips rewriting an imported
/// layout, for `--dump-zones`.
fn load_layouts_into(read_only: bool) -> Vec<Layout> {
    load_layouts_in(&layouts_dir(), read_only)
}

/// [`load_layouts_into`] with the folder passed in, so a test can drive the
/// extension and import rules without touching `%USERPROFILE%\.warp\snapit`.
fn load_layouts_in(folder: &Path, read_only: bool) -> Vec<Layout> {
    let mut layouts = Vec::new();

    if let Ok(entries) = fs::read_dir(folder) {
        for entry in entries.flatten() {
            let path = entry.path();
            if !is_json_file(&path) {
                continue;
            }
            let store = layout_store(path.clone());
            match store.load() {
                Ok(layout) => layouts.push(layout),
                Err(err) if err.needs_import() => {
                    let Some(layout) = import_layout(&path) else {
                        log::line(&format!("could not import {}", path.display()));
                        continue;
                    };
                    if !read_only {
                        let _ = store.save(&layout);
                    }
                    layouts.push(layout);
                }
                Err(err) => log::line(&format!("could not read {}: {err}", path.display())),
            }
        }
    }

    layouts.sort_by(|a, b| a.name.cmp(&b.name));
    layouts
}

/// Everything the engine needs from disk.
#[derive(Clone, Debug, Default)]
pub struct Config {
    pub settings: Settings,
    pub excluded_applications: Vec<ExcludedApplication>,
    pub layouts: Vec<Layout>,
    /// Settings files that exist but could not be read or parsed, so a run fell
    /// back to [`Settings::default`]. This app has no window, tray or toast,
    /// and Warp Station starts it with `CREATE_NO_WINDOW`, so the log line is
    /// otherwise the whole report: `--dump-zones` prints these too.
    pub problems: Vec<String>,
}

impl Config {
    /// Loads every settings file for a run: the pre-suite folder is adopted
    /// and missing files are seeded, so the engine has a complete set.
    pub fn load() -> Self {
        Self::collect(false)
    }

    /// The `--dump-zones` half of [`Config::load`]: it reads exactly the files
    /// a run would read, but never adopts, seeds, imports or retires anything,
    /// so the diagnostic leaves the tree it describes unchanged.
    pub fn load_read_only() -> Self {
        Self::collect(true)
    }

    fn collect(read_only: bool) -> Self {
        let mut problems = Vec::new();
        if !read_only {
            adopt_legacy_snapit();
            seed_from_install_defaults();
        }
        Self {
            settings: load_settings_into(&mut problems, read_only),
            excluded_applications: load_excluded_applications_into(read_only),
            layouts: load_layouts_into(read_only),
            problems,
        }
    }

    /// Resolves the layout for a monitor. `keys` are the device identifiers
    /// (`\\.\DISPLAY1` and the display-interface path); both are checked
    /// case-insensitively because the two implementations name screens
    /// slightly differently.
    pub fn layout_for(&self, keys: &[String]) -> Option<&Layout> {
        layout_for(&self.settings, &self.layouts, keys)
    }

    pub fn is_deactivated(&self, keys: &[String]) -> bool {
        is_deactivated(&self.settings, keys)
    }
}

pub fn layout_for<'a>(
    settings: &Settings,
    layouts: &'a [Layout],
    keys: &[String],
) -> Option<&'a Layout> {
    // A key with a mapping that points at a deleted GUID is "no layout" for
    // that key, but it must not decide for the monitor: the same screen also
    // carries a second key (`\\.\DISPLAY1` and the interface path), and a live
    // mapping on it wins. Only when no key resolves to a layout does a stale
    // mapping mean "no layout" instead of "first layout".
    let mut stale = false;
    for key in keys {
        let Some(guid) = settings
            .screens_layouts
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(key.trim()))
            .map(|(_, guid)| guid.trim())
        else {
            continue;
        };

        // An empty mapping means "first layout"; a mapping to a missing
        // layout means "no layout", matching SettingService.GetSnapScreens.
        if guid.is_empty() {
            return layouts.first();
        }
        if let Some(layout) = layouts
            .iter()
            .find(|layout| layout.guid.eq_ignore_ascii_case(guid))
        {
            return Some(layout);
        }
        stale = true;
    }

    if stale {
        return None;
    }
    layouts.first()
}

pub fn is_deactivated(settings: &Settings, keys: &[String]) -> bool {
    settings.settings_deactivated(keys)
}

impl Settings {
    fn settings_deactivated(&self, keys: &[String]) -> bool {
        self.deactivated_screens.iter().any(|screen| {
            keys.iter()
                .any(|key| screen.eq_ignore_ascii_case(key.trim()))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A path suffix unique to this thread, so the temp-dir tests in one
    /// binary do not collide with each other.
    fn thread_suffix() -> String {
        let id = format!("{:?}", std::thread::current().id());
        id.replace(['(', ')'], "")
    }

    /// The error text the loader reports for `text`: the field name and
    /// serde's reason.
    fn parse_error<T: de::DeserializeOwned + std::fmt::Debug>(text: &str) -> String {
        let mut value: serde_json::Value = serde_json::from_str(config::strip_bom(text)).unwrap();
        value
            .as_object_mut()
            .expect("a document")
            .remove(config::VERSION_KEY);
        config::strip_keys(&mut value, RETIRED_KEYS, OPAQUE_KEYS);
        serde_json::from_value::<T>(value)
            .expect_err("the document must be refused")
            .to_string()
    }

    #[test]
    fn color_parse_takes_ascii_hex_only() {
        // 8 *bytes* of a multi-byte string must not slice inside a char
        assert_eq!(
            Color::parse("#80FFFFFF"),
            Some(Color::new(0x80, 0xFF, 0xFF, 0xFF))
        );
        assert_eq!(
            Color::parse("FFFFFF"),
            Some(Color::new(255, 0xFF, 0xFF, 0xFF))
        );
        assert_eq!(
            Color::parse("  #80ffffff "),
            Some(Color::new(0x80, 0xFF, 0xFF, 0xFF))
        );
        assert_eq!(Color::parse("€aaaaa"), None);
        assert_eq!(Color::parse("RRGG"), None);
        assert_eq!(Color::parse(""), None);
    }

    #[test]
    fn parses_shipped_settings() {
        let text = include_str!("../packaging/windows/settings/snapit/settings.json");
        let settings: Settings = parse_native(text).expect("settings parse");
        assert!(settings.enable_mouse);
        assert!(!settings.drag_by_title);
        assert_eq!(settings.mouse_button, MouseButton::Middle);
        assert_eq!(settings.mouse_drag_delay, 20);
        assert_eq!(settings.theme.opacity, 0.6);
        assert_eq!(
            settings.theme.overlay_color,
            Color::new(0x32, 0xFF, 0xFF, 0xFF)
        );
    }

    /// The seed is shipped next to the exe, so a `target\release` run that
    /// cannot find it falls back to [`Settings::default`]. The two are the same
    /// configuration and must stay that way: a default that snaps on "drag
    /// anywhere in the window" with a near-invisible overlay is not a harmless
    /// fallback, it is a different app.
    #[test]
    fn the_built_in_defaults_equal_the_shipped_seed() {
        let text = include_str!("../packaging/windows/settings/snapit/settings.json");
        let seed: Settings = parse_native(text).expect("settings parse");
        assert_eq!(
            Settings::default(),
            seed,
            "Settings::default() drifted from packaging/windows/settings/snapit/settings.json"
        );
    }

    /// The comparison must be a positive one. Two paths that both fail to
    /// canonicalise used to compare equal through `Option` equality
    /// (`None == None`), so a pair of *missing* files — or a locked one —
    /// looked like the same file. `retire_legacy` then kept a genuine legacy
    /// file forever, and the import path could read the wrong file.
    #[test]
    fn two_unreadable_paths_are_not_the_same_file() {
        let missing = std::env::temp_dir().join(format!(
            "snapit-missing-{}-{}",
            std::process::id(),
            thread_suffix(),
        ));
        let other = missing.with_extension("also-missing");
        let _ = fs::remove_file(&missing);
        let _ = fs::remove_file(&other);

        assert!(
            !same_file(&missing, &other),
            "two canonicalisation failures are not one file"
        );
        assert!(
            !same_file(&missing, &missing),
            "even the same missing path is not provably one file"
        );
        assert!(!legacy_is_separate(&missing, &other), "neither exists");
    }

    /// `retire_legacy` only deletes when both paths canonicalise and differ.
    /// An unprovable pair stays on disk: the cost of a stale file is one more
    /// import attempt, the cost of deleting the just-written one is the user's
    /// settings.
    #[test]
    fn an_unprovable_legacy_file_is_kept() {
        let dir = std::env::temp_dir().join(format!(
            "snapit-retire-{}-{}",
            std::process::id(),
            thread_suffix(),
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let legacy = dir.join("OldSettings.json");
        let current = dir.join("settings.json");
        fs::write(&legacy, "{}").unwrap();

        // `current` does not exist, so the pair cannot be proven distinct.
        retire_legacy(&legacy, &current);
        assert!(
            legacy.exists(),
            "a legacy file is not retired against a file that cannot be compared"
        );

        // Two genuinely different files: the legacy one goes.
        fs::write(&current, "{}").unwrap();
        retire_legacy(&legacy, &current);
        assert!(!legacy.exists(), "a distinct legacy file is retired");
        assert!(current.exists(), "the file just written survives");

        let _ = fs::remove_dir_all(&dir);
    }

    /// The native name and the .NET name differ only by case, so on Windows
    /// they are one file: `settings_file()` and `legacy_settings_file()` can
    /// never be treated as two, and every fixture must use distinct names to
    /// model a collision. `same_file` is the guard that makes the import path
    /// safe — it refuses to retire the file it just read.
    #[cfg(windows)]
    #[test]
    fn a_case_only_difference_names_one_file() {
        let dir = std::env::temp_dir().join(format!("snapit-case-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let dotnet = dir.join("Settings.json");
        fs::write(&dotnet, "{}").unwrap();

        assert!(
            dir.join("settings.json").exists(),
            "writing the .NET name created the native one"
        );
        assert!(
            same_file(&dotnet, &dir.join("settings.json")),
            "the guard the import path relies on must see one file here"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn parses_shipped_layout() {
        let text =
            include_str!("../packaging/windows/settings/snapit/layouts/3PartHorizontal.json");
        let layout: Layout = parse_native(text).expect("layout parse");
        assert_eq!(layout.name, "3 Part Horizontal");
        assert_eq!(layout.size.width, 2752.0);
        assert_eq!(layout.layout_lines.len(), 4);
        assert_eq!(layout.layout_overlays.len(), 6);
        assert_eq!(
            layout.layout_lines[0].split_direction,
            SplitDirection::Vertical
        );
        assert!(layout.layout_overlays[0].mini_overlay.is_some());
    }

    /// D: the extension match is case-insensitive.
    ///
    /// Windows writes the name a file was created with, so a layout renamed
    /// in Explorer can be `LAYOUT.JSON`. The old exact-match check skipped it
    /// silently: no import, no listing, no engine zone.
    #[test]
    fn a_json_extension_matches_regardless_of_case() {
        for name in ["layout.json", "layout.JSON", "layout.Json", "LAYOUT.JSON"] {
            assert!(is_json_file(Path::new(name)), "{name} is a JSON document");
        }
        for name in ["layout.json.bak", "layout", "layout.txt", "json"] {
            assert!(!is_json_file(Path::new(name)), "{name} is not one");
        }
    }

    /// D: the loader really reads a layout whose extension is not lowercase.
    ///
    /// The filename is the only thing that differs from a working layout, so a
    /// loader that skipped `LAYOUT.JSON` would come back with zero layouts
    /// rather than the one on disk.
    #[test]
    fn a_loaded_folder_accepts_an_upper_case_extension() {
        let dir = std::env::temp_dir().join(format!(
            "snapit-layouts-case-{}-{}",
            std::process::id(),
            thread_suffix()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let text =
            include_str!("../packaging/windows/settings/snapit/layouts/3PartHorizontal.json");
        fs::write(dir.join("3PartHorizontal.JSON"), text).unwrap();
        // a non-JSON neighbour must stay out of the list
        fs::write(dir.join("notes.txt"), "not a layout").unwrap();

        let layouts = load_layouts_in(&dir, true);
        assert_eq!(layouts.len(), 1, "the upper-case extension is loaded");
        assert_eq!(layouts[0].name, "3 Part Horizontal");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn writes_numbers_as_numbers_and_colours_as_hex() {
        let settings = Settings::default();
        let json = serde_json::to_string(&settings).expect("serialize");
        assert!(json.contains("\"mouse_drag_delay\":20"));
        assert!(json.contains("\"border_thickness\":1.0"));
        assert!(json.contains("\"highlight_color\":\"#C8000000\""));
    }

    /// A user-edited settings file is not a trusted one. `"inf"`, `"NaN"` and
    /// `"1e40"` all parse as `f64`, and each used to get through: `NaN` then
    /// compares false against every bound, `inf` overflows the `i32` zone
    /// arithmetic, and `1e40` saturates a `round() as i32` cast to
    /// `i32::MAX`. Refusing them at the parse edge names the key in the
    /// report the owner reads.
    #[test]
    fn non_finite_and_huge_numbers_are_refused() {
        for value in [
            "\"inf\"", "\"-inf\"", "\"NaN\"", "\"1e40\"", "1e40", "1e300",
        ] {
            let text = format!(r#"{{"schema_version":1,"mouse_drag_delay":{value}}}"#);
            let err = parse_error::<Settings>(&text);
            assert!(
                err.contains("mouse_drag_delay"),
                "the error names the field for {value}: {err}"
            );
        }

        // A real number still loads, and the string form the .NET writer used
        // still loads.
        for value in ["20", "\"20\""] {
            let text = format!(r#"{{"schema_version":1,"mouse_drag_delay":{value}}}"#);
            let settings = parse_native::<Settings>(&text).expect("a finite delay loads");
            assert_eq!(settings.mouse_drag_delay, 20);
        }
    }

    #[test]
    fn non_finite_and_huge_floats_are_refused() {
        for value in ["\"inf\"", "\"NaN\"", "\"1e40\"", "1e40"] {
            let text = format!(r#"{{"schema_version":1,"theme":{{"opacity":{value}}}}}"#);
            let err = parse_error::<Settings>(&text);
            assert!(err.contains("opacity"), "the error names the field: {err}");

            let text = format!(r#"{{"schema_version":1,"theme":{{"border_thickness":{value}}}}}"#);
            let err = parse_error::<Settings>(&text);
            assert!(
                err.contains("border_thickness"),
                "the error names the field: {err}"
            );
        }
    }

    /// `"x,y"` is the layout encoding (`Point`/`Size`), and it parses `f32`:
    /// `"inf,0"` used to reach the pixmap and zone arithmetic as an infinity.
    #[test]
    fn a_point_or_size_must_be_finite_and_in_range() {
        for pair in ["\"inf,0\"", "\"0,NaN\"", "\"-inf,0\"", "\"1e40,0\""] {
            let text = format!(
                r##"{{"schema_version":1,"size":"100,100","layout_lines":[{{"point":{pair}}}]}}"##
            );
            let err = parse_error::<Layout>(&text);
            assert!(err.contains("point"), "the error names the field: {err}");
        }

        // The same bound on a `Size` and on the overlay/mini points, which are
        // separate deserialize paths.
        for pair in ["\"inf,0\"", "\"1e40,0\""] {
            let text = format!(
                r##"{{"schema_version":1,"size":{pair},"layout_overlays":[{{"point":{pair},"size":{pair},"mini_overlay":{{"point":{pair}}}}}]}}"##
            );
            let err = parse_error::<Layout>(&text);
            assert!(
                err.contains("size") || err.contains("point"),
                "the error names the field: {err}"
            );
        }

        // `i32::MAX` itself still parses (the zone math is what has to cope
        // with it), and the shipped layout's fractional values are untouched.
        let text = format!(
            r##"{{"schema_version":1,"size":"100,100","layout_lines":[{{"point":"{},0"}}]}}"##,
            i32::MAX
        );
        let layout = parse_native::<Layout>(&text).expect("i32::MAX is in range");
        assert_eq!(layout.layout_lines[0].point.x, MAX_ABS_COORDINATE as f32);
    }

    /// `number_from_value` is the public helper the importers reach for; it
    /// takes the same bound.
    #[test]
    fn number_from_value_refuses_non_finite() {
        for json in ["\"inf\"", "\"NaN\"", "\"1e40\""] {
            let value: serde_json::Value = serde_json::from_str(json).unwrap();
            let parsed: Result<f64, serde_json::Error> = number_from_value(&value);
            assert!(parsed.is_err(), "{json} must be refused");
        }
        let value: serde_json::Value = serde_json::from_str("1.5").unwrap();
        let parsed: Result<f64, serde_json::Error> = number_from_value(&value);
        assert_eq!(parsed.unwrap(), 1.5);
    }

    #[test]
    fn exclusion_rules_match_like_the_dotnet_service() {
        let contains = ExcludedApplication::new("chrome", MatchRule::Contains, true);
        assert!(contains.matches("Google Chrome"));
        assert!(!contains.matches("Firefox"));

        let exact = ExcludedApplication::new("Google Chrome", MatchRule::Exact, true);
        assert!(exact.matches("Google Chrome"));
        assert!(!exact.matches("google chrome"));

        let wildcard = ExcludedApplication::new("chrome*tab", MatchRule::Wildcard, true);
        assert!(wildcard.matches("Google Chrome — New Tab"));
        assert!(!wildcard.matches("Google Chrome"));

        // Regex.IsMatch is unanchored, so a bare glob matches a substring.
        let bare = ExcludedApplication::new("taskmgr", MatchRule::Wildcard, true);
        assert!(bare.matches("Windows Taskmgr Window"));

        assert!(is_excluded(
            std::slice::from_ref(&contains),
            "Google Chrome"
        ));
        assert!(!is_excluded(std::slice::from_ref(&contains), ""));

        let keyboard_only = ExcludedApplication::new("chrome", MatchRule::Contains, false);
        assert!(!is_excluded(
            std::slice::from_ref(&keyboard_only),
            "Google Chrome"
        ));
    }

    fn layout(guid: &str, name: &str) -> Layout {
        Layout {
            guid: guid.to_string(),
            name: name.to_string(),
            ..Layout::default()
        }
    }

    #[test]
    fn layout_lookup_matches_dotnet_semantics() {
        let layouts = vec![layout("aaa", "First"), layout("bbb", "Second")];
        let mut settings = Settings::default();
        let display = "\\\\.\\DISPLAY1".to_string();

        // No mapping at all: the first layout is used.
        assert_eq!(
            layout_for(&settings, &layouts, std::slice::from_ref(&display))
                .map(|layout| layout.name.as_str()),
            Some("First")
        );

        // An empty mapping also means "first layout".
        settings
            .screens_layouts
            .insert(display.clone(), String::new());
        assert_eq!(
            layout_for(&settings, &layouts, std::slice::from_ref(&display))
                .map(|layout| layout.name.as_str()),
            Some("First")
        );

        // A mapping to an existing GUID selects it (case-insensitively).
        settings
            .screens_layouts
            .insert(display.clone(), "BBB".into());
        assert_eq!(
            layout_for(&settings, &layouts, std::slice::from_ref(&display))
                .map(|layout| layout.name.as_str()),
            Some("Second")
        );

        // A mapping to a missing layout yields no layout, not the first one.
        settings
            .screens_layouts
            .insert(display, "does-not-exist".into());
        assert!(layout_for(&settings, &layouts, &["\\\\.\\DISPLAY1".to_string()]).is_none());

        // Unknown monitors fall back to the first layout.
        assert_eq!(
            layout_for(&settings, &layouts, &["\\\\.\\DISPLAY9".to_string()])
                .map(|layout| layout.name.as_str()),
            Some("First")
        );
    }

    #[test]
    fn layout_lookup_checks_every_device_key() {
        let layouts = vec![layout("aaa", "First"), layout("bbb", "Second")];
        let mut settings = Settings::default();
        settings
            .screens_layouts
            .insert("\\\\?\\DISPLAY#DEL123#1".into(), "bbb".into());

        let keys = vec![
            "\\\\.\\DISPLAY1".to_string(),
            "\\\\?\\DISPLAY#DEL123#1".to_string(),
        ];
        assert_eq!(
            layout_for(&settings, &layouts, &keys).map(|layout| layout.name.as_str()),
            Some("Second")
        );
    }

    /// The same monitor is looked up by `\\.\DISPLAY1` and by its interface
    /// path. A mapping on the first that names a deleted layout GUID must not
    /// stop the second, valid mapping from resolving.
    #[test]
    fn a_stale_first_key_does_not_shadow_a_valid_second() {
        let layouts = vec![layout("aaa", "First"), layout("bbb", "Second")];
        let mut settings = Settings::default();
        settings
            .screens_layouts
            .insert("\\\\.\\DISPLAY1".into(), "deleted-guid".into());
        settings
            .screens_layouts
            .insert("\\\\?\\DISPLAY#DEL123#1".into(), "bbb".into());

        let keys = vec![
            "\\\\.\\DISPLAY1".to_string(),
            "\\\\?\\DISPLAY#DEL123#1".to_string(),
        ];
        assert_eq!(
            layout_for(&settings, &layouts, &keys).map(|layout| layout.name.as_str()),
            Some("Second"),
            "the live mapping on the second key wins"
        );

        // With no live mapping on any key, the stale one still means "no
        // layout" rather than falling back to the first.
        let only_stale = vec!["\\\\.\\DISPLAY1".to_string()];
        assert!(layout_for(&settings, &layouts, &only_stale).is_none());
    }

    #[test]
    fn deactivated_screens_match_case_insensitively() {
        let mut settings = Settings::default();
        settings
            .deactivated_screens
            .push("\\\\.\\DISPLAY2".to_string());

        assert!(is_deactivated(&settings, &["\\\\.\\display2".to_string()]));
        assert!(!is_deactivated(&settings, &["\\\\.\\DISPLAY1".to_string()]));
    }

    #[test]
    fn atomic_write_replaces_and_leaves_no_temp_files() {
        let dir = std::env::temp_dir().join(format!("snapit-atomic-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let target = dir.join("note.json");
        write_atomically(&target, "first").unwrap();
        write_atomically(&target, "second").unwrap();
        assert_eq!(fs::read_to_string(&target).unwrap(), "second");
        let leftovers: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(
            leftovers.is_empty(),
            "no temp files left behind: {leftovers:?}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    /// Every temp name the writer asks for is opened with `create_new`, so a
    /// name already occupied by a symlink is refused rather than followed.
    ///
    /// The planted link cannot be predicted by name (the writer no longer
    /// uses a predictable one), so the test plants the link at the exact path
    /// the first attempt would take by asking the writer's own naming for it,
    /// then proves the retry still lands the contents on the target. Symlinks
    /// need a privilege on Windows, so the test runs only where they do not.
    #[cfg(unix)]
    #[test]
    fn a_planted_temp_name_is_refused_instead_of_followed() {
        let dir = std::env::temp_dir().join(format!(
            "snapit-symlink-{}-{}",
            std::process::id(),
            thread_suffix()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let target = dir.join("settings.json");
        let elsewhere = dir.join("attacker.json");
        fs::write(&elsewhere, "attacker").unwrap();

        // A symlink planted at a name the old predictable scheme would have
        // produced must not receive the settings through the link.
        let planted = dir.join("settings.json.0-0-0.tmp");
        std::os::unix::fs::symlink(&elsewhere, &planted).unwrap();

        write_atomically(&target, "real settings").unwrap();
        assert_eq!(fs::read_to_string(&target).unwrap(), "real settings");
        assert_eq!(
            fs::read_to_string(&elsewhere).unwrap(),
            "attacker",
            "the planted link's destination is untouched"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    /// A temp name that already exists is retried with a fresh one, so a
    /// leftover from a crashed run cannot fail the next write.
    #[test]
    fn an_occupied_temp_name_is_retried() {
        let dir = std::env::temp_dir().join(format!(
            "snapit-occupied-{}-{}",
            std::process::id(),
            thread_suffix()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let target = dir.join("settings.json");
        // the first attempt's name, claimed by a directory so the write fails
        // with `AlreadyExists` rather than following anything
        let occupied = dir.join("settings.json.0-0-0.tmp");
        fs::create_dir_all(&occupied).unwrap();

        write_atomically(&target, "settings after a retry").unwrap();
        assert_eq!(
            fs::read_to_string(&target).unwrap(),
            "settings after a retry"
        );
        assert!(occupied.is_dir(), "the occupant is left alone");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_old_settings_file_imports_once() {
        let dir = std::env::temp_dir().join(format!("snapit-import-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("Settings.json");
        fs::write(
            &path,
            r##"{
                "EnableMouse": false,
                "MouseButton": "XButton1",
                "ScreensLayouts": {"\\\\.\\DISPLAY1": "guid"},
                "DeactivedScreens": ["\\\\.\\DISPLAY2"],
                "Version": "2.0",
                "EnableKeyboard": true,
                "ShowMainWindow": true,
                "AppTheme": 1,
                "MoveUpShortcut": "Ctrl + Alt + Up",
                "CycleLayoutsShortcut": "Ctrl + Alt + C",
                "IsVersion3000MessageShown": true,
                "CheckForNewVersion": true,
                "RunAsAdmin": true,
                "MouseHoverAnimation": true,
                "Theme": {"HighlightColor": "#C8000000", "BorderThickness": "1"}
            }"##,
        )
        .unwrap();

        // every .NET-only key above is retired: the import must still land
        let settings = import_settings(&path).expect("imports");
        assert!(!settings.enable_mouse);
        assert_eq!(settings.mouse_button, MouseButton::XButton1);
        assert_eq!(
            settings.screens_layouts.get("\\\\.\\DISPLAY1"),
            Some(&"guid".to_string())
        );
        assert_eq!(settings.deactivated_screens, vec!["\\\\.\\DISPLAY2"]);
        assert_eq!(settings.theme.border_thickness, 1.0);

        let json = serde_json::to_string(&settings).unwrap();
        assert!(json.contains("\"deactivated_screens\""));
        assert!(json.contains("\"x_button1\""));
        assert!(!json.contains("DeactivedScreens"));
        for retired in [
            "version",
            "enable_keyboard",
            "run_as_admin",
            "mouse_hover_animation",
        ] {
            assert!(
                !json.contains(retired),
                "{retired} is not written back: {json}"
            );
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_old_settings_file_imports_with_a_bom() {
        let dir = std::env::temp_dir().join(format!("snapit-import-bom-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("Settings.json");
        // the .NET app wrote these with a BOM; the importer must still read it
        fs::write(
            &path,
            "\u{feff}{\"EnableMouse\": false, \"MouseButton\": \"XButton2\"}",
        )
        .unwrap();

        let settings = import_settings(&path).expect("imports a BOM-prefixed file");
        assert!(!settings.enable_mouse);
        assert_eq!(settings.mouse_button, MouseButton::XButton2);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_older_native_file_with_retired_keys_still_loads() {
        let dir = std::env::temp_dir().join(format!("snapit-retired-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        // a file this port wrote before the fields were dropped: the retired
        // keys are stripped on read instead of refused
        fs::write(
            &path,
            r##"{
                "schema_version": 1,
                "enable_mouse": false,
                "run_as_admin": true,
                "mouse_hover_animation": true,
                "version": "2.0",
                "enable_keyboard": true,
                "move_up_shortcut": "Ctrl + Alt + Up"
            }"##,
        )
        .unwrap();

        let settings = settings_store(path).load().expect("an old file loads");
        assert!(!settings.enable_mouse, "the live keys still apply");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_unknown_key_is_refused() {
        let dir = std::env::temp_dir().join(format!("snapit-unknown-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        fs::write(&path, r#"{"schema_version": 1, "enabel_mouse": false}"#).unwrap();

        let err = settings_store(path)
            .load()
            .expect_err("a mistyped key is reported, not ignored");
        assert!(matches!(err, config::Error::Json(_)), "{err}");
        assert!(err.to_string().contains("unknown field"), "{err}");
        let _ = fs::remove_dir_all(&dir);
    }

    /// A strict parse failure falls back to the whole default set, and this app
    /// has no window or toast to say so: the collected note is the only report,
    /// and `--dump-zones` prints it.
    #[test]
    fn a_broken_settings_file_reports_the_file_and_the_parse_error() {
        let dir = std::env::temp_dir().join(format!("snapit-broken-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        fs::write(&path, r#"{"schema_version": 1, "enabel_mouse": false}"#).unwrap();

        let mut problems = Vec::new();
        let settings = load_settings_paths(
            path.clone(),
            dir.join("Settings.json"),
            &mut problems,
            false,
        );

        assert_eq!(
            settings,
            Settings::default(),
            "a failed load falls back to the built-in defaults"
        );
        assert_eq!(problems.len(), 1, "exactly one report: {problems:?}");
        let report = &problems[0];
        assert!(
            report.contains(&path.display().to_string()),
            "the report names the file: {report}"
        );
        assert!(
            report.contains("unknown field") && report.contains("enabel_mouse"),
            "the report carries serde's error: {report}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    /// The `--dump-zones` load is the read-only one: a missing settings file
    /// stays missing instead of being seeded, and the diagnostic still reports
    /// what a run would have done.
    #[test]
    fn a_read_only_load_writes_nothing() {
        let dir = std::env::temp_dir().join(format!("snapit-read-only-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        // Not `Settings.json`: the two names are one file on a case-insensitive
        // filesystem, so the fixture could not tell "imported" from "written".
        // The real pair collides there on purpose, and `same_file` is what
        // keeps the import from retiring the file it just read.
        let legacy = dir.join("LegacySettings.json");

        let mut problems = Vec::new();
        let settings = load_settings_paths(path.clone(), legacy.clone(), &mut problems, true);
        assert_eq!(settings, Settings::default());
        assert!(
            !path.exists(),
            "the dump must not seed a settings file it only read"
        );
        assert!(problems.is_empty(), "{problems:?}");

        // The old file is imported for the dump but neither rewritten nor
        // retired.
        fs::write(&legacy, r#"{"EnableMouse": false}"#).unwrap();
        let settings = load_settings_paths(path.clone(), legacy.clone(), &mut problems, true);
        assert!(!settings.enable_mouse, "the dump sees the imported value");
        assert!(!path.exists(), "the import is not written back");
        assert!(legacy.exists(), "the old file is not retired");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_old_layout_and_exclusions_import() {
        let dir = std::env::temp_dir().join(format!("snapit-import-layout-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let layout_path = dir.join("layout.json");
        fs::write(
            &layout_path,
            r#"{"Version": "2.0", "Name": "x", "Size": "100,100",
                "LayoutLines": [{"Point": "1,2", "Size": "0,3", "SplitDirection": "Vertical"}]}"#,
        )
        .unwrap();
        let layout = import_layout(&layout_path).expect("layout imports");
        assert_eq!(layout.name, "x");
        assert_eq!(
            layout.layout_lines[0].split_direction,
            SplitDirection::Vertical
        );
        let json = serde_json::to_string(&layout).unwrap();
        assert!(json.contains("\"layout_lines\""));
        assert!(json.contains("\"vertical\""));

        let excluded_path = dir.join("excluded.json");
        fs::write(
            &excluded_path,
            r#"{"Version": "2.0", "Applications": [
                {"Keyword": "chrome", "MatchRule": "Contains", "Mouse": true, "Keyboard": true}
            ]}"#,
        )
        .unwrap();
        let excluded = import_excluded(&excluded_path).expect("exclusions import");
        assert_eq!(excluded.applications[0].match_rule, MatchRule::Contains);
        let json = serde_json::to_string(&excluded).unwrap();
        assert!(json.contains("\"applications\""));
        assert!(json.contains("\"contains\""));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_pre_suite_folder_is_renamed_into_the_suite_tree() {
        let dir = std::env::temp_dir().join(format!("snapit-adopt-rename-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let legacy = dir.join(".devtools").join("snapit");
        let target = dir.join(".warp").join("snapit");
        fs::create_dir_all(&legacy).unwrap();
        fs::write(legacy.join("Settings.json"), "{}").unwrap();

        adopt_legacy_dir(&legacy, &target);

        assert!(target.join("Settings.json").is_file());
        assert!(!legacy.exists(), "the legacy folder moved whole");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_existing_suite_folder_absorbs_the_pre_suite_children() {
        let dir = std::env::temp_dir().join(format!("snapit-adopt-merge-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let legacy = dir.join(".devtools").join("snapit");
        let target = dir.join(".warp").join("snapit");
        fs::create_dir_all(&legacy).unwrap();
        fs::create_dir_all(&target).unwrap();
        // Distinct names on purpose: a pair that differs only by case is one
        // file on Windows and on macOS, so it cannot show a file collision and
        // a kept file at once. The pre-suite-only file moves, the colliding
        // one is dropped in favour of the suite layout, the folder is kept.
        fs::write(legacy.join("pre-suite-only.json"), "old").unwrap();
        fs::write(legacy.join("shared.json"), "old").unwrap();
        fs::write(target.join("shared.json"), "new").unwrap();
        fs::create_dir_all(legacy.join("layouts")).unwrap();
        fs::create_dir_all(target.join("layouts")).unwrap();

        adopt_legacy_dir(&legacy, &target);

        assert_eq!(
            fs::read_to_string(target.join("pre-suite-only.json")).unwrap(),
            "old"
        );
        assert_eq!(
            fs::read_to_string(target.join("shared.json")).unwrap(),
            "new",
            "the suite layout wins"
        );
        assert!(
            !legacy.join("shared.json").exists(),
            "the superseded copy is gone"
        );
        assert!(
            legacy.join("layouts").is_dir(),
            "a folder collision keeps both sides"
        );
        let _ = fs::remove_dir_all(&dir);
    }
}

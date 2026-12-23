//! Desktop widgets as the user placed them, and the sizes each kind comes in.

use serde::{Deserialize, Deserializer, Serialize};
use std::collections::HashSet;

/// Most widgets kept in the settings.
pub const MAX_WIDGETS: usize = 64;
/// Smallest and largest font size, in 96-dpi units.
pub const FONT_RANGE: (f32, f32) = (12.0, 240.0);
/// Most see-through and solid.
pub const OPACITY_RANGE: (f32, f32) = (0.2, 1.0);
/// Largest size or distance from an edge, in 96-dpi units.
const MAX_LENGTH: f32 = 16384.0;
/// Most characters in a font family name.
const MAX_FAMILY: usize = 64;
const WHITE: &str = "#ffffff";

/// What a widget shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WidgetKind {
    Clock,
    Date,
    /// CPU and memory use.
    System,
    /// Download and upload speed.
    Network,
    Battery,
    NowPlaying,
    /// Audio bars.
    Visualizer,
}

impl WidgetKind {
    /// Font size of a new widget. The visualizer has no text; its value is unused.
    pub fn default_font_size(self) -> f32 {
        match self {
            Self::Clock => 150.0,
            Self::Date => 40.0,
            Self::NowPlaying => 28.0,
            Self::System | Self::Network | Self::Battery | Self::Visualizer => 26.0,
        }
    }

    /// Font weight (100 to 900) of a widget that names none: what it had before weights could
    /// be chosen.
    pub fn default_font_weight(self) -> u16 {
        match self {
            Self::Clock => 300,
            _ => 400,
        }
    }

    /// Smallest box (width, height) that holds the widget at `font_size`, in 96-dpi units.
    pub fn min_size(self, font_size: f32) -> (f32, f32) {
        let (w, h) = match self {
            Self::Clock => (2.75, 1.15),
            Self::Date => (12.5, 1.3),
            Self::System => (10.0, 4.2),
            Self::Network => (8.5, 2.6),
            Self::Battery => (8.0, 2.0),
            Self::NowPlaying => (14.0, 3.4),
            Self::Visualizer => return (60.0, 30.0),
        };
        (w * font_size, h * font_size)
    }

    /// Box of a new widget, in 96-dpi units.
    pub fn default_size(self) -> (f32, f32) {
        match self {
            Self::Visualizer => (620.0, 150.0),
            _ => self.min_size(self.default_font_size()),
        }
    }
}

/// Which side of the monitor [`Widget::x`] is measured from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AnchorX {
    #[default]
    Left,
    Center,
    Right,
}

/// Which side of the monitor [`Widget::y`] is measured from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AnchorY {
    #[default]
    Top,
    Center,
    Bottom,
}

/// How a clock widget writes the hour.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum HourFormat {
    /// As Windows is set up for this user.
    #[default]
    #[serde(rename = "system")]
    System,
    #[serde(rename = "12")]
    H12,
    #[serde(rename = "24")]
    H24,
}

impl HourFormat {
    /// `Some(true)` for 24-hour, `Some(false)` for 12-hour, `None` to follow Windows.
    pub fn hour24(self) -> Option<bool> {
        match self {
            Self::System => None,
            Self::H12 => Some(false),
            Self::H24 => Some(true),
        }
    }
}

/// One widget on the desktop. Lengths are in 96-dpi units.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Widget {
    /// Unique and never empty.
    #[serde(default)]
    pub id: String,
    pub kind: WidgetKind,
    /// Monitor id as in [`Settings::screens`](crate::Settings::screens); empty means the main monitor.
    #[serde(default)]
    pub monitor: String,
    #[serde(default = "yes")]
    pub enabled: bool,
    #[serde(default, deserialize_with = "crate::or_default")]
    pub anchor_x: AnchorX,
    #[serde(default, deserialize_with = "crate::or_default")]
    pub anchor_y: AnchorY,
    /// Distance from the anchored edge; from the centre, the signed offset of the widget's centre.
    #[serde(default = "unset", deserialize_with = "number")]
    pub x: f32,
    #[serde(default = "unset", deserialize_with = "number")]
    pub y: f32,
    #[serde(default = "unset", deserialize_with = "number")]
    pub width: f32,
    #[serde(default = "unset", deserialize_with = "number")]
    pub height: f32,
    /// Unused by the visualizer.
    #[serde(default = "unset", deserialize_with = "number")]
    pub font_size: f32,
    /// A font family installed on the PC; empty means the app's own. A missing one is kept and
    /// drawn with the app's own.
    #[serde(default, deserialize_with = "crate::or_default")]
    pub font_family: String,
    /// 100 (thin) to 900 (black) in hundreds; 0 means [`WidgetKind::default_font_weight`].
    #[serde(default, deserialize_with = "weight")]
    pub font_weight: u16,
    /// 12-hour or 24-hour time; only a clock uses it.
    #[serde(default, deserialize_with = "crate::or_default")]
    pub hour_format: HourFormat,
    /// `#rrggbb`, lower case.
    #[serde(default)]
    pub color: String,
    #[serde(default = "unset", deserialize_with = "number")]
    pub opacity: f32,
}

impl Widget {
    /// Clamp numbers and replace NaN, infinity and bad colours with defaults.
    fn tidy(&mut self) {
        let fix = |v: &mut f32, min: f32, max: f32, default: f32| {
            *v = if v.is_finite() { v.clamp(min, max) } else { default };
        };
        fix(&mut self.x, -MAX_LENGTH, MAX_LENGTH, 0.0);
        fix(&mut self.y, -MAX_LENGTH, MAX_LENGTH, 0.0);
        fix(&mut self.opacity, OPACITY_RANGE.0, OPACITY_RANGE.1, 1.0);
        fix(&mut self.font_size, FONT_RANGE.0, FONT_RANGE.1, self.kind.default_font_size());
        let min = self.kind.min_size(self.font_size);
        let default = match self.kind {
            WidgetKind::Visualizer => self.kind.default_size(),
            _ => min,
        };
        fix(&mut self.width, min.0, MAX_LENGTH, default.0);
        fix(&mut self.height, min.1, MAX_LENGTH, default.1);
        let family: String = self.font_family.chars().filter(|c| !c.is_control()).collect();
        self.font_family = family.trim().chars().take(MAX_FAMILY).collect::<String>().trim_end().into();
        self.font_weight = tidy_weight(self.font_weight.into());
        self.color = self.color.trim().to_lowercase();
        let hex = self.color.strip_prefix('#').unwrap_or_default();
        if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            self.color = WHITE.into();
        }
    }
}

/// An id (`w1`, `w2`, ...) that is not in `taken`.
pub fn fresh_widget_id<'a>(taken: impl IntoIterator<Item = &'a str>) -> String {
    let taken: HashSet<&str> = taken.into_iter().collect();
    let mut n = 1;
    while taken.contains(format!("w{n}").as_str()) {
        n += 1;
    }
    format!("w{n}")
}

/// Cap the list, tidy each widget and make the ids unique; the first user of an id keeps it.
pub(crate) fn tidy_list(list: &mut Vec<Widget>) {
    list.truncate(MAX_WIDGETS);
    let mut seen = HashSet::new();
    for w in list.iter_mut() {
        w.tidy();
        w.id = w.id.trim().to_string();
        if !seen.insert(w.id.clone()) {
            w.id.clear();
        }
    }
    for i in 0..list.len() {
        if list[i].id.is_empty() {
            list[i].id = fresh_widget_id(list.iter().map(|w| w.id.as_str()));
        }
    }
}

/// Reads the list entry by entry, dropping the ones that make no sense.
pub(crate) fn list_de<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<Widget>, D::Error> {
    let mut list = match serde_json::Value::deserialize(d)? {
        serde_json::Value::Array(entries) => {
            entries.into_iter().filter_map(|e| Widget::deserialize(e).ok()).collect()
        }
        _ => Vec::new(),
    };
    tidy_list(&mut list);
    Ok(list)
}

fn yes() -> bool {
    true
}

/// Stands for "use the default" until [`Widget::tidy`].
fn unset() -> f32 {
    f32::NAN
}

/// A number, or `null`, which is how JSON writers (ours and JavaScript's) spell NaN and infinity.
fn number<'de, D: Deserializer<'de>>(d: D) -> Result<f32, D::Error> {
    Ok(Option::<f32>::deserialize(d)?.unwrap_or_else(unset))
}

/// 0 (the kind's own) or the nearest hundred from 100 to 900.
fn tidy_weight(v: f64) -> u16 {
    if v.is_finite() && v > 0.0 { ((v / 100.0).round() * 100.0).clamp(100.0, 900.0) as u16 } else { 0 }
}

/// A weight; anything that is not a number means the kind's own.
fn weight<'de, D: Deserializer<'de>>(d: D) -> Result<u16, D::Error> {
    Ok(tidy_weight(crate::or_default::<_, Option<f64>>(d)?.unwrap_or(0.0)))
}

//! Colours for the manager page, derived from the Windows accent colour.

use serde::{Deserialize, Serialize};
use windows::Win32::Graphics::Dwm::DwmGetColorizationColor;
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows_core::{BOOL, w};

/// An sRGB colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rgb(pub u8, pub u8, pub u8);

impl Rgb {
    pub fn hex(self) -> String {
        format!("#{:02x}{:02x}{:02x}", self.0, self.1, self.2)
    }

    pub fn from_hex(text: &str) -> Option<Rgb> {
        let d = text.trim().strip_prefix('#')?;
        if d.len() != 6 {
            return None;
        }
        let c = |i: usize| u8::from_str_radix(d.get(i..i + 2)?, 16).ok();
        Some(Rgb(c(0)?, c(2)?, c(4)?))
    }

    /// WCAG relative luminance.
    pub fn luminance(self) -> f64 {
        let lin = |c: u8| {
            let c = f64::from(c) / 255.0;
            if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * lin(self.0) + 0.7152 * lin(self.1) + 0.0722 * lin(self.2)
    }

    /// `t` = 0 keeps `self`, 1 gives `other`.
    pub fn mix(self, other: Rgb, t: f64) -> Rgb {
        let m = |a: u8, b: u8| (f64::from(a) + (f64::from(b) - f64::from(a)) * t).round() as u8;
        Rgb(m(self.0, other.0), m(self.1, other.1), m(self.2, other.2))
    }
}

/// WCAG contrast ratio (1–21).
pub fn contrast(a: Rgb, b: Rgb) -> f64 {
    let (la, lb) = (a.luminance(), b.luminance());
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

const WHITE: Rgb = Rgb(255, 255, 255);
const BLACK: Rgb = Rgb(0, 0, 0);
/// Used when Windows gives us no accent.
pub const FALLBACK_ACCENT: Rgb = Rgb(0x2b, 0x6c, 0xd6);

/// CSS colours for one mode. All values are `#rrggbb` except `accent_soft` (`rgba(…)`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Palette {
    pub bg: String,
    pub surface: String,
    pub raised: String,
    pub border: String,
    pub text: String,
    pub muted: String,
    /// Readable as text on every background above, and usable as a fill.
    pub accent: String,
    pub accent_hover: String,
    /// Text on an `accent` or `accent_hover` fill.
    pub on_accent: String,
    pub accent_soft: String,
}

/// Both palettes plus which one Windows prefers for apps.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Theme {
    pub prefers_dark: bool,
    /// The raw Windows accent.
    pub accent: String,
    pub light: Palette,
    pub dark: Palette,
}

impl Theme {
    pub fn derive(accent: Rgb, prefers_dark: bool) -> Theme {
        Theme {
            prefers_dark,
            accent: accent.hex(),
            light: derive_palette(accent, false),
            dark: derive_palette(accent, true),
        }
    }

    /// From the current Windows settings.
    pub fn current() -> Theme {
        Theme::derive(system_accent().unwrap_or(FALLBACK_ACCENT), system_prefers_dark())
    }
}

/// Builds a palette whose text, muted text and accent text all reach 4.5:1 on every background.
pub fn derive_palette(accent: Rgb, dark: bool) -> Palette {
    // Neutrals get a faint accent tint so the window feels of a piece with the system.
    let tint = |base: Rgb, t: f64| base.mix(accent, t);
    let (bg, surface, raised, border, text, muted, toward, hover_step) = if dark {
        (
            tint(Rgb(0x11, 0x12, 0x15), 0.04),
            tint(Rgb(0x19, 0x1a, 0x1e), 0.04),
            tint(Rgb(0x23, 0x25, 0x2a), 0.05),
            tint(Rgb(0x36, 0x38, 0x40), 0.06),
            Rgb(0xf1, 0xf2, 0xf4),
            Rgb(0xa8, 0xac, 0xb5),
            WHITE,
            0.18,
        )
    } else {
        (
            tint(Rgb(0xf4, 0xf5, 0xf7), 0.03),
            WHITE,
            tint(Rgb(0xec, 0xee, 0xf1), 0.03),
            tint(Rgb(0xd5, 0xd8, 0xde), 0.04),
            Rgb(0x15, 0x17, 0x1b),
            Rgb(0x55, 0x5b, 0x65),
            BLACK,
            0.18,
        )
    };
    let backgrounds = [bg, surface, raised];
    let worst = |c: Rgb| backgrounds.iter().map(|b| contrast(c, *b)).fold(f64::MAX, f64::min);
    // Push the accent toward white (dark) or black (light) until it reads on every background.
    let mut fixed = accent;
    let mut t = 0.0f64;
    while worst(fixed) < 4.6 && t < 1.0 {
        t += 0.04;
        fixed = accent.mix(toward, t.min(1.0));
    }
    let hover = fixed.mix(toward, hover_step);
    // The better of black/white always reaches ~4.58:1; a hover moving away from it only helps.
    let on_accent = if contrast(fixed, WHITE) >= contrast(fixed, BLACK) { WHITE } else { BLACK };
    Palette {
        bg: bg.hex(),
        surface: surface.hex(),
        raised: raised.hex(),
        border: border.hex(),
        text: text.hex(),
        muted: muted.hex(),
        accent: fixed.hex(),
        accent_hover: hover.hex(),
        on_accent: on_accent.hex(),
        accent_soft: format!("rgba({}, {}, {}, {})", fixed.0, fixed.1, fixed.2, if dark { 0.18 } else { 0.14 }),
    }
}

fn read_dword(key: windows_core::PCWSTR, value: windows_core::PCWSTR) -> Option<u32> {
    let mut data = 0u32;
    let mut size = 4u32;
    // SAFETY: data/size point at a live u32 and its byte size; the key/value names are static.
    let r = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key,
            value,
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut data).cast()),
            Some(&mut size),
        )
    };
    r.is_ok().then_some(data)
}

/// The Windows accent colour, if any.
pub fn system_accent() -> Option<Rgb> {
    // Stored as 0xAABBGGRR.
    if let Some(abgr) = read_dword(w!(r"Software\Microsoft\Windows\DWM"), w!("AccentColor")) {
        return Some(Rgb(abgr as u8, (abgr >> 8) as u8, (abgr >> 16) as u8));
    }
    let mut argb = 0u32;
    let mut opaque = BOOL(0);
    // SAFETY: two valid out pointers.
    unsafe { DwmGetColorizationColor(&mut argb, &mut opaque) }.ok()?;
    Some(Rgb((argb >> 16) as u8, (argb >> 8) as u8, argb as u8))
}

/// True when Windows asks apps to use dark mode.
pub fn system_prefers_dark() -> bool {
    read_dword(
        w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"),
        w!("AppsUseLightTheme"),
    ) == Some(0)
}

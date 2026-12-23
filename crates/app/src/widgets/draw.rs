//! Paints one widget with Direct2D and DirectWrite, laid out like the manager's preview.

use windows::Win32::Graphics::Direct2D::Common::{D2D_RECT_F, D2D1_COLOR_F, D2D1_COMPOSITE_MODE_SOURCE_OVER};
use windows::Win32::Graphics::Direct2D::{
    CLSID_D2D1Shadow, D2D1_DRAW_TEXT_OPTIONS_NONE, D2D1_ELLIPSE, D2D1_INTERPOLATION_MODE_LINEAR, D2D1_LAYER_PARAMETERS1,
    D2D1_PROPERTY_TYPE_FLOAT, D2D1_PROPERTY_TYPE_VECTOR4, D2D1_ROUNDED_RECT, D2D1_SHADOW_PROP_BLUR_STANDARD_DEVIATION,
    D2D1_SHADOW_PROP_COLOR, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE, ID2D1CommandList, ID2D1DeviceContext, ID2D1Image, ID2D1Layer,
    ID2D1SolidColorBrush,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_FEATURE, DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES, DWRITE_FONT_STRETCH_NORMAL,
    DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT, DWRITE_LINE_SPACING_METHOD_UNIFORM, DWRITE_TEXT_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_TEXT_METRICS, DWRITE_TEXT_RANGE, DWRITE_TRIMMING,
    DWRITE_TRIMMING_GRANULARITY_CHARACTER, DWRITE_WORD_WRAPPING_NO_WRAP, DWriteCreateFactory, IDWriteFactory,
    IDWriteFontCollection, IDWriteTextLayout, IDWriteTextLayout1, IDWriteTypography,
};
use windows::core::{BOOL, HSTRING, Interface, Result, w};
use wf_widgets::{AnchorX, BAR_STEPS, Content, Rect};

use crate::gpu::{Gpu, Overlay};

/// Line height, and where the baseline sits in it, in font sizes.
const LINE: f32 = 1.15;
const BASELINE: f32 = 0.99;
/// Thickness of the thin bars, in font sizes.
const TRACK: f32 = 0.16;
/// Least room between a label and its value, in font sizes.
const ROW_GAP: f32 = 0.4;
/// Weight of the text around widgets while arranging.
const REGULAR: u16 = 400;

/// Everything about a widget's looks but its content and size.
#[derive(Clone, Debug, PartialEq)]
pub struct Look {
    /// Font size in pixels.
    pub px: f32,
    /// dpi / 96.
    pub scale: f32,
    /// Text sits on the side the widget is anchored to.
    pub align: AnchorX,
    /// Font family; empty, or one this PC doesn't have, means the app's own.
    pub family: String,
    /// Font weight, 100 to 900, and that of a title.
    pub weight: u16,
    pub title_weight: u16,
    /// `0xRRGGBB`.
    pub rgb: u32,
    pub opacity: f32,
}

/// Room around a widget's box for its halo, in pixels.
pub fn pad(scale: f32) -> i32 {
    (42.0 * scale).ceil() as i32
}

/// The halo: blurred copies as (blur radius, offset down, opacity).
const HALO: [(f32, f32, f32); 4] = [(28.0, 0.0, 0.35), (10.0, 0.0, 0.6), (4.0, 0.0, 0.6), (2.0, 1.0, 0.65)];
const HALO_BARS: [(f32, f32, f32); 1] = [(6.0, 0.0, 0.3)];

/// Dark behind light colours and light behind dark ones, so text reads on any wallpaper.
fn halo_shade(rgb: u32) -> f32 {
    let [_, r, g, b] = rgb.to_be_bytes().map(f32::from);
    if 0.3 * r + 0.59 * g + 0.11 * b > 128.0 { 0.0 } else { 1.0 }
}

/// What a line of text does when it is wider than its box.
#[derive(Clone, Copy, PartialEq)]
enum TooWide {
    Shrink,
    CutOff,
}

/// Text and bar drawing on a recording Direct2D context.
struct Canvas<'a> {
    pen: &'a Pen,
    d2d: &'a ID2D1DeviceContext,
    brush: ID2D1SolidColorBrush,
    /// Where text starts, and the room it has.
    left: f32,
    width: f32,
    family: HSTRING,
    weight: u16,
    /// Letters a little closer together: the clock's big digits.
    tight: bool,
}

pub struct Pen {
    dwrite: IDWriteFactory,
    fonts: Option<IDWriteFontCollection>,
    /// The font of widgets that name none.
    family: HSTRING,
    /// Digits of one width, so changing numbers don't jiggle.
    figures: IDWriteTypography,
}

impl Pen {
    pub fn new() -> Result<Self> {
        // SAFETY: DirectWrite setup; every out-pointer is a local that outlives its call.
        unsafe {
            let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let mut fonts = None;
            dwrite.GetSystemFontCollection(&mut fonts, false)?;
            let figures = dwrite.CreateTypography()?;
            figures.AddFontFeature(DWRITE_FONT_FEATURE { nameTag: DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES, parameter: 1 })?;
            let mut pen = Self { dwrite, fonts, family: "Segoe UI".into(), figures };
            // Windows 10 only has the older Segoe UI.
            pen.family = pen.family("Segoe UI Variable Display");
            Ok(pen)
        }
    }

    /// `wanted` when this PC has that font family, else the font of widgets that name none.
    fn family(&self, wanted: &str) -> HSTRING {
        let wanted = HSTRING::from(wanted);
        let (mut index, mut found) = (0, BOOL(0));
        if let Some(fonts) = self.fonts.as_ref().filter(|_| !wanted.is_empty()) {
            // SAFETY: looks a name up in the system's fonts; the out-pointers are locals.
            let _ = unsafe { fonts.FindFamilyName(&wanted, &mut index, &mut found) };
        }
        if found.as_bool() { wanted } else { self.family.clone() }
    }

    /// Draws `content` into `overlay`, whose widget box is `size` with [`pad`] around it.
    pub fn draw(&self, gpu: &Gpu, overlay: &Overlay, size: (f32, f32), look: &Look, content: &Content) -> Result<()> {
        let picture = self.record(gpu, size, look, content)?;
        let halo: &[_] = if matches!(content, Content::Visualizer { .. }) { &HALO_BARS } else { &HALO };
        let mut result = Ok(());
        gpu.draw_overlay(overlay, |d2d| result = compose(d2d, &picture, halo, look))?;
        result
    }

    pub fn brush(&self, d2d: &ID2D1DeviceContext, rgb: u32) -> Result<ID2D1SolidColorBrush> {
        let [_, r, g, b] = rgb.to_be_bytes().map(|c| f32::from(c) / 255.0);
        // SAFETY: creates a brush on our own context.
        unsafe { d2d.CreateSolidColorBrush(&D2D1_COLOR_F { r, g, b, a: 1.0 }, None) }
    }

    /// A line of text in the middle of `r`, for what is drawn around widgets while arranging.
    pub fn label(&self, d2d: &ID2D1DeviceContext, text: &str, r: Rect, px: f32, align: AnchorX, rgb: u32) -> Result<()> {
        let (family, brush) = (self.family.clone(), self.brush(d2d, rgb)?);
        let canvas = Canvas { pen: self, d2d, brush, left: r.x as f32, width: r.width as f32, family, weight: REGULAR, tight: false };
        let top = r.y as f32 + (r.height as f32 - LINE * px) / 2.0;
        canvas.text(text, top, px, REGULAR, align, TooWide::Shrink)
    }

    /// The widget without its halo, as drawing commands.
    pub fn record(&self, gpu: &Gpu, (width, height): (f32, f32), look: &Look, content: &Content) -> Result<ID2D1CommandList> {
        let d2d = gpu.d2d();
        // SAFETY: records into our own command list; the target is unbound before returning.
        unsafe {
            let list = d2d.CreateCommandList()?;
            let brush = self.brush(d2d, look.rgb)?;
            d2d.SetTarget(&list);
            d2d.BeginDraw();
            // ClearType needs an opaque background.
            d2d.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let (family, tight) = (self.family(&look.family), matches!(content, Content::Clock { .. }));
            let painted = Canvas { pen: self, d2d, brush, left: 0.0, width, family, weight: look.weight, tight }.paint(content, height, look);
            let ended = d2d.EndDraw(None, None);
            d2d.SetTarget(None::<&ID2D1Image>);
            painted.and(ended)?;
            list.Close()?;
            Ok(list)
        }
    }
}

/// `picture` over its halo, moved in from the edge of the surface by [`pad`].
fn compose(d2d: &ID2D1DeviceContext, picture: &ID2D1CommandList, halo: &[(f32, f32, f32)], look: &Look) -> Result<()> {
    let pad = pad(look.scale) as f32;
    let shade = halo_shade(look.rgb);
    let everything = D2D_RECT_F { left: f32::MIN, top: f32::MIN, right: f32::MAX, bottom: f32::MAX };
    // SAFETY: Direct2D drawing between BeginDraw and EndDraw (see `Gpu::draw_overlay`).
    unsafe {
        let mut layer = D2D1_LAYER_PARAMETERS1 { contentBounds: everything, opacity: look.opacity, ..Default::default() };
        (layer.maskTransform.M11, layer.maskTransform.M22) = (1.0, 1.0);
        d2d.PushLayer(&layer, None::<&ID2D1Layer>);
        let draw = |image: &ID2D1Image, down: f32| {
            let mut at = D2D1_ELLIPSE::default().point; // names the point type, which `windows` doesn't export
            (at.X, at.Y) = (pad, pad + down);
            d2d.DrawImage(image, Some(&at), None, D2D1_INTERPOLATION_MODE_LINEAR, D2D1_COMPOSITE_MODE_SOURCE_OVER);
        };
        let shadows = || -> Result<()> {
            for &(blur, down, opacity) in halo {
                let shadow = d2d.CreateEffect(&CLSID_D2D1Shadow)?;
                shadow.SetInput(0, picture, true);
                let sigma = (blur / 2.0 * look.scale).to_ne_bytes();
                shadow.SetValue(D2D1_SHADOW_PROP_BLUR_STANDARD_DEVIATION.0 as u32, D2D1_PROPERTY_TYPE_FLOAT, &sigma)?;
                let color = [shade, shade, shade, opacity].map(f32::to_ne_bytes);
                shadow.SetValue(D2D1_SHADOW_PROP_COLOR.0 as u32, D2D1_PROPERTY_TYPE_VECTOR4, color.as_flattened())?;
                draw(&shadow.GetOutput()?, down * look.scale);
            }
            Ok(())
        };
        let result = shadows();
        draw(&picture.cast()?, 0.0);
        d2d.PopLayer();
        result
    }
}

impl Canvas<'_> {
    fn paint(&self, content: &Content, height: f32, look: &Look) -> Result<()> {
        let (px, align, weight) = (look.px, look.align, look.weight);
        let line = LINE * px;
        // Content sits in the middle of the box.
        let top = |total: f32| (height - total) / 2.0;
        let quiet = |text: &str| {
            self.fade(0.7);
            self.text(text, top(line), px, weight, align, TooWide::Shrink)
        };
        match content {
            Content::Clock { text } | Content::Date { text } => self.text(text, top(line), px, weight, align, TooWide::Shrink),
            Content::System { cpu_pct, mem_pct } => {
                let (to_bar, to_next) = (line + 0.18 * px, (TRACK + 0.42) * px);
                let y = top(2.0 * to_bar + to_next + TRACK * px);
                self.row("CPU", &format!("{cpu_pct}%"), y, px)?;
                self.bar(*cpu_pct, y + to_bar, px);
                let y = y + to_bar + to_next;
                self.row("Memory", &format!("{mem_pct}%"), y, px)?;
                self.bar(*mem_pct, y + to_bar, px);
                Ok(())
            }
            Content::Network { down, up } => {
                self.row("Down", down, top(2.0 * line), px)?;
                self.row("Up", up, top(2.0 * line) + line, px)
            }
            Content::Battery { pct, charging } => {
                let y = top(line + (0.18 + TRACK) * px);
                self.row(if *charging { "Charging" } else { "Battery" }, &format!("{pct}%"), y, px)?;
                self.bar(*pct, y + line + 0.18 * px, px);
                Ok(())
            }
            Content::NoBattery => quiet("No battery"),
            Content::NothingPlaying => quiet("Nothing playing"),
            Content::NowPlaying { title, artist, progress } => {
                let y = top(line * 1.8 + (0.5 + TRACK) * px);
                self.text(title, y, px, look.title_weight, align, TooWide::CutOff)?;
                self.fade(0.85);
                self.text(artist, y + line, 0.8 * px, weight, align, TooWide::CutOff)?;
                self.bar(*progress, y + line * 1.8 + 0.5 * px, px);
                Ok(())
            }
            Content::Visualizer { bars } => {
                let gap = 0.006 * self.width;
                let wide = (self.width + gap) / bars.len().max(1) as f32 - gap;
                for (i, &bar) in bars.iter().enumerate() {
                    let tall = (f32::from(bar) / f32::from(BAR_STEPS) * height).max(4.0 * look.scale);
                    let left = i as f32 * (wide + gap);
                    self.block(left, height - tall, wide, tall, 3.0 * look.scale);
                }
                Ok(())
            }
        }
    }

    fn fade(&self, opacity: f32) {
        // SAFETY: a property of our own brush.
        unsafe { self.brush.SetOpacity(opacity) }
    }

    fn block(&self, left: f32, top: f32, width: f32, height: f32, radius: f32) {
        let rect = D2D_RECT_F { left, top, right: left + width, bottom: top + height };
        // SAFETY: Direct2D drawing between BeginDraw and EndDraw (see `Pen::record`).
        unsafe { self.d2d.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect, radiusX: radius, radiusY: radius }, &self.brush) }
    }

    /// A thin bar across the widget, filled to `pct`.
    fn bar(&self, pct: u8, top: f32, px: f32) {
        let height = TRACK * px;
        self.fade(0.3);
        self.block(0.0, top, self.width, height, height / 2.0);
        self.fade(1.0);
        self.block(0.0, top, self.width * f32::from(pct) / 100.0, height, height / 2.0);
    }

    /// A label on the left and its value on the right, both smaller when they would touch.
    fn row(&self, label: &str, value: &str, top: f32, px: f32) -> Result<()> {
        let width = |text: &str| -> Result<f32> {
            let wide: Vec<u16> = text.encode_utf16().collect();
            Ok(self.lay_out(&wide, px, self.weight, AnchorX::Left, TooWide::Shrink)?.1)
        };
        let smaller = fitting(px, width(label)? + width(value)? + ROW_GAP * px, self.width);
        let top = top + LINE * (px - smaller) / 2.0;
        self.text(label, top, smaller, self.weight, AnchorX::Left, TooWide::Shrink)?;
        self.text(value, top, smaller, self.weight, AnchorX::Right, TooWide::Shrink)
    }

    /// One line of text across the widget.
    fn text(&self, text: &str, top: f32, px: f32, weight: u16, align: AnchorX, too_wide: TooWide) -> Result<()> {
        let wide: Vec<u16> = text.encode_utf16().collect();
        let (mut layout, width) = self.lay_out(&wide, px, weight, align, too_wide)?;
        let mut at = D2D1_ELLIPSE::default().point;
        (at.X, at.Y) = (self.left, top);
        let smaller = fitting(px, width, self.width);
        if too_wide == TooWide::Shrink && smaller < px {
            layout = self.lay_out(&wide, smaller, weight, align, too_wide)?.0;
            at.Y += LINE * (px - smaller) / 2.0;
        }
        // SAFETY: Direct2D drawing between BeginDraw and EndDraw (see `Pen::record`).
        unsafe { self.d2d.DrawTextLayout(at, &layout, &self.brush, D2D1_DRAW_TEXT_OPTIONS_NONE) };
        Ok(())
    }

    /// `text` on one line, and how wide it is when nothing is cut off.
    fn lay_out(&self, text: &[u16], px: f32, weight: u16, align: AnchorX, too_wide: TooWide) -> Result<(IDWriteTextLayout, f32)> {
        let dwrite = &self.pen.dwrite;
        let all = DWRITE_TEXT_RANGE { startPosition: 0, length: text.len() as u32 };
        let weight = DWRITE_FONT_WEIGHT(weight.into());
        let mut size = DWRITE_TEXT_METRICS::default();
        // SAFETY: DirectWrite calls on objects made here; the family name outlives them.
        unsafe {
            let format =
                dwrite.CreateTextFormat(&self.family, None, weight, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, px, w!(""))?;
            format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
            format.SetLineSpacing(DWRITE_LINE_SPACING_METHOD_UNIFORM, LINE * px, BASELINE * px)?;
            format.SetTextAlignment(match align {
                AnchorX::Left => DWRITE_TEXT_ALIGNMENT_LEADING,
                AnchorX::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
                AnchorX::Right => DWRITE_TEXT_ALIGNMENT_TRAILING,
            })?;
            if too_wide == TooWide::CutOff {
                let cut = DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, ..Default::default() };
                format.SetTrimming(&cut, &dwrite.CreateEllipsisTrimmingSign(&format)?)?;
            }
            let layout = dwrite.CreateTextLayout(text, &format, self.width, LINE * px)?;
            layout.SetTypography(&self.pen.figures, all)?;
            if self.tight {
                layout.cast::<IDWriteTextLayout1>()?.SetCharacterSpacing(0.0, -0.02 * px, 0.0, all)?;
            }
            layout.GetMetrics(&mut size)?;
            Ok((layout, size.widthIncludingTrailingWhitespace))
        }
    }
}

/// The font size at which a line that is `wide` at `px` fits in `room`.
fn fitting(px: f32, wide: f32, room: f32) -> f32 {
    if wide > room { px * room / wide } else { px }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_halo_is_the_opposite_shade() {
        assert_eq!([0xff_ffff, 0xff_e066, 0x00_ff00].map(halo_shade), [0.0; 3]);
        assert_eq!([0x00_0000, 0x00_00ff, 0x40_2010].map(halo_shade), [1.0; 3]);
    }
}

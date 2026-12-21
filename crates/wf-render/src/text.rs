//! Text layers: DirectWrite layout drawn by Direct2D into a CPU (WIC) bitmap, then uploaded.
//! Fonts shipped with a wallpaper are loaded from bytes into a private collection.

use crate::{RenderError, Rgba};
use std::collections::HashMap;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::core::{HSTRING, Interface, w};

/// Everything that decides how a text layer's texture looks.
#[derive(Clone, Debug, PartialEq)]
pub struct TextStyle {
    pub text: String,
    /// A system family name, or the key of a font added with [`TextRenderer::add_font`].
    pub font: String,
    /// Font size in pixels.
    pub size: f32,
    /// `left`, `center`, `right`.
    pub h_align: String,
    /// `top`, `center`, `bottom`.
    pub v_align: String,
    pub padding: [f32; 2],
    /// Minimum text area, padding excluded; it grows to fit longer text. `None` fits the text.
    pub box_size: Option<[f32; 2]>,
    /// Wrap width; `None` keeps each line whole.
    pub max_width: Option<f32>,
    pub max_rows: Option<u32>,
    pub ellipsis: bool,
    pub color: [f32; 3],
    pub background: Option<[f32; 3]>,
}

impl Default for TextStyle {
    fn default() -> Self {
        TextStyle {
            text: String::new(),
            font: "Segoe UI".into(),
            size: 32.0,
            h_align: "center".into(),
            v_align: "center".into(),
            padding: [0.0; 2],
            box_size: None,
            max_width: None,
            max_rows: None,
            ellipsis: false,
            color: [1.0; 3],
            background: None,
        }
    }
}

pub struct TextRenderer {
    dwrite: IDWriteFactory5,
    d2d: ID2D1Factory,
    wic: IWICImagingFactory,
    loader: IDWriteInMemoryFontFileLoader,
    /// key → (family name, private collection)
    fonts: HashMap<String, (String, IDWriteFontCollection1)>,
}

const MAX_SIDE: f32 = 4096.0;

fn err(e: windows_core::Error) -> RenderError {
    RenderError::Text(e.to_string())
}

/// `systemfont_arial` style names to family names.
pub fn system_family(name: &str) -> Option<String> {
    let rest = name.strip_prefix("systemfont_")?;
    Some(match rest.to_ascii_lowercase().as_str() {
        "segoe" | "segoeui" => "Segoe UI".into(),
        "arial" => "Arial".into(),
        "timesnewroman" | "times" => "Times New Roman".into(),
        "couriernew" | "courier" => "Courier New".into(),
        "consolas" => "Consolas".into(),
        "verdana" => "Verdana".into(),
        "tahoma" => "Tahoma".into(),
        "georgia" => "Georgia".into(),
        "impact" => "Impact".into(),
        "comicsans" | "comicsansms" => "Comic Sans MS".into(),
        "trebuchet" | "trebuchetms" => "Trebuchet MS".into(),
        other => other.to_owned(),
    })
}

impl TextRenderer {
    pub fn new() -> Result<TextRenderer, RenderError> {
        crate::image::com_init();
        // SAFETY: factory creation with valid enums; COM is initialised above for WIC.
        unsafe {
            let dwrite: IDWriteFactory5 = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED).map_err(err)?;
            let d2d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None).map_err(err)?;
            let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).map_err(err)?;
            let loader = dwrite.CreateInMemoryFontFileLoader().map_err(err)?;
            dwrite.RegisterFontFileLoader(&loader).map_err(err)?;
            Ok(TextRenderer { dwrite, d2d, wic, loader, fonts: HashMap::new() })
        }
    }

    /// Loads a TTF/OTF from bytes under `key`; returns its family name.
    pub fn add_font(&mut self, key: &str, bytes: &[u8]) -> Result<String, RenderError> {
        if let Some((family, _)) = self.fonts.get(key) {
            return Ok(family.clone());
        }
        // SAFETY: the loader copies `bytes` (no owner object); every call uses live objects.
        unsafe {
            let file = self.loader.CreateInMemoryFontFileReference(&self.dwrite, bytes.as_ptr().cast(), bytes.len() as u32, None).map_err(err)?;
            let builder: IDWriteFontSetBuilder1 = self.dwrite.CreateFontSetBuilder().map_err(err)?.cast().map_err(err)?;
            builder.AddFontFile(&file).map_err(err)?;
            let set = builder.CreateFontSet().map_err(err)?;
            let coll = self.dwrite.CreateFontCollectionFromFontSet(&set).map_err(err)?;
            if coll.GetFontFamilyCount() == 0 {
                return Err(RenderError::Text(format!("{key}: no usable font")));
            }
            let names = coll.GetFontFamily(0).map_err(err)?.GetFamilyNames().map_err(err)?;
            let len = names.GetStringLength(0).map_err(err)?;
            let mut buf = vec![0u16; len as usize + 1];
            names.GetString(0, &mut buf).map_err(err)?;
            let family = String::from_utf16_lossy(&buf[..len as usize]);
            self.fonts.insert(key.to_owned(), (family.clone(), coll));
            Ok(family)
        }
    }

    fn format(&self, style: &TextStyle) -> Result<IDWriteTextFormat, RenderError> {
        let (family, coll) = match self.fonts.get(&style.font) {
            Some((f, c)) => (f.clone(), Some(c.clone())),
            None => (style.font.clone(), None),
        };
        let size = style.size.clamp(1.0, 1000.0);
        // SAFETY: strings outlive the calls; the collection (if any) is live.
        unsafe {
            let coll: Option<IDWriteFontCollection> = coll.map(|c| c.cast()).transpose().map_err(err)?;
            let f = self
                .dwrite
                .CreateTextFormat(&HSTRING::from(family), coll.as_ref(), DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, size, w!("en-us"))
                .map_err(err)?;
            f.SetTextAlignment(match style.h_align.as_str() {
                "left" => DWRITE_TEXT_ALIGNMENT_LEADING,
                "right" => DWRITE_TEXT_ALIGNMENT_TRAILING,
                _ => DWRITE_TEXT_ALIGNMENT_CENTER,
            })
            .map_err(err)?;
            f.SetParagraphAlignment(match style.v_align.as_str() {
                "top" => DWRITE_PARAGRAPH_ALIGNMENT_NEAR,
                "bottom" => DWRITE_PARAGRAPH_ALIGNMENT_FAR,
                _ => DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            })
            .map_err(err)?;
            f.SetWordWrapping(if style.max_width.is_some() { DWRITE_WORD_WRAPPING_WRAP } else { DWRITE_WORD_WRAPPING_NO_WRAP }).map_err(err)?;
            if style.ellipsis {
                let sign = self.dwrite.CreateEllipsisTrimmingSign(&f).map_err(err)?;
                let t = DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, delimiter: 0, delimiterCount: 0 };
                f.SetTrimming(&t, &sign).map_err(err)?;
            }
            Ok(f)
        }
    }

    /// Draws `style.text` into a new straight-alpha RGBA image.
    pub fn render(&self, style: &TextStyle) -> Result<Rgba, RenderError> {
        let format = self.format(style)?;
        let wide: Vec<u16> = style.text.encode_utf16().collect();
        let [px, py] = style.padding.map(|p| p.max(0.0));
        let line = style.size.max(1.0) * 1.25;
        // SAFETY: every call uses live DirectWrite/Direct2D/WIC objects created here; the pixel
        // buffer is width*height*4 bytes as CopyPixels requires.
        unsafe {
            let max_w = style.max_width.unwrap_or(MAX_SIDE).clamp(1.0, MAX_SIDE);
            let max_h = style.max_rows.map_or(MAX_SIDE, |r| r.max(1) as f32 * line).min(MAX_SIDE);
            let layout = self.dwrite.CreateTextLayout(&wide, &format, max_w, max_h).map_err(err)?;
            let mut m = DWRITE_TEXT_METRICS::default();
            layout.GetMetrics(&mut m).map_err(err)?;
            let [tw, th] = [m.width.min(max_w), m.height.min(max_h)];
            let [bw, bh] = match style.box_size {
                Some([w, h]) if w > 0.0 && h > 0.0 => [w.max(tw) + 2.0 * px, h.max(th) + 2.0 * py],
                _ => [tw + 2.0 * px, th + 2.0 * py],
            };
            let (w, h) = (bw.ceil().clamp(1.0, MAX_SIDE) as u32, bh.ceil().clamp(1.0, MAX_SIDE) as u32);

            let bitmap = self.wic.CreateBitmap(w, h, &GUID_WICPixelFormat32bppPBGRA, WICBitmapCacheOnLoad).map_err(err)?;
            let props = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
                pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
                dpiX: 96.0,
                dpiY: 96.0,
                ..Default::default()
            };
            let rt = self.d2d.CreateWicBitmapRenderTarget(&bitmap, &props).map_err(err)?;
            rt.BeginDraw();
            let bg = style.background.map_or(D2D1_COLOR_F::default(), |c| D2D1_COLOR_F { r: c[0], g: c[1], b: c[2], a: 1.0 });
            rt.Clear(Some(&bg));
            rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let [r, g, b] = style.color;
            let brush = rt.CreateSolidColorBrush(&D2D1_COLOR_F { r, g, b, a: 1.0 }, None).map_err(err)?;
            let rect = D2D_RECT_F { left: px, top: py, right: (w as f32 - px).max(px + 1.0), bottom: (h as f32 - py).max(py + 1.0) };
            rt.DrawText(&wide, &format, &rect, &brush, D2D1_DRAW_TEXT_OPTIONS_CLIP, DWRITE_MEASURING_MODE_NATURAL);
            rt.EndDraw(None, None).map_err(err)?;
            drop(rt);

            let mut pixels = vec![0u8; (w * h * 4) as usize];
            bitmap.CopyPixels(std::ptr::null(), w * 4, &mut pixels).map_err(err)?;
            for p in pixels.as_chunks_mut::<4>().0 {
                let a = p[3];
                let un = |c: u8| if a == 0 { 0 } else { ((u32::from(c) * 255 + u32::from(a) / 2) / u32::from(a)).min(255) as u8 };
                let (bb, gg, rr) = (un(p[0]), un(p[1]), un(p[2]));
                p.copy_from_slice(&[rr, gg, bb, a]);
            }
            Ok(Rgba { width: w, height: h, pixels })
        }
    }
}

impl Drop for TextRenderer {
    fn drop(&mut self) {
        // SAFETY: the loader was registered with this factory in `new`.
        let _ = unsafe { self.dwrite.UnregisterFontFileLoader(&self.loader) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_coloured_text_sized_to_content_and_into_fixed_boxes() {
        let t = TextRenderer::new().unwrap();
        let style = TextStyle { text: "Hello 88".into(), size: 40.0, color: [1.0, 0.0, 0.0], ..Default::default() };
        let img = t.render(&style).unwrap();
        assert!(img.width > 60 && img.height >= 40, "{}x{}", img.width, img.height);
        let lit = img.pixels.as_chunks::<4>().0.iter().filter(|p| p[3] > 200 && p[0] > 200 && p[1] < 60).count();
        assert!(lit > 100, "{lit} red pixels");
        let boxed = t.render(&TextStyle { box_size: Some([300.0, 100.0]), ..style.clone() }).unwrap();
        assert_eq!((boxed.width, boxed.height), (300, 100));
        let other = t.render(&TextStyle { text: "11:11".into(), ..style }).unwrap();
        assert_ne!(other, img);
        assert_eq!(system_family("systemfont_arial").as_deref(), Some("Arial"));
    }

    #[test]
    fn private_fonts_from_bytes_resolve_a_family() {
        let Ok(bytes) = std::fs::read(r"C:\Windows\Fonts\arial.ttf") else { return };
        let mut t = TextRenderer::new().unwrap();
        let family = t.add_font("fonts/mine.ttf", &bytes).unwrap();
        assert!(family.contains("Arial"), "{family}");
        let img = t.render(&TextStyle { text: "Ab".into(), font: "fonts/mine.ttf".into(), ..Default::default() }).unwrap();
        assert!(img.pixels.as_chunks::<4>().0.iter().any(|p| p[3] > 200));
    }
}

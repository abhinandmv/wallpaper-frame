//! Desktop widgets. For now a spike: one plain clock per monitor on its own see-through
//! window, above the wallpaper windows and behind the icons, switched on with
//! `WF_WIDGET_SPIKE=1`. It redraws only when the shown time changes.

use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Globalization::{GetTimeFormatEx, TIME_NOSECONDS};
use windows::Win32::Graphics::Direct2D::Common::{D2D_RECT_F, D2D1_COLOR_F};
use windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_NONE;
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_LIGHT,
    DWRITE_MEASURING_MODE_NATURAL, DWRITE_TEXT_ALIGNMENT_TRAILING, DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat,
};
use windows::Win32::UI::WindowsAndMessaging::DestroyWindow;
use windows::core::{PCWSTR, w};

use crate::desktop;
use crate::gpu::{Gpu, Overlay};

const BOX: (u32, u32) = (640, 190);
const MARGIN: i32 = 48;

/// One monitor's widget window and the clock on it.
pub struct Layer {
    pub hwnd: HWND,
    overlay: Overlay,
    format: IDWriteTextFormat,
    shown: String,
}

impl Drop for Layer {
    fn drop(&mut self) {
        // SAFETY: destroys our own window; its swap chain is released with `self`.
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

/// The time the way Windows shows it for this user, without seconds.
fn time_text() -> String {
    let mut buf = [0u16; 32];
    // SAFETY: formats the current local time into a local buffer.
    let n = unsafe { GetTimeFormatEx(PCWSTR::null(), TIME_NOSECONDS, None, PCWSTR::null(), Some(&mut buf)) };
    String::from_utf16_lossy(&buf[..(n - 1).max(0) as usize])
}

impl Layer {
    /// A widget window covering `screen`, with the clock in its top right corner.
    pub fn new(gpu: &Gpu, target: desktop::Target, screen: RECT) -> Option<Self> {
        let left = (screen.right - BOX.0 as i32 - MARGIN).max(screen.left);
        let area = RECT { left, top: screen.top + MARGIN, right: left + BOX.0 as i32, bottom: screen.top + MARGIN + BOX.1 as i32 };
        let hwnd = desktop::create_widget_window(target, area)?;
        let made = gpu.overlay(hwnd, 0, 0, BOX.0, BOX.1).and_then(|overlay| unsafe {
            let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let format = dwrite.CreateTextFormat(
                w!("Segoe UI Variable Display"),
                None,
                DWRITE_FONT_WEIGHT_LIGHT,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                130.0,
                w!(""),
            )?;
            format.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_TRAILING)?;
            Ok((overlay, format))
        });
        match made {
            Ok((overlay, format)) => Some(Self { hwnd, overlay, format, shown: String::new() }),
            Err(_) => {
                // SAFETY: our own window, which has nothing drawing into it.
                unsafe {
                    let _ = DestroyWindow(hwnd);
                }
                None
            }
        }
    }

    /// Redraws the clock if the time it shows changed.
    pub fn update(&mut self, gpu: &Gpu) {
        let text = time_text();
        if text == self.shown {
            return;
        }
        let wide: Vec<u16> = text.encode_utf16().collect();
        let drawn = gpu.draw_overlay(&self.overlay, |d2d| {
            let draw = |dx: f32, dy: f32, c: D2D1_COLOR_F| {
                let r = D2D_RECT_F { left: dx, top: dy, right: BOX.0 as f32 + dx, bottom: BOX.1 as f32 + dy };
                // SAFETY: Direct2D text drawing between BeginDraw and EndDraw (see `draw_overlay`).
                unsafe {
                    if let Ok(brush) = d2d.CreateSolidColorBrush(&c, None) {
                        d2d.DrawText(&wide, &self.format, &r, &brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
                    }
                }
            };
            // A soft dark edge keeps white text readable on light wallpapers.
            for (dx, dy) in [(-2.0, 0.0), (2.0, 0.0), (0.0, -2.0), (0.0, 3.0)] {
                draw(dx, dy, D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 0.18 });
            }
            draw(0.0, 0.0, D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 1.0 });
        });
        if drawn.is_ok() {
            self.shown = text;
        }
    }
}

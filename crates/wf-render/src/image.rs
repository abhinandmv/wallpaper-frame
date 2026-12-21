//! CPU images: decoding embedded PNG/JPG bytes with WIC, and a tiny PNG writer for captures.

use crate::RenderError;
use windows::Win32::Foundation::RPC_E_CHANGED_MODE;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx};

/// Straight-alpha RGBA8, rows top to bottom.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rgba {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

impl Rgba {
    pub fn pixel(&self, x: u32, y: u32) -> [u8; 4] {
        let i = (y * self.width + x) as usize * 4;
        [self.pixels[i], self.pixels[i + 1], self.pixels[i + 2], self.pixels[i + 3]]
    }

    /// Writes a PNG file.
    pub fn save_png(&self, path: impl AsRef<std::path::Path>) -> std::io::Result<()> {
        std::fs::write(path, encode_png(self))
    }
}

/// COM must be initialised on the calling thread for WIC; any apartment works.
pub(crate) fn com_init() {
    // SAFETY: plain COM initialisation; never balanced on purpose (the thread keeps COM for its
    // lifetime, which is what renderer threads want). RPC_E_CHANGED_MODE means already in an STA.
    let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    let _ = hr == RPC_E_CHANGED_MODE;
}

/// Decodes PNG/JPEG/BMP/GIF (first frame) bytes to straight RGBA.
pub fn decode(bytes: &[u8]) -> Result<Rgba, RenderError> {
    decode_sized(bytes, None)
}

/// Like [`decode`], resampled to `size` (width, height) when given.
pub fn decode_sized(bytes: &[u8], size: Option<(u32, u32)>) -> Result<Rgba, RenderError> {
    com_init();
    let wrap = |e: windows_core::Error| RenderError::Asset(format!("image decode: {e}"));
    // SAFETY: every call operates on live WIC objects created here; `bytes` outlives the stream,
    // which is dropped before returning; the pixel buffer is sized width*height*4.
    unsafe {
        let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).map_err(wrap)?;
        let stream = wic.CreateStream().map_err(wrap)?;
        stream.InitializeFromMemory(bytes).map_err(wrap)?;
        let decoder = wic.CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand).map_err(wrap)?;
        let frame = decoder.GetFrame(0).map_err(wrap)?;
        let source: IWICBitmapSource = match size {
            Some((w, h)) => {
                let scaler = wic.CreateBitmapScaler().map_err(wrap)?;
                scaler.Initialize(&frame, w.max(1), h.max(1), WICBitmapInterpolationModeHighQualityCubic).map_err(wrap)?;
                scaler.into()
            }
            None => frame.into(),
        };
        let rgba = WICConvertBitmapSource(&GUID_WICPixelFormat32bppRGBA, &source).map_err(wrap)?;
        let (mut w, mut h) = (0, 0);
        rgba.GetSize(&mut w, &mut h).map_err(wrap)?;
        let mut pixels = vec![0u8; w as usize * h as usize * 4];
        rgba.CopyPixels(std::ptr::null(), w * 4, &mut pixels).map_err(wrap)?;
        Ok(Rgba { width: w, height: h, pixels })
    }
}

fn crc32(data: &[u8]) -> u32 {
    let mut c = !0u32;
    for &b in data {
        c ^= u32::from(b);
        for _ in 0..8 {
            c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
        }
    }
    !c
}

/// Uncompressed (stored-deflate) PNG: big but simple and dependency-free.
pub fn encode_png(img: &Rgba) -> Vec<u8> {
    let row = img.width as usize * 4;
    let mut raw = Vec::with_capacity((row + 1) * img.height as usize);
    for y in 0..img.height as usize {
        raw.push(0);
        raw.extend_from_slice(&img.pixels[y * row..(y + 1) * row]);
    }
    let mut z = vec![0x78, 0x01];
    let mut chunks = raw.chunks(65535).peekable();
    if chunks.peek().is_none() {
        z.extend([1, 0, 0, 0xFF, 0xFF]);
    }
    while let Some(c) = chunks.next() {
        z.push(u8::from(chunks.peek().is_none()));
        let n = c.len() as u16;
        z.extend(n.to_le_bytes());
        z.extend((!n).to_le_bytes());
        z.extend(c);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for &x in &raw {
        a = (a + u32::from(x)) % 65521;
        b = (b + a) % 65521;
    }
    z.extend(((b << 16) | a).to_be_bytes());

    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut chunk = |tag: &[u8], body: &[u8]| {
        out.extend((body.len() as u32).to_be_bytes());
        let mut c = tag.to_vec();
        c.extend(body);
        out.extend(&c);
        out.extend(crc32(&c).to_be_bytes());
    };
    let mut ihdr = img.width.to_be_bytes().to_vec();
    ihdr.extend(img.height.to_be_bytes());
    ihdr.extend([8, 6, 0, 0, 0]);
    chunk(b"IHDR", &ihdr);
    chunk(b"IDAT", &z);
    chunk(b"IEND", &[]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn png_round_trips_through_wic() {
        let img = Rgba { width: 3, height: 2, pixels: (0..24).map(|i| (i * 10) as u8).collect() };
        let back = decode(&encode_png(&img)).unwrap();
        assert_eq!(back, img);
    }
}

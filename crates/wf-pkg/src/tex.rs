//! `.tex` textures.
//!
//! Sections, each opened by a 9-byte tag (`XXXXnnnn\0`):
//! * `TEXV` — container version (1..=5), no body.
//! * `TEXI0001` — format id, flags, texture size, image size, one more `u32`; textures
//!   with the volume flag (`0x40`, colour-grading LUTs) carry one extra `u32`.
//! * `TEXB0001..4` — image count, [v3+: embedded file type, v4: video flag], then per image
//!   a mip list of `width, height, [v2+: lz4 flag, decoded size], size, bytes`.
//! * `TEXS0001..3` — optional sprite-sheet frames.

use crate::dxt::{self, Block};
use crate::read::{expect_tag, Bytes};
use crate::{lz4, AssetError, Result};

/// Pixel layout of the stored mip data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PixelFormat {
    Rgba8,
    Bc3,
    Bc2,
    Bc1,
    Rg8,
    R8,
}

impl PixelFormat {
    pub fn from_id(id: u32) -> Option<Self> {
        Some(match id {
            0 => Self::Rgba8,
            4 => Self::Bc3,
            6 => Self::Bc2,
            7 => Self::Bc1,
            8 => Self::Rg8,
            9 => Self::R8,
            _ => return None,
        })
    }

    /// The compressed block kind, when the data can go to the GPU as-is.
    pub fn block(self) -> Option<Block> {
        match self {
            Self::Bc1 => Some(Block::Bc1),
            Self::Bc2 => Some(Block::Bc2),
            Self::Bc3 => Some(Block::Bc3),
            _ => None,
        }
    }
}

/// `TEXI` flag bits; unknown bits are kept in `.0`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TexFlags(pub u32);

impl TexFlags {
    pub const NEAREST: u32 = 0x1;
    pub const CLAMP: u32 = 0x2;
    pub const ANIMATED: u32 = 0x4;
    pub const VIDEO: u32 = 0x10;
    pub const VOLUME: u32 = 0x40;

    pub fn has(self, bit: u32) -> bool {
        self.0 & bit != 0
    }
}

/// What a payload holds when it is a whole encoded file rather than pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileKind {
    Png,
    Jpeg,
    Gif,
    Webp,
    Mp4,
    /// Unrecognised bytes; the number is the stored image-file type id.
    Other(i32),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Mip {
    pub width: u32,
    pub height: u32,
    /// Decompressed bytes (pixels, blocks, or an encoded file).
    pub data: Vec<u8>,
    /// Whether the stored bytes were LZ4 compressed.
    pub was_lz4: bool,
}

/// One frame of an animated sprite sheet. Rectangles are in sheet pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpriteFrame {
    /// Which image (`Texture::images` index) the frame is cut from.
    pub image: u32,
    pub seconds: f32,
    pub x: f32,
    pub y: f32,
    /// Edge vectors of the frame rectangle: `u` along its width, `v` along its height.
    pub u: [f32; 2],
    pub v: [f32; 2],
}

impl SpriteFrame {
    pub fn width(&self) -> f32 {
        self.u[0].hypot(self.u[1])
    }

    pub fn height(&self) -> f32 {
        self.v[0].hypot(self.v[1])
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SpriteSheet {
    pub version: u32,
    /// Size the frames were authored at (`TEXS0003` only).
    pub authored_size: Option<(u32, u32)>,
    pub frames: Vec<SpriteFrame>,
}

impl SpriteSheet {
    pub fn total_seconds(&self) -> f32 {
        self.frames.iter().map(|f| f.seconds).sum()
    }
}

/// Tightly packed RGBA8 pixels.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rgba {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

impl Rgba {
    /// Top-left `width`×`height` part (clamped to the current size).
    pub fn crop(self, width: u32, height: u32) -> Rgba {
        let (w, h) = (width.min(self.width), height.min(self.height));
        if (w, h) == (self.width, self.height) {
            return self;
        }
        let row = self.width as usize * 4;
        let pixels = self.pixels.chunks_exact(row).take(h as usize).flat_map(|r| &r[..w as usize * 4]).copied().collect();
        Rgba { width: w, height: h, pixels }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Texture {
    pub container_version: u32,
    pub format_id: u32,
    /// `None` only when the payload is an embedded file / video (then pixels come from it).
    pub format: Option<PixelFormat>,
    pub flags: TexFlags,
    /// Allocated (often padded) size.
    pub texture_size: (u32, u32),
    /// Visible part of the texture; crop to this.
    pub image_size: (u32, u32),
    /// `TEXB` version (1..=4).
    pub block_version: u32,
    /// `TEXB0003+`: -1 for pixels, otherwise the encoded file type id.
    pub image_file_type: i32,
    /// `TEXB0004`: payload is an MP4 stream.
    pub is_video: bool,
    /// `images[i][m]` = image `i`, mip `m` (0 = largest).
    pub images: Vec<Vec<Mip>>,
    pub sprites: Option<SpriteSheet>,
}

impl Texture {
    pub fn parse(data: &[u8]) -> Result<Texture> {
        let mut b = Bytes::new(data);
        let container_version = expect_tag(&mut b, "TEXV", 5)?;
        expect_tag(&mut b, "TEXI", 1)?;
        let format_id = b.u32("texture format")?;
        let flags = TexFlags(b.u32("texture flags")?);
        let texture_size = (b.u32("texture width")?, b.u32("texture height")?);
        let image_size = (b.u32("image width")?, b.u32("image height")?);
        b.u32("texture header")?;
        if flags.has(TexFlags::VOLUME) {
            b.u32("volume texture header")?;
        }

        let block_version = expect_tag(&mut b, "TEXB", 4)?;
        let image_count = b.u32("image count")? as usize;
        let image_file_type = if block_version >= 3 { b.i32("image file type")? } else { -1 };
        let is_video = block_version >= 4 && b.u32("video flag")? == 1;
        let embedded = image_file_type >= 0 || is_video;
        let format = PixelFormat::from_id(format_id);
        if format.is_none() && !embedded {
            return Err(AssetError::UnsupportedFormat(format_id));
        }

        // Every image needs at least its mip count; refuse absurd counts before allocating.
        if image_count > b.left() / 4 {
            return Err(AssetError::Truncated { what: "image list", offset: data.len() });
        }
        let mut images = Vec::with_capacity(image_count);
        for _ in 0..image_count {
            let mip_count = b.u32("mip count")? as usize;
            if mip_count > b.left() / 12 {
                return Err(AssetError::Truncated { what: "mip list", offset: data.len() });
            }
            let mut mips = Vec::with_capacity(mip_count);
            for _ in 0..mip_count {
                if is_video {
                    b.u32("video mip header")?;
                    b.u32("video mip header")?;
                    b.cstr("video mip condition")?;
                    b.u32("video mip header")?;
                }
                let (width, height) = (b.u32("mip width")?, b.u32("mip height")?);
                let (lz4, decoded) = if block_version >= 2 {
                    (b.u32("lz4 flag")? == 1, b.u32("decoded size")? as usize)
                } else {
                    (false, 0)
                };
                let size = b.len("mip size")?;
                let stored = b.take(size, "mip data")?;
                let data = if lz4 { lz4::decompress(stored, decoded)? } else { stored.to_vec() };
                mips.push(Mip { width, height, data, was_lz4: lz4 });
            }
            images.push(mips);
        }

        // Anything else after the images (e.g. LUT previews) is ignored unless it is a sprite table.
        let sprites = match b.peek_tag() {
            Some(t) if t.starts_with(b"TEXS") => Some(parse_sprites(&mut b)?),
            _ => None,
        };

        // Some videos are stored without the video flag (even in TEXB0003); trust the bytes.
        let is_video = is_video || images.first().and_then(|i| i.first()).is_some_and(|m| m.data.get(4..8) == Some(b"ftyp"));
        let embedded = embedded || is_video;

        Ok(Texture {
            container_version,
            format_id,
            format: if embedded { None } else { format },
            flags,
            texture_size,
            image_size,
            block_version,
            image_file_type,
            is_video,
            images,
            sprites,
        })
    }

    /// The first image's largest mip, if any.
    pub fn top_mip(&self) -> Option<&Mip> {
        self.images.first()?.first()
    }

    /// For embedded images and videos: the file type and its bytes (first image, mip 0).
    pub fn embedded_file(&self) -> Option<(FileKind, &[u8])> {
        if self.format.is_some() {
            return None;
        }
        let bytes = &self.top_mip()?.data;
        let kind = if self.is_video {
            FileKind::Mp4
        } else if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            FileKind::Png
        } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
            FileKind::Jpeg
        } else if bytes.starts_with(b"GIF8") {
            FileKind::Gif
        } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
            FileKind::Webp
        } else {
            FileKind::Other(self.image_file_type)
        };
        Some((kind, bytes))
    }

    /// MP4 bytes of a video texture.
    pub fn video(&self) -> Option<&[u8]> {
        match self.embedded_file()? {
            (FileKind::Mp4, b) => Some(b),
            _ => None,
        }
    }

    /// Decodes one mip to RGBA8. Block formats use the software decoder;
    /// `R8` becomes grey, `RG8` becomes `(r, g, 0, 255)`. Embedded files are not decoded here.
    pub fn decode(&self, image: usize, mip: usize) -> Result<Rgba> {
        let m = self
            .images
            .get(image)
            .and_then(|i| i.get(mip))
            .ok_or_else(|| AssetError::Invalid(format!("no image {image} mip {mip}")))?;
        let format = self.format.ok_or(AssetError::UnsupportedFormat(self.format_id))?;
        let (w, h) = (m.width, m.height);
        let count = w as usize * h as usize;
        let per_pixel = match format {
            PixelFormat::Rgba8 => 4,
            PixelFormat::Rg8 => 2,
            PixelFormat::R8 => 1,
            other => {
                let pixels = dxt::decode(other.block().unwrap(), &m.data, w, h)?;
                return Ok(Rgba { width: w, height: h, pixels });
            }
        };
        let src = m
            .data
            .get(..count * per_pixel)
            .ok_or_else(|| AssetError::Invalid(format!("{format:?} mip {w}x{h} has only {} bytes", m.data.len())))?;
        let pixels = match format {
            PixelFormat::Rgba8 => src.to_vec(),
            PixelFormat::Rg8 => src.as_chunks::<2>().0.iter().flat_map(|&[r, g]| [r, g, 0, 255]).collect(),
            _ => src.iter().flat_map(|&r| [r, r, r, 255]).collect(),
        };
        Ok(Rgba { width: w, height: h, pixels })
    }

    /// The visible picture: image 0, mip 0, cropped from the padded texture to `image_size`.
    pub fn picture(&self) -> Result<Rgba> {
        Ok(self.decode(0, 0)?.crop(self.image_size.0, self.image_size.1))
    }
}

fn parse_sprites(b: &mut Bytes) -> Result<SpriteSheet> {
    let version = expect_tag(b, "TEXS", 3)?;
    let count = b.u32("frame count")? as usize;
    let authored_size = if version >= 3 { Some((b.u32("sheet width")?, b.u32("sheet height")?)) } else { None };
    if count > b.left() / 32 {
        return Err(AssetError::Truncated { what: "sprite frames", offset: b.pos + b.left() });
    }
    let mut frames = Vec::with_capacity(count);
    for _ in 0..count {
        let image = b.u32("frame image")?;
        let seconds = b.f32("frame time")?;
        let mut r = [0f32; 6];
        for v in &mut r {
            // Version 1 stores integers, later versions floats.
            *v = if version == 1 { b.i32("frame rect")? as f32 } else { b.f32("frame rect")? };
        }
        frames.push(SpriteFrame { image, seconds, x: r[0], y: r[1], u: [r[2], r[3]], v: [r[4], r[5]] });
    }
    Ok(SpriteSheet { version, authored_size, frames })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Minimal `.tex` writer for building test inputs.
    pub struct TexWriter {
        pub out: Vec<u8>,
    }

    impl TexWriter {
        pub fn new(format: u32, flags: u32, tex: (u32, u32), img: (u32, u32)) -> Self {
            let mut out = b"TEXV0005\0TEXI0001\0".to_vec();
            for v in [format, flags, tex.0, tex.1, img.0, img.1, 0] {
                out.extend(v.to_le_bytes());
            }
            Self { out }
        }
        pub fn u32(mut self, v: u32) -> Self {
            self.out.extend(v.to_le_bytes());
            self
        }
        pub fn bytes(mut self, v: &[u8]) -> Self {
            self.out.extend(v);
            self
        }
        /// `TEXB000n` header with `images` images.
        pub fn block(self, version: u32, images: u32, file_type: i32, video: bool) -> Self {
            let mut w = self.bytes(format!("TEXB{version:04}\0").as_bytes()).u32(images);
            if version >= 3 {
                w = w.u32(file_type as u32);
            }
            if version >= 4 {
                w = w.u32(video as u32);
            }
            w
        }
        /// One mip in v2+ layout; `lz4` = Some(decoded size) when `stored` is compressed.
        pub fn mip(self, w: u32, h: u32, stored: &[u8], lz4: Option<u32>) -> Self {
            self.u32(w).u32(h).u32(lz4.is_some() as u32).u32(lz4.unwrap_or(0)).u32(stored.len() as u32).bytes(stored)
        }
    }

    /// LZ4 block that is literals-only (always valid).
    pub fn lz4_literals(data: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let n = data.len();
        if n < 15 {
            out.push((n as u8) << 4);
        } else {
            out.push(0xF0);
            let mut rest = n - 15;
            while rest >= 255 {
                out.push(255);
                rest -= 255;
            }
            out.push(rest as u8);
        }
        out.extend(data);
        out
    }

    fn bc3_block(colour: u16, alpha: u8) -> Vec<u8> {
        let mut b = vec![alpha, alpha, 0, 0, 0, 0, 0, 0];
        b.extend(colour.to_le_bytes());
        b.extend(colour.to_le_bytes());
        b.extend([0; 4]);
        b
    }

    #[test]
    fn lz4_bc3_texture_crops_padding() {
        // 8x8 padded texture showing a 6x5 image: four BC3 blocks of different colours.
        let blocks: Vec<u8> = [0xF800u16, 0x07E0, 0x001F, 0xFFFF].iter().flat_map(|&c| bc3_block(c, 200)).collect();
        // Compress with a real back-reference: first block literal, then the rest as literals
        // plus one overlapping match is exercised in lz4 tests; here literals keep it simple.
        let stored = lz4_literals(&blocks);
        let bytes = TexWriter::new(4, 0x2, (8, 8), (6, 5))
            .block(3, 1, -1, false)
            .u32(1)
            .mip(8, 8, &stored, Some(blocks.len() as u32))
            .out;
        let t = Texture::parse(&bytes).unwrap();
        assert_eq!(t.format, Some(PixelFormat::Bc3));
        assert_eq!(t.format.unwrap().block(), Some(Block::Bc3));
        assert!(t.flags.has(TexFlags::CLAMP));
        let mip = t.top_mip().unwrap();
        assert!(mip.was_lz4);
        assert_eq!(mip.data, blocks, "raw blocks ready for GPU upload");
        let full = t.decode(0, 0).unwrap();
        assert_eq!((full.width, full.height), (8, 8));
        let pic = t.picture().unwrap();
        assert_eq!((pic.width, pic.height), (6, 5));
        assert_eq!(pic.pixels.len(), 6 * 5 * 4);
        assert_eq!(&pic.pixels[0..4], &[255, 0, 0, 200]);
        assert_eq!(&pic.pixels[4 * 4..5 * 4], &[0, 255, 0, 200]); // x=4 is in the second block
        let row4 = 4 * 6 * 4;
        assert_eq!(&pic.pixels[row4..row4 + 4], &[0, 0, 255, 200]); // y=4 is in the third block
    }

    #[test]
    fn single_byte_and_two_byte_formats_and_embedded_png() {
        let r8 = TexWriter::new(9, 0, (2, 1), (2, 1)).block(2, 1, 0, false).u32(1).mip(2, 1, &[10, 250], None).out;
        let t = Texture::parse(&r8).unwrap();
        assert_eq!(t.picture().unwrap().pixels, [10, 10, 10, 255, 250, 250, 250, 255]);

        let rg = TexWriter::new(8, 0, (2, 1), (2, 1)).block(3, 1, -1, false).u32(1).mip(2, 1, &[1, 2, 3, 4], None).out;
        assert_eq!(Texture::parse(&rg).unwrap().picture().unwrap().pixels, [1, 2, 0, 255, 3, 4, 0, 255]);

        let png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR-rest-of-file";
        let t = TexWriter::new(0, 0, (16, 16), (16, 16)).block(3, 1, 13, false).u32(1).mip(16, 16, png, None).out;
        let t = Texture::parse(&t).unwrap();
        assert_eq!(t.format, None);
        assert_eq!(t.image_file_type, 13);
        assert_eq!(t.embedded_file(), Some((FileKind::Png, &png[..])));
        assert!(t.video().is_none());
        assert!(matches!(t.decode(0, 0), Err(AssetError::UnsupportedFormat(0))));
    }

    #[test]
    fn rgba_texture_v1_container_with_mips() {
        let px: Vec<u8> = (0..16).collect();
        let mut bytes = TexWriter::new(0, 0, (2, 2), (2, 2)).block(1, 1, 0, false).u32(2).out;
        for (w, data) in [(2u32, &px[..]), (1, &px[..4])] {
            bytes.extend(w.to_le_bytes());
            bytes.extend(w.to_le_bytes());
            bytes.extend((data.len() as u32).to_le_bytes());
            bytes.extend(data);
        }
        let t = Texture::parse(&bytes).unwrap();
        assert_eq!(t.block_version, 1);
        assert_eq!(t.images[0].len(), 2);
        assert_eq!(t.decode(0, 1).unwrap().pixels, [0, 1, 2, 3]);
        assert_eq!(t.picture().unwrap().pixels, px);
    }

    #[test]
    fn unknown_format_id_is_named_in_the_error() {
        let bytes = TexWriter::new(17, 0, (4, 4), (4, 4)).block(3, 1, -1, false).u32(1).mip(4, 4, &[0; 16], None).out;
        let e = Texture::parse(&bytes).unwrap_err();
        assert!(matches!(e, AssetError::UnsupportedFormat(17)));
        assert_eq!(e.to_string(), "unsupported format 17");
    }

    #[test]
    fn video_texture_exposes_mp4_bytes() {
        let mp4 = b"\0\0\0\x18ftypmp42\0\0\0\0mp42isom";
        let bytes = TexWriter::new(0, 0x10, (1920, 1080), (1920, 1080))
            .block(4, 1, -1, true)
            .u32(1)
            .u32(1)
            .u32(0)
            .bytes(b"{}\0")
            .u32(0)
            .mip(1920, 1080, mp4, None)
            .out;
        let t = Texture::parse(&bytes).unwrap();
        assert!(t.is_video);
        assert!(t.flags.has(TexFlags::VIDEO));
        assert_eq!(t.video(), Some(&mp4[..]));
        assert_eq!(t.embedded_file().unwrap().0, FileKind::Mp4);

        // Real files also store MP4 as plain "RGBA" mips without the video flag.
        for block in [3, 4] {
            let bytes = TexWriter::new(0, 0x22, (3840, 2160), (3840, 2160)).block(block, 1, -1, false).u32(1).mip(3840, 2160, mp4, None).out;
            let t = Texture::parse(&bytes).unwrap();
            assert_eq!(t.format, None);
            assert_eq!(t.video(), Some(&mp4[..]));
        }
    }

    #[test]
    fn sprite_sheet_frames_and_volume_header() {
        let mut w = TexWriter::new(0, TexFlags::ANIMATED | TexFlags::VOLUME, (2, 1), (2, 1))
            .u32(0xFF00_FF00)
            .block(4, 1, -1, false)
            .u32(1)
            .mip(2, 1, &[0; 8], None)
            .bytes(b"TEXS0003\0")
            .u32(2)
            .u32(512)
            .u32(256);
        for (img, t, x) in [(0u32, 0.1f32, 0.0f32), (0, 0.25, 256.0)] {
            w = w.u32(img).u32(t.to_bits());
            for v in [x, 0.0, 256.0, 0.0, 0.0, 256.0] {
                w = w.u32(f32::to_bits(v));
            }
        }
        let t = Texture::parse(&w.out).unwrap();
        let s = t.sprites.unwrap();
        assert_eq!(s.version, 3);
        assert_eq!(s.authored_size, Some((512, 256)));
        assert_eq!(s.frames.len(), 2);
        assert_eq!(s.frames[1].x, 256.0);
        assert_eq!((s.frames[1].width(), s.frames[1].height()), (256.0, 256.0));
        assert!((s.total_seconds() - 0.35).abs() < 1e-6);

        // TEXS0001 stores integer rectangles.
        let mut w = TexWriter::new(0, TexFlags::ANIMATED, (2, 1), (2, 1)).block(2, 1, 0, false).u32(1).mip(2, 1, &[0; 8], None);
        w = w.bytes(b"TEXS0001\0").u32(1).u32(0).u32(0.5f32.to_bits());
        for v in [1i32, 2, 30, 0, 0, 40] {
            w = w.u32(v as u32);
        }
        let s = Texture::parse(&w.out).unwrap().sprites.unwrap();
        assert_eq!(s.frames[0], SpriteFrame { image: 0, seconds: 0.5, x: 1.0, y: 2.0, u: [30.0, 0.0], v: [0.0, 40.0] });
    }

    #[test]
    fn rejects_bad_headers_and_lying_sizes() {
        assert!(matches!(Texture::parse(b"PNG"), Err(AssetError::BadMagic { .. })));
        assert!(matches!(Texture::parse(b"TEXV0009\0"), Err(AssetError::UnsupportedVersion { .. })));
        let bad_block = TexWriter::new(0, 0, (1, 1), (1, 1)).block(7, 1, -1, false).out;
        assert!(matches!(Texture::parse(&bad_block), Err(AssetError::UnsupportedVersion { .. })));
        let lying = TexWriter::new(0, 0, (1, 1), (1, 1)).block(2, 1, 0, false).u32(1).u32(1).u32(1).u32(0).u32(0).u32(999).out;
        assert!(matches!(Texture::parse(&lying), Err(AssetError::Truncated { .. })));
        let many = TexWriter::new(0, 0, (1, 1), (1, 1)).block(2, u32::MAX, 0, false).out;
        assert!(matches!(Texture::parse(&many), Err(AssetError::Truncated { .. })));
        // Pixel data shorter than the mip claims.
        let short = TexWriter::new(0, 0, (4, 4), (4, 4)).block(2, 1, 0, false).u32(1).mip(4, 4, &[0; 3], None).out;
        assert!(Texture::parse(&short).unwrap().decode(0, 0).is_err());
    }
}

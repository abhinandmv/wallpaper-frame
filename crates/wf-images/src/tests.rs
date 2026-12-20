//! Tests encode their own fixtures with WIC into a temp dir, then decode them.

use super::*;
use windows::Win32::Foundation::GENERIC_WRITE;
use windows::Win32::System::Com::StructuredStorage::{IPropertyBag2, InitPropVariantFromBuffer};
use windows_core::GUID;

/// Temp directory removed on drop.
struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("wf-images-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn px(b: u8, g: u8, r: u8, a: u8) -> [u8; 4] {
    [b, g, r, a]
}

fn solid(w: u32, h: u32, f: impl Fn(u32, u32) -> [u8; 4]) -> Vec<u8> {
    let f = &f;
    (0..h)
        .flat_map(|y| (0..w).flat_map(move |x| f(x, y)))
        .collect()
}

fn pixel(img: &Image, frame: usize, x: u32, y: u32) -> [u8; 4] {
    let i = ((y * img.width + x) * 4) as usize;
    img.frames[frame].pixels[i..i + 4].try_into().unwrap()
}

fn close(a: [u8; 4], b: [u8; 4], tol: u8) -> bool {
    a.iter().zip(b).all(|(x, y)| x.abs_diff(y) <= tol)
}

/// Opens an encoder for `container` writing to `path`.
unsafe fn open_encoder(
    wic: &IWICImagingFactory,
    path: &Path,
    container: &GUID,
) -> (IWICStream, IWICBitmapEncoder) {
    // SAFETY: live factory; arguments are valid.
    unsafe {
        let stream = wic.CreateStream().unwrap();
        let name = HSTRING::from(path.as_os_str());
        stream
            .InitializeFromFilename(PCWSTR(name.as_ptr()), GENERIC_WRITE.0)
            .unwrap();
        let encoder = wic.CreateEncoder(container, std::ptr::null()).unwrap();
        encoder
            .Initialize(&stream, WICBitmapEncoderNoCache)
            .unwrap();
        (stream, encoder)
    }
}

unsafe fn new_frame(encoder: &IWICBitmapEncoder) -> IWICBitmapFrameEncode {
    // SAFETY: live encoder; out-pointers are valid locals.
    unsafe {
        let mut frame = None;
        let mut bag: Option<IPropertyBag2> = None;
        encoder.CreateNewFrame(&mut frame, &mut bag).unwrap();
        let frame = frame.unwrap();
        frame.Initialize(bag.as_ref()).unwrap();
        frame
    }
}

/// Writes straight-alpha BGRA pixels with the given container's encoder.
fn write_bgra(
    path: &Path,
    container: &GUID,
    w: u32,
    h: u32,
    pixels: &[u8],
    exif_orientation: Option<u16>,
) {
    let _com = ComScope::enter().unwrap();
    // SAFETY: all objects are created here and used while COM is initialised.
    unsafe {
        let wic = factory().unwrap();
        let (_stream, encoder) = open_encoder(&wic, path, container);
        let frame = new_frame(&encoder);
        frame.SetSize(w, h).unwrap();
        let mut format = GUID_WICPixelFormat32bppBGRA;
        frame.SetPixelFormat(&mut format).unwrap();
        if let Some(tag) = exif_orientation {
            let writer = frame.GetMetadataQueryWriter().unwrap();
            let name = HSTRING::from("/app1/ifd/{ushort=274}");
            writer
                .SetMetadataByName(PCWSTR(name.as_ptr()), &PROPVARIANT::from(tag))
                .unwrap();
        }
        let bitmap = wic
            .CreateBitmapFromMemory(w, h, &GUID_WICPixelFormat32bppBGRA, w * 4, pixels)
            .unwrap();
        let source: IWICBitmapSource = if format == GUID_WICPixelFormat32bppBGRA {
            bitmap.cast().unwrap()
        } else {
            let converter = wic.CreateFormatConverter().unwrap();
            converter
                .Initialize(
                    &bitmap,
                    &format,
                    WICBitmapDitherTypeNone,
                    None::<&IWICPalette>,
                    0.0,
                    WICBitmapPaletteTypeMedianCut,
                )
                .unwrap();
            converter.cast().unwrap()
        };
        frame.WriteSource(&source, std::ptr::null()).unwrap();
        frame.Commit().unwrap();
        encoder.Commit().unwrap();
    }
}

/// One indexed GIF frame for the fixture writer.
struct GifFrame {
    left: u16,
    top: u16,
    width: u32,
    height: u32,
    indices: Vec<u8>,
    delay_cs: u16,
    disposal: u8,
}

/// Palette: 0 transparent, 1 red, 2 green, 3 blue, 4 white (ARGB).
const PALETTE: [u32; 5] = [
    0x0000_0000,
    0xFFFF_0000,
    0xFF00_FF00,
    0xFF00_00FF,
    0xFFFF_FFFF,
];

unsafe fn set(writer: &IWICMetadataQueryWriter, name: &str, value: &PROPVARIANT) {
    let name = HSTRING::from(name);
    // SAFETY: `name` and `value` outlive the call.
    unsafe {
        writer
            .SetMetadataByName(PCWSTR(name.as_ptr()), value)
            .unwrap_or_else(|e| panic!("{name}: {e}"))
    };
}

fn bytes(data: &[u8]) -> PROPVARIANT {
    // SAFETY: pointer/length describe `data`, which is copied into the PROPVARIANT.
    unsafe { InitPropVariantFromBuffer(data.as_ptr().cast(), data.len() as u32).unwrap() }
}

fn write_gif(path: &Path, w: u16, h: u16, loops: Option<u16>, frames: &[GifFrame]) {
    let _com = ComScope::enter().unwrap();
    // SAFETY: all objects are created here and used while COM is initialised.
    unsafe {
        let wic = factory().unwrap();
        let (_stream, encoder) = open_encoder(&wic, path, &GUID_ContainerFormatGif);
        let meta = encoder.GetMetadataQueryWriter().unwrap();
        set(&meta, "/logscrdesc/Width", &PROPVARIANT::from(w));
        set(&meta, "/logscrdesc/Height", &PROPVARIANT::from(h));
        if let Some(n) = loops {
            set(&meta, "/appext/application", &bytes(b"NETSCAPE2.0"));
            let [lo, hi] = n.to_le_bytes();
            set(&meta, "/appext/data", &bytes(&[3, 1, lo, hi, 0]));
        }
        let palette = wic.CreatePalette().unwrap();
        palette.InitializeCustom(&PALETTE).unwrap();
        for f in frames {
            let frame = new_frame(&encoder);
            frame.SetSize(f.width, f.height).unwrap();
            let mut format = GUID_WICPixelFormat8bppIndexed;
            frame.SetPixelFormat(&mut format).unwrap();
            assert_eq!(format, GUID_WICPixelFormat8bppIndexed);
            frame.SetPalette(&palette).unwrap();
            let fm = frame.GetMetadataQueryWriter().unwrap();
            set(&fm, "/imgdesc/Left", &PROPVARIANT::from(f.left));
            set(&fm, "/imgdesc/Top", &PROPVARIANT::from(f.top));
            set(&fm, "/grctlext/Delay", &PROPVARIANT::from(f.delay_cs));
            set(&fm, "/grctlext/Disposal", &PROPVARIANT::from(f.disposal));
            set(&fm, "/grctlext/TransparencyFlag", &PROPVARIANT::from(true));
            set(
                &fm,
                "/grctlext/TransparentColorIndex",
                &PROPVARIANT::from(0u8),
            );
            frame.WritePixels(f.height, f.width, &f.indices).unwrap();
            frame.Commit().unwrap();
        }
        encoder.Commit().unwrap();
    }
}

#[test]
fn png_alpha_is_premultiplied_and_exact() {
    let dir = TempDir::new("png");
    let file = dir.path("a.png");
    let src = solid(3, 2, |x, y| match (x, y) {
        (0, 0) => px(10, 20, 30, 255),
        (1, 0) => px(255, 0, 255, 51),
        (2, 0) => px(200, 100, 50, 0),
        _ => px(0, 255, 0, 255),
    });
    write_bgra(&file, &GUID_ContainerFormatPng, 3, 2, &src, None);
    let img = load(&file).unwrap();
    assert_eq!((img.width, img.height, img.frames.len()), (3, 2, 1));
    assert_eq!(img.stride(), 12);
    assert!(!img.is_animated());
    assert_eq!(img.loop_count, None);
    assert_eq!(img.frames[0].delay, Duration::ZERO);
    assert_eq!(pixel(&img, 0, 0, 0), px(10, 20, 30, 255));
    assert_eq!(pixel(&img, 0, 1, 0), px(51, 0, 51, 51));
    assert_eq!(pixel(&img, 0, 2, 0), px(0, 0, 0, 0));
    assert_eq!(pixel(&img, 0, 1, 1), px(0, 255, 0, 255));
}

#[test]
fn bmp_is_exact() {
    let dir = TempDir::new("bmp");
    let file = dir.path("a.bmp");
    let src = solid(5, 3, |x, y| px(x as u8 * 40, y as u8 * 80, 7, 255));
    write_bgra(&file, &GUID_ContainerFormatBmp, 5, 3, &src, None);
    let img = load(&file).unwrap();
    assert_eq!((img.width, img.height), (5, 3));
    for (x, y) in [(0, 0), (4, 0), (2, 1), (4, 2)] {
        assert_eq!(pixel(&img, 0, x, y), px(x as u8 * 40, y as u8 * 80, 7, 255));
    }
}

#[test]
fn tiff_is_exact() {
    let dir = TempDir::new("tiff");
    let file = dir.path("a.tif");
    let src = solid(4, 4, |x, y| px(x as u8, y as u8, 99, 255));
    write_bgra(&file, &GUID_ContainerFormatTiff, 4, 4, &src, None);
    let img = load(&file).unwrap();
    assert_eq!((img.width, img.height), (4, 4));
    assert_eq!(pixel(&img, 0, 3, 2), px(3, 2, 99, 255));
}

#[test]
fn jpeg_decodes_close_to_source() {
    let dir = TempDir::new("jpeg");
    let file = dir.path("a.jpg");
    let src = solid(16, 16, |_, _| px(40, 120, 200, 255));
    write_bgra(&file, &GUID_ContainerFormatJpeg, 16, 16, &src, None);
    let img = load(&file).unwrap();
    assert_eq!((img.width, img.height), (16, 16));
    assert!(
        close(pixel(&img, 0, 8, 8), px(40, 120, 200, 255), 6),
        "{:?}",
        pixel(&img, 0, 8, 8)
    );
}

#[test]
fn jpeg_exif_orientation_is_applied() {
    let dir = TempDir::new("exif");
    let file = dir.path("rot.jpg");
    // Left half red, right half blue; orientation 6 means "rotate 90° clockwise to view".
    let src = solid(32, 16, |x, _| {
        if x < 16 {
            px(0, 0, 255, 255)
        } else {
            px(255, 0, 0, 255)
        }
    });
    write_bgra(&file, &GUID_ContainerFormatJpeg, 32, 16, &src, Some(6));
    let img = load(&file).unwrap();
    assert_eq!((img.width, img.height), (16, 32));
    assert!(
        close(pixel(&img, 0, 8, 4), px(0, 0, 255, 255), 12),
        "top should be red"
    );
    assert!(
        close(pixel(&img, 0, 8, 28), px(255, 0, 0, 255), 12),
        "bottom should be blue"
    );
}

#[test]
fn exif_mapping_matches_spec_for_all_orientations() {
    let (w, h) = (3u32, 2u32);
    let stored = solid(w, h, |x, y| px(x as u8, y as u8, 0, 255));
    // Where each displayed pixel comes from in the stored image, per the EXIF spec.
    let expected = |tag: u16, x: u32, y: u32| -> (u32, u32) {
        match tag {
            2 => (w - 1 - x, y),
            3 => (w - 1 - x, h - 1 - y),
            4 => (x, h - 1 - y),
            5 => (y, x),
            6 => (y, h - 1 - x),
            7 => (w - 1 - y, h - 1 - x),
            8 => (w - 1 - y, x),
            _ => unreachable!(),
        }
    };
    let _com = ComScope::enter().unwrap();
    // SAFETY: objects are created and used while COM is initialised.
    unsafe {
        let wic = factory().unwrap();
        let bitmap = wic
            .CreateBitmapFromMemory(w, h, &GUID_WICPixelFormat32bppBGRA, w * 4, &stored)
            .unwrap();
        for tag in 2..=8 {
            let rotator = wic.CreateBitmapFlipRotator().unwrap();
            rotator
                .Initialize(&bitmap, exif_transform(tag).unwrap())
                .unwrap();
            let source: IWICBitmapSource = rotator.cast().unwrap();
            let (dw, dh) = size_of(&source).unwrap();
            let out = copy_pixels(&source, dw, dh).unwrap();
            for y in 0..dh {
                for x in 0..dw {
                    let (sx, sy) = expected(tag, x, y);
                    let i = ((y * dw + x) * 4) as usize;
                    assert_eq!(
                        &out[i..i + 2],
                        &[sx as u8, sy as u8],
                        "tag {tag} at ({x},{y})"
                    );
                }
            }
        }
    }
    assert!(exif_transform(1).is_none() && exif_transform(9).is_none());
}

fn fixture_gif(path: &Path) {
    let fill = |n: usize, i: u8| vec![i; n];
    write_gif(
        path,
        4,
        4,
        Some(3),
        &[
            // Full red, kept.
            GifFrame {
                left: 0,
                top: 0,
                width: 4,
                height: 4,
                indices: fill(16, 1),
                delay_cs: 10,
                disposal: 1,
            },
            // Green 2x2 at (1,1), then restored to background; delay 0 gets the minimum.
            GifFrame {
                left: 1,
                top: 1,
                width: 2,
                height: 2,
                indices: fill(4, 2),
                delay_cs: 0,
                disposal: 2,
            },
            // Blue 2x2 at (2,2) with a transparent top-left pixel, then restored to previous.
            GifFrame {
                left: 2,
                top: 2,
                width: 2,
                height: 2,
                indices: vec![0, 3, 3, 3],
                delay_cs: 5,
                disposal: 3,
            },
            // White 1x1 at (0,0).
            GifFrame {
                left: 0,
                top: 0,
                width: 1,
                height: 1,
                indices: fill(1, 4),
                delay_cs: 20,
                disposal: 1,
            },
        ],
    );
}

const RED: [u8; 4] = [0, 0, 255, 255];
const GREEN: [u8; 4] = [0, 255, 0, 255];
const BLUE: [u8; 4] = [255, 0, 0, 255];
const WHITE: [u8; 4] = [255, 255, 255, 255];
const CLEAR: [u8; 4] = [0, 0, 0, 0];

#[test]
fn gif_frames_compose_with_rects_and_disposal() {
    let dir = TempDir::new("gif");
    let file = dir.path("anim.gif");
    fixture_gif(&file);
    let img = load(&file).unwrap();
    assert_eq!((img.width, img.height, img.frames.len()), (4, 4, 4));
    assert!(img.is_animated());
    assert_eq!(img.loop_count, Some(3));
    let delays: Vec<_> = img.frames.iter().map(|f| f.delay.as_millis()).collect();
    assert_eq!(delays, [100, 100, 50, 200]);

    let hole = |x, y| (1..=2).contains(&x) && (1..=2).contains(&y);
    let expect: [&dyn Fn(u32, u32) -> [u8; 4]; 4] = [
        &|_, _| RED,
        &|x, y| if hole(x, y) { GREEN } else { RED },
        &|x, y| match (x, y) {
            (3, 2) | (2, 3) | (3, 3) => BLUE,
            _ if hole(x, y) => CLEAR,
            _ => RED,
        },
        &|x, y| match (x, y) {
            (0, 0) => WHITE,
            _ if hole(x, y) => CLEAR,
            _ => RED,
        },
    ];
    for (f, want) in expect.iter().enumerate() {
        for y in 0..4 {
            for x in 0..4 {
                assert_eq!(pixel(&img, f, x, y), want(x, y), "frame {f} at ({x},{y})");
            }
        }
    }
}

#[test]
fn gif_without_loop_block_reports_none() {
    let dir = TempDir::new("gif-noloop");
    let file = dir.path("one.gif");
    write_gif(
        &file,
        2,
        2,
        None,
        &[GifFrame {
            left: 0,
            top: 0,
            width: 2,
            height: 2,
            indices: vec![1; 4],
            delay_cs: 1,
            disposal: 0,
        }],
    );
    let img = load(&file).unwrap();
    assert_eq!((img.frames.len(), img.loop_count), (1, None));
    assert_eq!(img.frames[0].delay, MIN_GIF_DELAY);
    assert_eq!(pixel(&img, 0, 1, 1), RED);
}

#[test]
fn gif_cap_scales_every_frame() {
    let dir = TempDir::new("gif-cap");
    let file = dir.path("anim.gif");
    fixture_gif(&file);
    let img = load_capped(&file, Some(SizeCap::Fit(2, 2))).unwrap();
    assert_eq!((img.width, img.height, img.frames.len()), (2, 2, 4));
    assert!(img.frames.iter().all(|f| f.pixels.len() == 2 * 2 * 4));
    assert_eq!(pixel(&img, 0, 0, 0), RED);
}

#[test]
fn caps_downscale_but_never_upscale() {
    let dir = TempDir::new("cap");
    let file = dir.path("big.png");
    write_bgra(
        &file,
        &GUID_ContainerFormatPng,
        64,
        32,
        &solid(64, 32, |_, _| px(1, 2, 3, 255)),
        None,
    );
    let size = |cap| {
        let img = load_capped(&file, cap).unwrap();
        assert_eq!(
            img.frames[0].pixels.len(),
            img.stride() * img.height as usize
        );
        (img.width, img.height)
    };
    assert_eq!(size(None), (64, 32));
    assert_eq!(size(Some(SizeCap::Fit(16, 16))), (16, 8));
    assert_eq!(size(Some(SizeCap::Fill(16, 16))), (32, 16));
    assert_eq!(size(Some(SizeCap::Fit(1000, 1000))), (64, 32));
    assert_eq!(size(Some(SizeCap::Fill(1000, 10))), (64, 32));
    let img = load_capped(&file, Some(SizeCap::Fit(16, 16))).unwrap();
    assert!(close(pixel(&img, 0, 8, 4), px(1, 2, 3, 255), 1));
}

#[test]
fn capped_size_rounds_and_stays_positive() {
    assert_eq!(
        capped_size(7680, 4320, Some(SizeCap::Fit(2560, 1440))),
        (2560, 1440)
    );
    assert_eq!(
        capped_size(4000, 3000, Some(SizeCap::Fill(2560, 1440))),
        (2560, 1920)
    );
    assert_eq!(capped_size(10000, 1, Some(SizeCap::Fit(10, 10))), (10, 1));
}

#[test]
fn missing_file_is_not_found() {
    let dir = TempDir::new("missing");
    match load(dir.path("nope.png")) {
        Err(ImageError::NotFound(p)) => assert!(p.ends_with("nope.png")),
        other => panic!("expected NotFound, got {other:?}"),
    }
    assert!(
        matches!(load(&dir.0), Err(ImageError::NotFound(_))),
        "a directory is not an image"
    );
}

#[test]
fn garbage_file_is_unsupported() {
    let dir = TempDir::new("garbage");
    let file = dir.path("junk.png");
    std::fs::write(&file, b"definitely not an image, just some text bytes").unwrap();
    let err = load(&file).unwrap_err();
    assert!(matches!(err, ImageError::Unsupported(_)), "{err:?}");
    assert!(err.to_string().contains("unsupported"));
}

#[test]
fn truncated_png_is_an_error_not_a_panic() {
    let dir = TempDir::new("truncated");
    let good = dir.path("good.png");
    write_bgra(
        &good,
        &GUID_ContainerFormatPng,
        32,
        32,
        &solid(32, 32, |x, y| px(x as u8, y as u8, 0, 255)),
        None,
    );
    let bytes = std::fs::read(&good).unwrap();
    let bad = dir.path("bad.png");
    std::fs::write(&bad, &bytes[..bytes.len() / 2]).unwrap();
    let err = load(&bad).unwrap_err();
    assert!(
        matches!(err, ImageError::Decode { .. } | ImageError::Unsupported(_)),
        "{err:?}"
    );
}

#[test]
fn webp_decodes_or_reports_unsupported() {
    // Minimal 1x1 lossless WebP (VP8L) of an opaque pixel; WIC has no WebP encoder to make one.
    const WEBP: [u8; 34] = [
        0x52, 0x49, 0x46, 0x46, 0x1a, 0x00, 0x00, 0x00, 0x57, 0x45, 0x42, 0x50, 0x56, 0x50, 0x38,
        0x4c, 0x0d, 0x00, 0x00, 0x00, 0x2f, 0x00, 0x00, 0x00, 0x10, 0x07, 0x10, 0x11, 0x11, 0x88,
        0x88, 0xfe, 0x07, 0x00,
    ];
    let dir = TempDir::new("webp");
    let file = dir.path("one.webp");
    std::fs::write(&file, WEBP).unwrap();
    match load(&file) {
        Ok(img) => assert_eq!((img.width, img.height, img.frames.len()), (1, 1, 1)),
        Err(ImageError::Unsupported(_)) => {}
        Err(e) => panic!("WebP codec present but decoding failed: {e}"),
    }
}

#[test]
fn works_from_an_sta_thread() {
    let dir = TempDir::new("sta");
    let file = dir.path("a.png");
    write_bgra(
        &file,
        &GUID_ContainerFormatPng,
        2,
        2,
        &solid(2, 2, |_, _| px(9, 9, 9, 255)),
        None,
    );
    std::thread::spawn(move || {
        use windows::Win32::System::Com::COINIT_APARTMENTTHREADED;
        // SAFETY: initialise this fresh thread as STA, balanced below.
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap() };
        let img = load(&file).unwrap();
        assert_eq!(pixel(&img, 0, 1, 1), px(9, 9, 9, 255));
        // SAFETY: balances the CoInitializeEx above.
        unsafe { CoUninitialize() };
    })
    .join()
    .unwrap();
}

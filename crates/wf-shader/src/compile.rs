//! `D3DCompile` (d3dcompiler_47.dll, shipped with Windows) and the on-disk bytecode cache.

use crate::{ShaderError, TRANSLATOR_VERSION, TranslateOptions, Translated};
use std::path::{Path, PathBuf};
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::ID3DBlob;
use windows::core::PCSTR;

const OPTIMIZATION_LEVEL3: u32 = 1 << 15;
const CACHE_MAGIC: &[u8; 4] = b"WFSC";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bytecode {
    pub vertex: Vec<u8>,
    pub pixel: Vec<u8>,
}

#[derive(Clone, Debug)]
pub struct Program {
    pub translated: Translated,
    pub bytecode: Bytecode,
    /// True when the bytecode came from the disk cache.
    pub from_cache: bool,
}

fn blob_bytes(blob: &ID3DBlob) -> Vec<u8> {
    // SAFETY: the blob owns `GetBufferSize()` readable bytes at `GetBufferPointer()` for its lifetime,
    // and we copy them out while holding the reference.
    unsafe { std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize()).to_vec() }
}

fn compile_stage(src: &str, entry: &str, target: &str, stage: &'static str) -> Result<Vec<u8>, ShaderError> {
    let entry_c = format!("{entry}\0");
    let target_c = format!("{target}\0");
    let mut code: Option<ID3DBlob> = None;
    let mut errors: Option<ID3DBlob> = None;
    // SAFETY: source pointer/length describe `src`; the name/entry/target strings are NUL-terminated
    // and outlive the call; out-pointers are valid `Option<ID3DBlob>` slots.
    let r = unsafe {
        D3DCompile(
            src.as_ptr().cast(),
            src.len(),
            PCSTR(c"wf-shader".as_ptr().cast()),
            None,
            None,
            PCSTR(entry_c.as_ptr()),
            PCSTR(target_c.as_ptr()),
            OPTIMIZATION_LEVEL3,
            0,
            &mut code,
            Some(&mut errors),
        )
    };
    match (r, code) {
        (Ok(()), Some(c)) => Ok(blob_bytes(&c)),
        (r, _) => {
            let log = errors.map(|e| String::from_utf8_lossy(&blob_bytes(&e)).trim_end_matches('\0').to_owned());
            Err(ShaderError::Compile { stage, log: log.unwrap_or_else(|| format!("{r:?}")) })
        }
    }
}

/// Compiles translated HLSL to `vs_5_0` / `ps_5_0` bytecode.
pub fn compile(t: &Translated) -> Result<Bytecode, ShaderError> {
    Ok(Bytecode {
        vertex: compile_stage(&t.vertex_hlsl, "wf_vs_main", "vs_5_0", "vertex")?,
        pixel: compile_stage(&t.pixel_hlsl, "wf_ps_main", "ps_5_0", "pixel")?,
    })
}

/// Disk cache of compiled bytecode keyed by a hash of the generated HLSL (which already embeds
/// the source, includes and combo values) plus [`TRANSLATOR_VERSION`].
#[derive(Clone, Debug)]
pub struct ShaderCache {
    dir: PathBuf,
}

impl ShaderCache {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        ShaderCache { dir: dir.into() }
    }

    /// `%LOCALAPPDATA%\wallpaper-frame\shader-cache`.
    pub fn default_dir() -> PathBuf {
        std::env::var_os("LOCALAPPDATA").map_or_else(std::env::temp_dir, PathBuf::from).join("wallpaper-frame").join("shader-cache")
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Cache key (hex) for a translation.
    pub fn key(t: &Translated) -> String {
        let mut h = Fnv::default();
        h.write(&TRANSLATOR_VERSION.to_le_bytes());
        h.write(t.vertex_hlsl.as_bytes());
        h.write(&[0]);
        h.write(t.pixel_hlsl.as_bytes());
        format!("{:016x}", h.0)
    }

    /// Translates, then loads bytecode from the cache or compiles and stores it.
    pub fn program(&self, vertex: &str, fragment: &str, opts: &TranslateOptions) -> Result<Program, ShaderError> {
        let translated = crate::translate(vertex, fragment, opts)?;
        let path = self.dir.join(format!("{}.bin", Self::key(&translated)));
        if let Some(bytecode) = std::fs::read(&path).ok().as_deref().and_then(decode) {
            return Ok(Program { translated, bytecode, from_cache: true });
        }
        let bytecode = compile(&translated)?;
        // a failed cache write only costs a recompile next time
        let _ = std::fs::create_dir_all(&self.dir).and_then(|()| {
            let tmp = path.with_extension(format!("tmp{}", std::process::id()));
            std::fs::write(&tmp, encode(&bytecode))?;
            std::fs::rename(&tmp, &path)
        });
        Ok(Program { translated, bytecode, from_cache: false })
    }
}

fn encode(b: &Bytecode) -> Vec<u8> {
    let mut v = Vec::with_capacity(12 + b.vertex.len() + b.pixel.len());
    v.extend_from_slice(CACHE_MAGIC);
    v.extend_from_slice(&(b.vertex.len() as u32).to_le_bytes());
    v.extend_from_slice(&(b.pixel.len() as u32).to_le_bytes());
    v.extend_from_slice(&b.vertex);
    v.extend_from_slice(&b.pixel);
    v
}

fn decode(d: &[u8]) -> Option<Bytecode> {
    if d.get(..4)? != CACHE_MAGIC {
        return None;
    }
    let vl = u32::from_le_bytes(d.get(4..8)?.try_into().ok()?) as usize;
    let pl = u32::from_le_bytes(d.get(8..12)?.try_into().ok()?) as usize;
    if d.len() != 12 + vl + pl {
        return None;
    }
    Some(Bytecode { vertex: d[12..12 + vl].to_vec(), pixel: d[12 + vl..].to_vec() })
}

/// FNV-1a 64: stable across Rust versions, unlike `DefaultHasher`.
struct Fnv(u64);

impl Default for Fnv {
    fn default() -> Self {
        Fnv(0xcbf2_9ce4_8422_2325)
    }
}

impl Fnv {
    fn write(&mut self, bytes: &[u8]) {
        for b in bytes {
            self.0 ^= u64::from(*b);
            self.0 = self.0.wrapping_mul(0x0100_0000_01b3);
        }
    }
}

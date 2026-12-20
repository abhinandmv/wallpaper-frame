use std::fmt;

pub type Result<T> = std::result::Result<T, AssetError>;

/// Everything that can go wrong while reading an asset.
#[derive(Debug)]
pub enum AssetError {
    Io(std::io::Error),
    /// The data ended before `what` could be read.
    Truncated { what: &'static str, offset: usize },
    /// The leading tag is not the one this reader understands.
    BadMagic { expected: &'static str, found: String },
    /// Right kind of file, but a version we do not know the layout of.
    UnsupportedVersion { tag: String },
    /// An archive entry name that could escape the extraction directory.
    UnsafePath(String),
    /// An archive entry pointing outside the file.
    EntryOutOfBounds { name: String },
    /// A `.tex` pixel format id we cannot decode.
    UnsupportedFormat(u32),
    /// Vertex attribute bits we do not know the size of.
    UnknownVertexFlags { flags: u32, unknown: u32 },
    /// Corrupt LZ4 block.
    Lz4(&'static str),
    /// Structurally invalid data.
    Invalid(String),
}

impl fmt::Display for AssetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "i/o error: {e}"),
            Self::Truncated { what, offset } => write!(f, "data ends at byte {offset} while reading {what}"),
            Self::BadMagic { expected, found } => write!(f, "expected {expected} header, found {found:?}"),
            Self::UnsupportedVersion { tag } => write!(f, "unsupported version {tag}"),
            Self::UnsafePath(p) => write!(f, "unsafe entry path {p:?}"),
            Self::EntryOutOfBounds { name } => write!(f, "entry {name:?} points outside the archive"),
            Self::UnsupportedFormat(id) => write!(f, "unsupported format {id}"),
            Self::UnknownVertexFlags { flags, unknown } => {
                write!(f, "unknown vertex flag bits {unknown:#x} in {flags:#x}")
            }
            Self::Lz4(why) => write!(f, "corrupt lz4 block: {why}"),
            Self::Invalid(why) => write!(f, "invalid data: {why}"),
        }
    }
}

impl std::error::Error for AssetError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<std::io::Error> for AssetError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

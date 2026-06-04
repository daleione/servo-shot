//! The crate's single error type. Every fallible operation returns
//! [`Result<T>`], i.e. `Result<T, Error>`. Each variant carries exactly the
//! context the old `anyhow` messages did, so the human-facing text is unchanged
//! — the difference is that the set of failure modes is now an explicit, hand-
//! written enum the compiler can check, rather than a type-erased box.

use std::fmt;

/// A `Result` whose error is this crate's [`Error`].
pub type Result<T, E = Error> = std::result::Result<T, E>;

/// Everything that can go wrong while rendering a page to an image.
pub enum Error {
    /// Building the `SoftwareRenderingContext` failed. The underlying
    /// `surfman` error does not implement [`std::error::Error`], so it is
    /// captured as its debug text.
    RenderingContext(String),

    /// A TARGET (URL or file) is required outside `--serve` mode but none was
    /// given on the command line.
    MissingTarget,

    /// The `target` argument was neither a usable URL nor an existing file
    /// (the message says which way it failed).
    InvalidTarget(String),

    /// Reading the rendered pixels back from the rendering context returned no
    /// image.
    Readback(&'static str),

    /// The render timed out before a single frame was painted.
    Timeout { secs: u64, loaded: bool },

    /// An I/O operation failed; `doing` names what was attempted.
    Io {
        doing: String,
        source: std::io::Error,
    },

    /// Encoding the screenshot to the chosen output format failed.
    Encode(image::ImageError),
}

impl Error {
    /// Wrap an [`std::io::Error`] with a description of the operation that
    /// failed (e.g. `Error::io("creating shot.png", e)`).
    pub(crate) fn io(doing: impl Into<String>, source: std::io::Error) -> Self {
        Error::Io {
            doing: doing.into(),
            source,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::RenderingContext(s) => write!(f, "creating SoftwareRenderingContext: {s}"),
            Error::MissingTarget => {
                write!(f, "a TARGET (URL or file) is required unless --serve is set")
            }
            Error::InvalidTarget(s) => write!(f, "{s}"),
            Error::Readback(s) => write!(f, "{s}"),
            Error::Timeout { secs, loaded } => {
                write!(f, "timed out after {secs}s with no painted frames (loaded={loaded})")
            }
            Error::Io { doing, source } => write!(f, "{doing}: {source}"),
            Error::Encode(e) => write!(f, "encoding screenshot: {e}"),
        }
    }
}

// Debug mirrors Display so that returning `Result<(), Error>` from `main`
// prints a clean one-line message on exit instead of the struct dump a derived
// `Debug` would produce.
impl fmt::Debug for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Io { source, .. } => Some(source),
            Error::Encode(e) => Some(e),
            _ => None,
        }
    }
}

impl From<image::ImageError> for Error {
    fn from(e: image::ImageError) -> Self {
        Error::Encode(e)
    }
}

//! The command-line surface.
//!
//! `servo-shot` has two modes:
//!   - **one-shot** (the default, no subcommand): render a single TARGET. Its
//!     options live in [`ShotArgs`].
//!   - **`serve`** (a subcommand): run as a daemon reading JSON render requests
//!     on stdin, optionally across an N-process worker pool. Its options live in
//!     [`ServeArgs`]; per-request render parameters arrive as JSON (see
//!     [`crate::request::RenderReq`]).

use clap::{Args, Parser, Subcommand};

/// Render web pages to images with the Servo engine.
#[derive(Parser, Debug)]
#[command(author, version, about)]
// With no subcommand, the flattened one-shot args below are parsed; when the
// `serve` subcommand is used, those args are not (and must not be required).
#[command(args_conflicts_with_subcommands = true)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Option<Command>,

    #[command(flatten)]
    pub shot: ShotArgs,
}

#[derive(Subcommand, Debug)]
pub enum Command {
    /// Run as a daemon: read one JSON render request per line on stdin, write
    /// one JSON result per line on stdout. Use --workers to render in parallel.
    Serve(ServeArgs),
}

/// Options for the `serve` daemon / worker pool.
#[derive(Args, Debug)]
pub struct ServeArgs {
    /// Number of parallel worker processes, each a separate engine. With N>1,
    /// results come back in completion order, not input order — add an "id"
    /// field to each request and it is echoed back to correlate. Each engine is
    /// heavy, so size this by available memory rather than core count.
    #[arg(long, default_value_t = 1)]
    pub workers: usize,

    /// Recycle a worker after this many renders to bound memory growth
    /// (0 = unlimited).
    #[arg(long, default_value_t = 0)]
    pub max_renders: u64,
}

/// Options for a one-shot render (the default mode, no subcommand).
#[derive(Args, Debug)]
pub struct ShotArgs {
    /// URL (https://…) or path to a local HTML file.
    pub target: Option<String>,

    /// Output file path. The format is chosen from the extension:
    /// .png .jpg/.jpeg .webp .qoi .bmp.
    #[arg(short, long, default_value = "shot.png")]
    pub out: String,

    /// Viewport width in physical pixels.
    #[arg(long, default_value_t = 1280)]
    pub width: u32,

    /// Viewport height in physical pixels.
    #[arg(long, default_value_t = 800)]
    pub height: u32,

    /// HiDPI / device-pixel-ratio to report to the page.
    #[arg(long, default_value_t = 1.0)]
    pub dpr: f32,

    /// Hard timeout (seconds): capture whatever has painted once this elapses,
    /// or fail if nothing has.
    #[arg(long, default_value_t = 60)]
    pub timeout_secs: u64,

    /// Soft wait (seconds): if the page has painted but not signalled it
    /// finished loading, capture a best-effort screenshot once this elapses
    /// instead of waiting for the hard timeout.
    #[arg(long, default_value_t = 15)]
    pub load_wait_secs: u64,

    /// Extra settle time (milliseconds) after the page is ready, to let any
    /// late frames land before capturing.
    #[arg(long, default_value_t = 150)]
    pub settle_ms: u64,

    /// Capture once the page has painted and then stayed idle (no new frame)
    /// for this long (milliseconds).
    #[arg(long, default_value_t = 1200)]
    pub quiet_ms: u64,

    /// Capture only the initial viewport instead of the full scrollable page.
    #[arg(long, default_value_t = false)]
    pub viewport_only: bool,

    /// Cap the full-page height in physical pixels (0 = no cap).
    #[arg(long, default_value_t = 20000)]
    pub max_height: u32,

    /// Cap the auto-fitted width in physical pixels (0 = no cap).
    #[arg(long, default_value_t = 4000)]
    pub max_width: u32,

    /// Keep the viewport width exactly at --width instead of growing it to fit
    /// content that overflows horizontally.
    #[arg(long, default_value_t = false)]
    pub exact_width: bool,

    /// Fit the image tightly to the content's own width and height (e.g. crop a
    /// centered card to itself), instead of the full --width viewport. Mutually
    /// exclusive with --exact-width, which wins if both are set.
    #[arg(long, default_value_t = false)]
    pub fit_content: bool,

    /// Print a per-stage timing breakdown to stderr.
    #[arg(long, default_value_t = false)]
    pub timings: bool,

    /// Let the engine decide when the page is ready and capture with no fixed
    /// settle delay — faster on well-behaved pages, falls back to a best-effort
    /// capture on timeout. Ignores --settle-ms / --quiet-ms / --load-wait-secs.
    #[arg(long, default_value_t = false)]
    pub ready_capture: bool,

    /// Lossy quality (1-100) for JPEG/WebP output. Ignored for the lossless
    /// formats (PNG/QOI/BMP).
    #[arg(long, default_value_t = 90)]
    pub quality: u8,
}

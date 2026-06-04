//! The command-line surface. [`Args`] is parsed once in `main` and either
//! drives a single one-shot render or, with `--serve`, starts the daemon loop
//! (where each request's parameters arrive as JSON instead — see
//! [`crate::request::RenderReq`]).

use clap::Parser;

/// Render a web page to a PNG, using the Servo engine.
#[derive(Parser, Debug)]
#[command(author, version, about)]
pub struct Args {
    /// URL (https://…) or path to a local HTML file. Required for a one-shot
    /// render; ignored (and may be omitted) in `--serve` mode, where each
    /// request carries its own `target`.
    pub target: Option<String>,

    /// Output file path.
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

    /// Hard cap (seconds). After this we capture whatever has painted,
    /// or error out if not a single frame was produced.
    #[arg(long, default_value_t = 60)]
    pub timeout_secs: u64,

    /// Soft load wait (seconds). If `LoadStatus::Complete` never fires
    /// (common on heavy SPAs with hung sub-resources or uncaught JS
    /// errors) but the page has already painted, capture a best-effort
    /// screenshot once this elapses instead of stalling to the hard cap.
    #[arg(long, default_value_t = 15)]
    pub load_wait_secs: u64,

    /// Quiet settle time (milliseconds) after the page is considered
    /// ready, to let in-flight frames land before reading pixels. A
    /// post-resize frame is already gated for separately, so this is
    /// just margin; 150ms is plenty for static pages. Raise it if a
    /// page paints late content right after load.
    #[arg(long, default_value_t = 150)]
    pub settle_ms: u64,

    /// Render-idle threshold (milliseconds). Once the page has painted
    /// and then produced NO new frame for this long, it's treated as
    /// done and captured immediately — even if `LoadStatus::Complete`
    /// never fires. This is the fast path: it avoids waiting the full
    /// `--load-wait-secs` on pages that quietly finish (most of them).
    /// Raise it if dynamic content is captured too early.
    #[arg(long, default_value_t = 1200)]
    pub quiet_ms: u64,

    /// Capture only the initial viewport instead of the full scrollable
    /// page height. By default servo-shot measures the document height
    /// and grows the viewport so the whole page is in the screenshot.
    #[arg(long, default_value_t = false)]
    pub viewport_only: bool,

    /// Safety cap on the full-page height in physical pixels. Pages
    /// taller than this are clamped (a huge software-rendered buffer
    /// can exhaust memory). 0 disables the cap.
    #[arg(long, default_value_t = 20000)]
    pub max_height: u32,

    /// Safety cap on the auto-fitted width in physical pixels. By
    /// default servo-shot grows the viewport width to fit content that
    /// overflows horizontally (fixed-width pages, slides, `<meta
    /// viewport width=...>`); responsive pages already fit `--width`, so
    /// they are unaffected. 0 disables the cap.
    #[arg(long, default_value_t = 4000)]
    pub max_width: u32,

    /// Keep the viewport width exactly at `--width` instead of growing
    /// it to fit overflowing content (e.g. to capture a responsive page
    /// at a specific narrow width).
    #[arg(long, default_value_t = false)]
    pub exact_width: bool,

    /// Fit the image tightly to the content's own width (and height) instead of
    /// the `--width` viewport. A SUPERSET of the default auto-fit, so it never
    /// conflicts with it: content WIDER than the viewport still grows (like the
    /// default), while a centered `max-width` card (`margin: auto`, on <body> or
    /// an inner wrapper) SHRINKS to that card, dropping the side whitespace the
    /// default mode leaves around it. Full-bleed / genuinely full-width pages
    /// report ~= the viewport, so they are unaffected. Mutually exclusive with
    /// `--exact-width` (which wins if both are set).
    #[arg(long, default_value_t = false)]
    pub fit_content: bool,

    /// Print a per-stage timing breakdown to stderr (engine setup,
    /// wait-for-layout, measure, stabilize, read, save).
    #[arg(long, default_value_t = false)]
    pub timings: bool,

    /// Capture via `WebView::take_screenshot` instead of the fixed-delay
    /// stabilization heuristic. Servo then decides readiness itself —
    /// firing the capture the instant `load` fired, render-blocking
    /// resources cleared, all images displayed, all web fonts loaded,
    /// `reftest-wait`/`test-wait` removed, and the rendering is
    /// up-to-date — with NO `settle_ms`/`quiet_ms` fixed wait. This is
    /// faster on well-behaved pages (designed share-images, cached
    /// fonts). The catch: that readiness may never arrive on a hung SPA
    /// or a never-firing `load`, so we race it against `--timeout-secs`
    /// and fall back to a best-effort capture on timeout. `--settle-ms`,
    /// `--quiet-ms` and `--load-wait-secs` are ignored in this mode.
    #[arg(long, default_value_t = false)]
    pub ready_capture: bool,

    /// Lossy quality (1-100) for JPEG/WebP output. Ignored for the
    /// lossless formats (PNG/QOI/BMP). The output format is chosen from
    /// the `--out` extension: .png .jpg/.jpeg .webp .qoi .bmp.
    #[arg(long, default_value_t = 90)]
    pub quality: u8,

    /// Run as a long-lived daemon instead of rendering once and exiting.
    ///
    /// The expensive engine setup — `SoftwareRenderingContext` (~60ms of
    /// surfman/EGL/llvmpipe init) and the `Servo` instance — is paid ONCE at
    /// startup, then amortized across every render. The process reads one JSON
    /// render request per line on stdin (fields mirror the CLI flags: `target`,
    /// `out`, `width`, `height`, `dpr`, `viewport_only`, `max_height`,
    /// `max_width`, `exact_width`, `quality`, `ready_capture`, `timeout_secs`,
    /// `load_wait_secs`, `settle_ms`, `quiet_ms`, `timings`) and, per request,
    /// writes one JSON status line to stdout: `{"ok":true,"width":W,"height":H}`
    /// or `{"ok":false,"error":"…"}`. Diagnostics go to stderr. Each request
    /// reuses the shared `WebView` via `load()`, with per-render delegate state
    /// reset so renders stay isolated. `target` and `out` are required per
    /// request. EOF on stdin exits cleanly.
    #[arg(long, default_value_t = false)]
    pub serve: bool,

    /// In `--serve` mode, exit cleanly after this many renders so a supervising
    /// pool can respawn a fresh process and bound any long-run memory growth on
    /// the Servo side. 0 = unlimited.
    #[arg(long, default_value_t = 0)]
    pub serve_max_renders: u64,
}

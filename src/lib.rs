//! servo-shot: render a URL or local HTML file to a PNG using the
//! `servo` embedding crate (tracking the monthly releases; currently
//! v0.2.0, the April 2026 drop — each release is a breaking version bump).
//!
//! Usage:
//!
//!     servo-shot https://example.com
//!     servo-shot ./page.html --out page.png --width 1280 --height 800
//!
//! The flow (cross-checked against `servo`'s own integration tests in
//! `tests/webview.rs` / `tests/common/mod.rs`):
//!
//! 1. Build a `SoftwareRenderingContext` of the viewport size. Software
//!    GL means no GPU, no X server — which is exactly what we want for
//!    headless / CI / server-side screenshot rendering.
//! 2. Spin up a `Servo` via `ServoBuilder` with an empty proxy
//!    preference (avoids the default system-proxy lookup).
//! 3. Create a `WebView` pointed at the URL. The delegate must forward
//!    `notify_new_frame_ready` to `webview.paint()` — this is the
//!    contract Servo expects, without it the compositor never actually
//!    draws (the public tests do exactly this).
//! 4. Phase 1 — grow the viewport to the full document size (measure
//!    `scrollWidth`/`scrollHeight`, resize once), so the screenshot covers
//!    the whole page and not just the initial viewport.
//! 5. Phase 2 — capture, by one of two strategies (see `capture_when_ready`
//!    vs `capture_via_stabilize`):
//!      * `--ready-capture` hands readiness to Servo via
//!        `webview.take_screenshot(None, cb)`, which fires only once `load`
//!        fired, render-blocking `<link>`s / web fonts / images are in,
//!        `reftest-wait`/`test-wait` are cleared, and the pipeline is
//!        up-to-date — no fixed settle delay. Fastest, but a page that never
//!        reaches readiness would hang, so it is raced against a hard timeout.
//!      * the default is a self-managed stabilization heuristic: it never
//!        hard-blocks on `LoadStatus::Complete` (many real pages never fire
//!        it), settles for a fixed window, and best-efforts on timeout.
//!
//!    Either way, the final `RgbaImage` is saved as PNG (or jpg/webp/…).
//!
//! ## Module layout
//!
//! The crate is split so each concern can be iterated on independently:
//!
//!   - [`cli`]      — the `Args` command-line surface.
//!   - [`request`]  — `RenderReq`, the per-render parameters (CLI or JSON).
//!   - [`engine`]   — the expensive, page-independent setup + `--serve` loop.
//!   - [`render`]   — the one-shot render orchestration (sizing + dispatch).
//!   - [`capture`]  — the two pixel-capture strategies.
//!   - [`delegate`] — the `WebViewDelegate` that drives the compositor.
//!   - [`output`]   — encoding the final image to disk.
//!   - [`target`]   — resolving a URL / local-file argument to a `Url`.

mod capture;
mod cli;
mod delegate;
mod engine;
mod error;
mod output;
mod pool;
mod render;
mod request;
mod target;

pub use cli::Cli;
pub use error::{Error, Result};

use std::time::Instant;

use cli::{Command, ServeArgs, ShotArgs};
use engine::{serve_loop, Engine};
use render::render_once;
use request::RenderReq;

/// Top-level entry point shared by the `servo-shot` binary. Dispatches to the
/// `serve` daemon / worker pool or a single one-shot render.
pub fn run(cli: Cli) -> Result<()> {
    match cli.command {
        Some(Command::Serve(serve)) => run_serve(serve),
        None => run_one_shot(cli.shot),
    }
}

/// `serve`: either a single in-process engine (`--workers 1`, the default) or,
/// for `--workers N`, the N-process pool (see [`pool`]).
fn run_serve(serve: ServeArgs) -> Result<()> {
    if serve.workers > 1 {
        return pool::run_pool(serve.workers, serve.max_renders);
    }

    // Single in-process engine. Each request resizes the viewport to its own
    // size, so the initial dimensions here are just a placeholder (the same
    // 1280x800 defaults a one-shot render starts from).
    let engine = Engine::new(1280, 800)?;
    serve_loop(
        &engine.servo,
        &engine.rendering_context,
        &engine.webview,
        &engine.delegate,
        serve.max_renders,
    )
}

/// One-shot: build the engine, render the single CLI-described request, and
/// exit. Setup laps flow into the `--timings` breakdown.
fn run_one_shot(shot: ShotArgs) -> Result<()> {
    let t_program = Instant::now();
    let engine = Engine::new(shot.width, shot.height)?;
    let target = shot.target.clone().ok_or(Error::MissingTarget)?;
    let req = RenderReq::from_args(&shot, target);
    render_once(
        &engine.servo,
        &engine.rendering_context,
        &engine.webview,
        &engine.delegate,
        &req,
        &engine.setup_laps,
        t_program,
    )?;
    Ok(())
}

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
mod render;
mod request;
mod target;

pub use cli::Args;
pub use error::{Error, Result};

use std::time::Instant;

use engine::{serve_loop, Engine};
use render::render_once;
use request::RenderReq;

/// Top-level entry point shared by the `servo-shot` binary. Builds the
/// expensive engine once, then dispatches to either the `--serve` daemon loop
/// or a single one-shot render described by the CLI args.
pub fn run(args: Args) -> Result<()> {
    let t_program = Instant::now();

    // Build the expensive, page-independent engine once (see [`Engine`]). In
    // `--serve` mode this setup is amortized across every render; in one-shot
    // mode it serves the single render described by the CLI args.
    let engine = Engine::new(args.width, args.height)?;

    // Daemon mode: amortize the setup above across many renders.
    if args.serve {
        return serve_loop(
            &engine.servo,
            &engine.rendering_context,
            &engine.webview,
            &engine.delegate,
            args.serve_max_renders,
        );
    }

    // One-shot: render the single request described by the CLI args, carrying
    // the setup laps into the timing breakdown so `--timings` still shows them.
    let target = args.target.clone().ok_or(Error::MissingTarget)?;
    let req = RenderReq::from_args(&args, target);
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

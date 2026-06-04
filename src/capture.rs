//! The two pixel-capture strategies and the blank-buffer guard they share:
//!
//!   - [`capture_when_ready`]    — `--ready-capture`: hand readiness to Servo
//!     via `WebView::take_screenshot`, raced against the hard deadline.
//!   - [`capture_via_stabilize`] — the default fixed-delay stabilization
//!     heuristic.
//!   - [`buffer_is_blank`]          — cheap "is the buffer still unrendered?" probe.

use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use euclid::{Box2D, Point2D};
use image::RgbaImage;
use servo::{RenderingContext, Servo, WebView};

use crate::delegate::ShotDelegate;
use crate::error::{Error, Result};

/// Readiness-driven capture (`--ready-capture`). Hands the readiness decision
/// to Servo via [`WebView::take_screenshot`], which fires the callback only once
/// the page is fully ready: `load` fired, render-blocking resources cleared, all
/// images displayed, all web fonts loaded, `reftest-wait`/`test-wait` removed,
/// and the rendering up-to-date — so there is NO fixed settle/quiet delay.
///
/// `None` rect means "the whole viewport". The viewport was already grown to the
/// full page in Phase 1, and `take_screenshot` clamps any explicit rect to the
/// viewport anyway, so `None` is both the simplest and the correct choice for a
/// full-page capture.
///
/// The catch: that readiness may never arrive (a hung SPA, a never-firing
/// `load`, a stuck sub-resource), in which case the callback never runs. So we
/// race it against `hard_deadline`; on timeout we fall back to reading whatever
/// has painted — the same best-effort behaviour as the stabilization path.
pub(crate) fn capture_when_ready(
    servo: &Servo,
    webview: &WebView,
    ctx: &Rc<dyn RenderingContext>,
    capture_w: u32,
    capture_h: u32,
    hard_deadline: Instant,
    timeout_secs: u64,
) -> Result<RgbaImage> {
    let shot: Rc<Cell<Option<RgbaImage>>> = Rc::new(Cell::new(None));
    {
        let shot = shot.clone();
        webview.take_screenshot(None, move |res| {
            // On `Err` (WebViewDoesNotExist / CouldNotReadImage) we leave the
            // slot empty and let the deadline drive the best-effort fallback.
            if let Ok(img) = res {
                shot.set(Some(img));
            }
        });
    }

    loop {
        servo.spin_event_loop();
        if let Some(img) = shot.take() {
            return Ok(img);
        }
        if Instant::now() > hard_deadline {
            eprintln!(
                "servo-shot: page never reached screenshot-readiness within {}s; \
                 capturing best-effort instead",
                timeout_secs
            );
            // Best-effort: read whatever has painted. See the note below on why
            // we must NOT call `present()` first.
            let rect = Box2D::new(
                Point2D::new(0, 0),
                Point2D::new(capture_w as i32, capture_h as i32),
            );
            return ctx
                .read_to_image(rect)
                .ok_or(Error::Readback(
                    "read_to_image returned None on best-effort fallback",
                ));
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Default capture: a fixed-delay stabilization heuristic. We do NOT hard-block
/// on `LoadStatus::Complete` — many real pages never fire it. Capture on the
/// FIRST of:
///
///   A. Complete fired, then quiet `settle_ms` passed.
///   B. Painted, then render-idle for `quiet_ms` (fast path).
///   C. `load_wait_secs` elapsed with a frame → best-effort.
///   D. Hard `timeout_secs` cap; capture if any frame, else fail.
///
/// `gate_frames` makes A/B/C wait for a frame painted AFTER the resize, so a
/// full-page capture never reads the old, short buffer. For `--viewport-only`
/// (no resize) it stays 0, i.e. "any painted frame", which is what static idle
/// pages need.
///
/// BLANK GUARD: "no new frames" can mean "done rendering" OR "still blocked on a
/// render-blocking remote resource" (e.g. a remote `<link rel=stylesheet>` / web
/// font — Servo holds the first paint until it loads). The idle path would
/// otherwise capture a blank white buffer. So before accepting an idle /
/// best-effort capture, we peek at the buffer; if it is still blank we keep
/// waiting (until content appears, load completes, or `load_wait_secs` runs out)
/// instead of saving nothing.
#[allow(clippy::too_many_arguments)]
pub(crate) fn capture_via_stabilize(
    servo: &Servo,
    ctx: &Rc<dyn RenderingContext>,
    delegate: &ShotDelegate,
    capture_w: u32,
    capture_h: u32,
    gate_frames: u32,
    start: Instant,
    hard_deadline: Instant,
    soft_wait: Duration,
    settle: Duration,
    quiet: Duration,
    timeout_secs: u64,
    load_wait_secs: u64,
) -> Result<RgbaImage> {
    let blank_deadline = start + soft_wait;
    let mut complete_at: Option<Instant> = None;
    let mut last_frames = delegate.frames.get();
    let mut last_frame_at = Instant::now();
    let mut known_nonblank = false;
    let mut last_blank_check: Option<Instant> = None;
    loop {
        servo.spin_event_loop();

        let frames = delegate.frames.get();
        if frames != last_frames {
            last_frames = frames;
            last_frame_at = Instant::now();
        }
        if delegate.loaded.get() && complete_at.is_none() {
            complete_at = Some(Instant::now());
        }

        let fresh = frames > gate_frames;

        // Which capture condition (if any) is currently satisfied?
        //   A: loaded + settled, B: painted + render-idle (fast path),
        //   C: soft-wait best-effort fallback.
        let want = if complete_at.is_some_and(|t| t.elapsed() >= settle) && fresh {
            Some('A')
        } else if fresh && last_frame_at.elapsed() >= quiet {
            Some('B')
        } else if complete_at.is_none() && start.elapsed() >= soft_wait && fresh {
            Some('C')
        } else {
            None
        };

        if want.is_some() {
            // Guard against a still-blank buffer, re-checking at most
            // every 200ms. NOTE we do NOT short-circuit on
            // `LoadStatus::Complete`: Servo fires Complete when the
            // document has loaded, which can be well BEFORE a
            // render-blocking remote stylesheet / web font actually
            // paints — trusting it captured a blank frame. So the only
            // thing that lets us accept early is real painted content.
            let mut accept = known_nonblank || Instant::now() >= blank_deadline;
            if !accept && last_blank_check.is_none_or(|t| t.elapsed() >= Duration::from_millis(200))
            {
                last_blank_check = Some(Instant::now());
                if !buffer_is_blank(ctx, capture_w, capture_h) {
                    known_nonblank = true;
                    accept = true;
                }
            }
            if accept {
                if want == Some('C') && known_nonblank {
                    eprintln!(
                        "servo-shot: page neither completed nor went idle within {}s; \
                         capturing best-effort after {} frame(s)",
                        load_wait_secs, frames
                    );
                }
                if !known_nonblank && Instant::now() >= blank_deadline {
                    eprintln!(
                        "servo-shot: warning — page still looks blank after {}s; a \
                         render-blocking remote stylesheet or web font may have failed \
                         to load (try a higher --load-wait-secs)",
                        soft_wait.as_secs()
                    );
                }
                break;
            }
            // blank & still within budget -> keep waiting for content
        }

        // D. Hard cap.
        if Instant::now() > hard_deadline {
            if delegate.frames.get() > 0 {
                eprintln!(
                    "servo-shot: hit {}s hard timeout; capturing {} frame(s)",
                    timeout_secs,
                    delegate.frames.get()
                );
                break;
            }
            return Err(Error::Timeout {
                secs: timeout_secs,
                loaded: delegate.loaded.get(),
            });
        }

        std::thread::sleep(Duration::from_millis(1));
    }

    // NOTE: do NOT call `ctx.present()` here: for `SoftwareRenderingContext`
    // that swaps front and back buffers with `PreserveBuffer::No`, wiping the
    // buffer we just painted. The doc comment on the trait says so explicitly:
    // "once Servo renders to the context, [`read_to_image`] should return those
    // results, even before [`RenderingContext::present`] is called."
    let rect = Box2D::new(
        Point2D::new(0, 0),
        Point2D::new(capture_w as i32, capture_h as i32),
    );
    ctx.read_to_image(rect)
        .ok_or(Error::Readback("read_to_image returned None"))
}

/// Cheap "is the buffer still essentially uniform (unrendered)?" probe.
/// Reads the current pixels and samples them sparsely; returns true if
/// almost none differ from the top-left corner. Used to avoid capturing a
/// blank frame while the page is still blocked on a render-blocking
/// remote stylesheet / web font.
fn buffer_is_blank(ctx: &Rc<dyn RenderingContext>, w: u32, h: u32) -> bool {
    let rect = Box2D::new(Point2D::new(0, 0), Point2D::new(w as i32, h as i32));
    match ctx.read_to_image(rect) {
        Some(img) => {
            let raw = img.as_raw();
            if raw.len() < 4 {
                return true;
            }
            let (r0, g0, b0) = (raw[0] as i32, raw[1] as i32, raw[2] as i32);
            let (mut diff, mut n) = (0u32, 0u32);
            for px in raw.chunks_exact(4).step_by(101) {
                n += 1;
                if (px[0] as i32 - r0).abs() + (px[1] as i32 - g0).abs() + (px[2] as i32 - b0).abs()
                    > 24
                {
                    diff += 1;
                }
            }
            // blank if < 0.5% of sampled pixels differ from the corner
            diff * 200 < n
        }
        None => true,
    }
}

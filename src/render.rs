//! The one-shot render orchestration. [`render_once`] applies a [`RenderReq`] to
//! the shared engine: navigate, grow the viewport to the full document size
//! (Phase 1), capture the pixels (Phase 2, via [`crate::capture`]), and save.
//! Shared by the one-shot CLI path and the `--serve` daemon loop. The small
//! [`measure_px`] / [`measure_wh`] helpers run a JS expression and spin the
//! event loop until the result arrives.

use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use dpi::PhysicalSize;
use euclid::Scale;
use image::RgbaImage;
use servo::{JSValue, RenderingContext, Servo, WebView};

use crate::capture::{capture_via_stabilize, capture_when_ready};
use crate::delegate::ShotDelegate;
use crate::error::Result;
use crate::output::save_image;
use crate::request::RenderReq;
use crate::target::resolve_target;

/// Render a single request on an already-built engine + rendering context.
/// Shared by the one-shot CLI path and the `--serve` daemon loop. `setup_laps`
/// are timing entries measured by the caller (the one-shot path passes the
/// engine/context setup laps; the daemon passes none, since those are
/// amortized) and `t_start` anchors the `TOTAL` line.
pub(crate) fn render_once(
    servo: &Servo,
    rendering_context: &Rc<dyn RenderingContext>,
    webview: &WebView,
    delegate: &ShotDelegate,
    req: &RenderReq,
    setup_laps: &[(&'static str, Duration)],
    t_start: Instant,
) -> Result<(u32, u32)> {
    let url = resolve_target(&req.target)?;

    let mut laps: Vec<(&'static str, Duration)> = setup_laps.to_vec();
    let mut mark = Instant::now();

    // Apply this request to the shared, reused WebView: clear the previous
    // render's frame/load counters, set this request's dpr, normalize the
    // viewport to its initial size (the context may still hold the previous
    // request's full-page size), then navigate. Reusing one WebView via
    // `load()` is Servo's tested navigation path.
    delegate.reset();
    webview.set_hidpi_scale_factor(Scale::new(req.dpr));
    webview.resize(PhysicalSize::new(req.width, req.height));
    webview.load(url);
    laps.push(("  setup: navigate", mark.elapsed()));
    mark = Instant::now();

    // Timing budget shared by both phases below.
    let start = Instant::now();
    let hard_deadline = start + Duration::from_secs(req.timeout_secs);
    let soft_wait = Duration::from_secs(req.load_wait_secs);
    let settle = Duration::from_millis(req.settle_ms);
    let quiet = Duration::from_millis(req.quiet_ms);

    // Wait for THIS navigation to COMMIT before doing anything else. The reused
    // WebView still shows (and reports, via the DOM) the previous render until
    // the new page commits, so without this gate Phase 1 would measure — and
    // Phase 2 could capture — the stale page. `load()` is async; spin until the
    // URL changes to the new page, then clear any frames the old page painted
    // during teardown so "first paint" below means the new page. Bounded by
    // `soft_wait` so a load that never commits still proceeds (best-effort).
    {
        let nav_deadline = start + soft_wait;
        while Instant::now() < nav_deadline && !delegate.committed.get() {
            servo.spin_event_loop();
            std::thread::sleep(Duration::from_millis(1));
        }
        delegate.frames.set(0);
    }
    laps.push(("nav-commit", mark.elapsed()));
    mark = Instant::now();

    // Full-page sizing without rendering the page twice. In Servo the viewport
    // size IS the rendering-context size, so a screenshot only ever covers the
    // viewport; to capture the whole page we grow the viewport to the document
    // height. The trick is to split that across the two phases below:
    //
    //   Phase 1 (here) — wait only until the page has laid out enough to read
    //     its height (load fired, or first paint), measure `scrollHeight`, and
    //     resize to the full height ONCE. `scrollHeight` is the content height,
    //     independent of the viewport height, so it is already correct while the
    //     viewport is still small/cheap.
    //   Phase 2 (capture, below) — run the one and only "is it visually settled"
    //     wait, now at the final size, and capture.
    //
    // The naive approach settles fully at the initial height, THEN resizes and
    // settles again — paying the expensive stabilization wait twice.
    let mut capture_w = req.width;
    let mut capture_h = req.height;
    let mut gate_frames = 0u32; // a frame past this must land after resize
    if !req.viewport_only {
        // Phase 1: light wait — just enough layout to measure the height.
        let phase1_deadline = start + soft_wait;
        while Instant::now() < phase1_deadline {
            servo.spin_event_loop();
            if delegate.loaded.get() {
                break; // load event => static layout is final
            }
            // First paint => layout has run and the height is measurable.
            // Servo holds the first paint until render-blocking resources
            // (incl. render-blocking stylesheets / web fonts) are in, and with
            // locally-cached fonts there is no late FOUT reflow, so we can
            // measure as soon as anything paints instead of waiting a fixed
            // floor. (The final capture below still settles fully.)
            if delegate.frames.get() > 0 {
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        laps.push(("wait-for-layout", mark.elapsed()));
        mark = Instant::now();

        const SCROLL_W: &str = "Math.max(\
            document.documentElement.scrollWidth, \
            document.documentElement.offsetWidth, \
            document.body ? document.body.scrollWidth : 0, \
            document.body ? document.body.offsetWidth : 0)";
        const SCROLL_H: &str = "Math.max(\
            document.documentElement.scrollHeight, \
            document.documentElement.offsetHeight, \
            document.body ? document.body.scrollHeight : 0, \
            document.body ? document.body.offsetHeight : 0)";

        // Content width for `--fit-content`: the width of the widest element box
        // that is still narrower than the viewport. For a centered `max-width`
        // layout (`margin: auto`) — whether the constraint is on <body> or on an
        // inner wrapper/section — this finds that container's box (incl. its
        // padding/border) and ignores both the full-bleed <html>/<body> and any
        // full-width background, so the capture crops to the card, not the
        // whitespace. A genuinely full-width page reports ~= the viewport, so
        // nothing shrinks. The 0.985 cutoff treats "within ~1.5% of the viewport"
        // as full-width (avoids spurious shrink on near-full-width elements).
        const CONTENT_W: &str = "(function(){\
            if(!document.body)return 0;\
            var vw=window.innerWidth,best=0;\
            var consider=function(w){if(w>0&&w<=vw*0.985&&w>best)best=w;};\
            consider(document.body.getBoundingClientRect().width);\
            var els=document.body.getElementsByTagName('*');\
            for(var i=0;i<els.length;i++)consider(els[i].getBoundingClientRect().width);\
            return Math.round(best);\
        })()";

        // Measure WIDTH and HEIGHT in ONE JS round-trip (each round-trip costs
        // an event-loop spin worth ~10ms). `scrollWidth` is the content's
        // intrinsic width; responsive pages report ~= the viewport (no resize),
        // while fixed-width pages / slides / `<meta viewport width=N>` report
        // wider. For the common no-width-resize case this one call is all we
        // need; only when the width actually grows must we re-measure height at
        // the new width (height depends on width).
        let measure_deadline = Instant::now() + Duration::from_secs(10);
        let mut full_w = req.width;
        // Height measured at the *current* width; `None` until we have one valid
        // at the FINAL width (a width grow invalidates an earlier measurement).
        let mut css_h_at_final_width: Option<f64> = None;
        if req.exact_width {
            // Width is pinned, so the first (and only) height measurement is at
            // the final width already.
            css_h_at_final_width = Some(measure_px(servo, webview, SCROLL_H, measure_deadline));
        } else if req.fit_content {
            // Fit tightly to the content in BOTH directions — a SUPERSET of the
            // default grow-only auto-fit, so the two never disagree:
            //   - content WIDER than the viewport (overflow: fixed-width design,
            //     slide, `<meta viewport width=N>`) → GROW to `scrollWidth`,
            //     exactly what the default mode does;
            //   - content NARROWER (a centered `max-width` card) → SHRINK to that
            //     card, cropping the side whitespace the default mode leaves.
            // Height depends on the final width and the measurement was at the
            // initial viewport, so re-measure after the resize below (leave
            // css_h_at_final_width = None) unless the width turns out unchanged.
            let (css_sw, css_cw) = measure_wh(
                servo,
                webview,
                &format!("[{SCROLL_W}, {CONTENT_W}]"),
                measure_deadline,
            );
            let grow = (css_sw * req.dpr as f64).ceil() as u32;
            if grow > req.width {
                full_w = grow; // overflow → grow, same as the default auto-fit
            } else {
                let cand = (css_cw * req.dpr as f64).ceil() as u32;
                if cand > 0 {
                    full_w = cand; // centered/narrow → crop to the card
                }
            }
            if req.max_width > 0 && full_w > req.max_width {
                eprintln!(
                    "servo-shot: content width {full_w}px exceeds --max-width {}; clamping",
                    req.max_width
                );
                full_w = req.max_width;
            }
            if full_w == req.width {
                css_h_at_final_width = Some(measure_px(servo, webview, SCROLL_H, measure_deadline));
            }
        } else {
            let (css_w0, css_h0) =
                measure_wh(servo, webview, &format!("[{SCROLL_W}, {SCROLL_H}]"), measure_deadline);
            let want_w = (css_w0 * req.dpr as f64).ceil() as u32;
            full_w = want_w.max(req.width); // never below the requested width
            if req.max_width > 0 && full_w > req.max_width {
                eprintln!(
                    "servo-shot: content width {full_w}px exceeds --max-width {}; clamping",
                    req.max_width
                );
                full_w = req.max_width;
            }
            if full_w <= req.width {
                css_h_at_final_width = Some(css_h0); // no width change → height valid
            }
        }

        // If the width grew, relayout at the wider viewport and re-measure the
        // (now width-dependent) height; otherwise reuse the value above.
        let css_h = match css_h_at_final_width {
            Some(h) => h,
            None => {
                webview.resize(PhysicalSize::new(full_w, req.height));
                for _ in 0..16 {
                    servo.spin_event_loop();
                    std::thread::sleep(Duration::from_millis(1));
                }
                measure_px(servo, webview, SCROLL_H, measure_deadline)
            }
        };
        let mut full_h = (css_h * req.dpr as f64).ceil() as u32;
        // Normally floor at the requested height; with `--fit-content` we crop
        // tight to the content in BOTH dimensions, so allow a shorter image too.
        full_h = if req.fit_content {
            full_h.max(1)
        } else {
            full_h.max(req.height)
        };
        if req.max_height > 0 && full_h > req.max_height {
            eprintln!(
                "servo-shot: page height {full_h}px exceeds --max-height {}; clamping",
                req.max_height
            );
            full_h = req.max_height;
        }

        // Final single resize to the fitted (width x height), gating on a fresh
        // frame so Phase 2 reads the full-size buffer. Use `!=` (not `>`): with
        // `--fit-content` the fitted size can be SMALLER than the requested
        // viewport (cropping the centering whitespace), which must still resize.
        if full_w != req.width || full_h != req.height {
            gate_frames = delegate.frames.get();
            webview.resize(PhysicalSize::new(full_w, full_h));
            webview.paint();
            capture_w = full_w;
            capture_h = full_h;
        }
        laps.push(("measure w+h", mark.elapsed()));
        mark = Instant::now();
    }

    // Phase 2: capture the (already full-page-sized) viewport. Two strategies,
    // selected by `--ready-capture`:
    //
    //   * default        — `capture_via_stabilize`: a fixed-delay readiness
    //                       heuristic (wait for load / render-idle, settle,
    //                       blank-guard, best-effort). Robust on hung SPAs, but
    //                       pays a fixed `settle_ms`/`quiet_ms` wait.
    //   * --ready-capture — `capture_when_ready`: hand the readiness decision to
    //                       Servo via `WebView::take_screenshot`, which fires the
    //                       instant the page is ready with NO fixed delay. Faster
    //                       on well-behaved pages; falls back to best-effort on
    //                       the hard timeout.
    let buf: RgbaImage = if req.ready_capture {
        let img = capture_when_ready(
            servo,
            webview,
            rendering_context,
            capture_w,
            capture_h,
            hard_deadline,
            req.timeout_secs,
        )?;
        laps.push(("ready-capture", mark.elapsed()));
        mark = Instant::now();
        img
    } else {
        let img = capture_via_stabilize(
            servo,
            rendering_context,
            delegate,
            capture_w,
            capture_h,
            gate_frames,
            start,
            hard_deadline,
            soft_wait,
            settle,
            quiet,
            req.timeout_secs,
            req.load_wait_secs,
        )?;
        laps.push(("stabilize+read", mark.elapsed()));
        mark = Instant::now();
        img
    };

    // Save. A page screenshot is opaque, so we drop the alpha channel up front
    // (RGB = 1/4 less data to encode and a smaller file) and pick the encoder
    // from the `--out` extension.
    let rgb = image::DynamicImage::ImageRgba8(buf).into_rgb8();
    save_image(&rgb, &req.out, req.quality)?;
    laps.push(("save", mark.elapsed()));

    eprintln!("servo-shot: wrote {}x{} -> {}", capture_w, capture_h, req.out);

    if req.timings {
        eprintln!("servo-shot timings:");
        for (label, d) in &laps {
            eprintln!("  {:<22} {:>8.1} ms", label, d.as_secs_f64() * 1000.0);
        }
        eprintln!(
            "  {:<22} {:>8.1} ms",
            "TOTAL",
            t_start.elapsed().as_secs_f64() * 1000.0
        );
    }
    Ok((capture_w, capture_h))
}

/// Evaluate a JS expression that yields a number (e.g. `scrollWidth`),
/// spinning the event loop until the result arrives or `deadline` passes.
/// Returns 0.0 on timeout / non-numeric result.
fn measure_px(servo: &Servo, webview: &WebView, script: &str, deadline: Instant) -> f64 {
    let value = Rc::new(Cell::new(0.0_f64));
    let done = Rc::new(Cell::new(false));
    {
        let value = value.clone();
        let done = done.clone();
        webview.evaluate_javascript(script, move |res| {
            if let Ok(JSValue::Number(n)) = res {
                value.set(n);
            }
            done.set(true);
        });
    }
    while !done.get() {
        if Instant::now() > deadline {
            break;
        }
        servo.spin_event_loop();
        std::thread::sleep(Duration::from_millis(1));
    }
    value.get()
}

/// Like [`measure_px`] but evaluates a 2-element numeric array `[w, h]` in a
/// SINGLE event-loop round-trip. Returns `(0.0, 0.0)` on timeout / unexpected
/// shape. Used to read `scrollWidth` and `scrollHeight` together.
fn measure_wh(servo: &Servo, webview: &WebView, script: &str, deadline: Instant) -> (f64, f64) {
    let value = Rc::new(Cell::new((0.0_f64, 0.0_f64)));
    let done = Rc::new(Cell::new(false));
    {
        let value = value.clone();
        let done = done.clone();
        webview.evaluate_javascript(script, move |res| {
            if let Ok(JSValue::Array(items)) = res
                && let (Some(JSValue::Number(w)), Some(JSValue::Number(h))) =
                    (items.first(), items.get(1))
            {
                value.set((*w, *h));
            }
            done.set(true);
        });
    }
    while !done.get() {
        if Instant::now() > deadline {
            break;
        }
        servo.spin_event_loop();
        std::thread::sleep(Duration::from_millis(1));
    }
    value.get()
}

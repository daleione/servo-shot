//! The expensive, page-independent engine setup ([`Engine`]) and the `--serve`
//! daemon loop ([`serve_loop`]). The rendering context, Servo instance, and a
//! warmed-up reusable WebView are built ONCE; the per-render work lives in
//! [`crate::render::render_once`].

use std::io::{BufRead, Write};
use std::rc::Rc;
use std::time::{Duration, Instant};

use dpi::PhysicalSize;
use servo::{
    Preferences, RenderingContext, Servo, ServoBuilder, SoftwareRenderingContext, WebView,
    WebViewBuilder, WebViewDelegate,
};

use crate::delegate::ShotDelegate;
use crate::error::{Error, Result};
use crate::render::render_once;
use crate::request::RenderReq;

/// The expensive, page-independent engine: a rendering context, the Servo
/// instance, and a warmed-up reusable WebView. Built ONCE by [`Engine::new`]
/// and reused across every render — in `--serve` mode the setup cost is
/// amortized over many requests; in one-shot mode it serves the single render.
/// Split out of `main` so each setup stage can be iterated on independently of
/// request dispatch.
pub(crate) struct Engine {
    pub(crate) rendering_context: Rc<dyn RenderingContext>,
    pub(crate) servo: Servo,
    pub(crate) webview: WebView,
    pub(crate) delegate: Rc<ShotDelegate>,
    /// Per-stage setup timing — the EXPENSIVE, page-independent stages, each an
    /// (label, elapsed) pair. Carried into the one-shot `--timings` breakdown.
    pub(crate) setup_laps: Vec<(&'static str, Duration)>,
}

impl Engine {
    /// Build the three setup stages in order, timing each one. `width`/`height`
    /// size the initial viewport; per-request dpr / size / url are applied later
    /// in `render_once`.
    pub(crate) fn new(width: u32, height: u32) -> Result<Self> {
        let mut setup_laps: Vec<(&'static str, Duration)> = Vec::new();
        let mut mark = Instant::now();

        // 1. Rendering context (the ~60ms surfman/EGL/llvmpipe init).
        let rendering_context = build_rendering_context(width, height)?;
        setup_laps.push(("  setup: rendering-ctx", mark.elapsed()));
        mark = Instant::now();

        // 2. Servo instance.
        let servo = build_servo();
        setup_laps.push(("  setup: servo-engine", mark.elapsed()));
        mark = Instant::now();

        // 3. Delegate + warmed-up reusable WebView.
        let delegate: Rc<ShotDelegate> = Rc::new(ShotDelegate::default());
        let webview = build_webview(&servo, &rendering_context, &delegate);
        setup_laps.push(("  setup: webview", mark.elapsed()));

        Ok(Engine {
            rendering_context,
            servo,
            webview,
            delegate,
            setup_laps,
        })
    }
}

/// Stage 1: the `SoftwareRenderingContext` (~60ms of surfman/EGL/llvmpipe init).
fn build_rendering_context(width: u32, height: u32) -> Result<Rc<dyn RenderingContext>> {
    let size = PhysicalSize::new(width, height);
    let rendering_context: Rc<dyn RenderingContext> = Rc::new(
        SoftwareRenderingContext::new(size)
            // surfman's error type doesn't implement std::error::Error, so we
            // capture its debug text (see Error::RenderingContext).
            .map_err(|e| Error::RenderingContext(format!("{e:?}")))?,
    );
    // Servo's own tests require the context be made current before use.
    let _ = rendering_context.make_current();
    Ok(rendering_context)
}

/// Stage 2: the Servo engine. Disable the system HTTP(S) proxy lookup so a
/// missing / malformed proxy env var can't stall localhost loads.
fn build_servo() -> Servo {
    let prefs = Preferences {
        network_http_proxy_uri: String::new(),
        network_https_proxy_uri: String::new(),
        ..Default::default()
    };
    let servo: Servo = ServoBuilder::default().preferences(prefs).build();
    servo.setup_logging();
    servo
}

/// Stage 3: the delegate-backed WebView, built ONCE and reused across renders.
/// The delegate's `notify_new_frame_ready` -> `webview.paint()` drives the
/// compositor. Reusing one WebView via `load()` (instead of creating a fresh
/// one per request) matches Servo's tested navigation path and avoids
/// per-request WebView lifecycle churn on the shared engine.
fn build_webview(
    servo: &Servo,
    rendering_context: &Rc<dyn RenderingContext>,
    delegate: &Rc<ShotDelegate>,
) -> WebView {
    let webview: WebView = WebViewBuilder::new(servo, rendering_context.clone())
        .delegate(delegate.clone() as Rc<dyn WebViewDelegate>)
        .build();
    // Warm up the initial (blank) pipeline so the FIRST `load()` is a clean
    // navigation from a settled state — issuing `load()` while the brand-new
    // WebView's empty pipeline is still coming up gets the navigation coalesced
    // / dropped, and it would never commit. Spin briefly until the blank page
    // has committed (or a short cap elapses); this is a one-time cost amortized
    // across every render in `--serve` mode.
    let warm_deadline = Instant::now() + Duration::from_millis(500);
    while Instant::now() < warm_deadline && !delegate.committed.get() {
        servo.spin_event_loop();
        std::thread::sleep(Duration::from_millis(1));
    }
    webview
}

/// `--serve` daemon loop: one JSON [`RenderReq`] per stdin line in, one JSON
/// status line per request out. The engine and rendering context are already
/// built; each request only pays for its own `WebView` + layout + capture.
pub(crate) fn serve_loop(
    servo: &Servo,
    rendering_context: &Rc<dyn RenderingContext>,
    webview: &WebView,
    delegate: &Rc<ShotDelegate>,
    max_renders: u64,
) -> Result<()> {
    let stdin = std::io::stdin();
    let mut count: u64 = 0;
    for line in stdin.lock().lines() {
        let line = line.map_err(|e| Error::io("reading request line from stdin", e))?;
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let t_start = Instant::now();
        let mut resp = match serde_json::from_str::<RenderReq>(line) {
            Ok(req) => match render_once(servo, rendering_context, webview, delegate, &req, &[], t_start) {
                Ok((w, h)) => serde_json::json!({ "ok": true, "width": w, "height": h }),
                Err(e) => serde_json::json!({ "ok": false, "error": e.to_string() }),
            },
            Err(e) => serde_json::json!({ "ok": false, "error": format!("bad request json: {e}") }),
        };
        // Echo back an `id` field if the request carried one, so a caller (or
        // the `--workers` pool, whose responses are out of order) can correlate
        // the response with its request.
        if let Some(id) = serde_json::from_str::<serde_json::Value>(line)
            .ok()
            .and_then(|mut v| v.get_mut("id").map(serde_json::Value::take))
            && let Some(obj) = resp.as_object_mut()
        {
            obj.insert("id".to_string(), id);
        }
        // One response line, flushed immediately so the caller never blocks.
        // Servo's own logging goes to stderr, so stdout carries only responses.
        {
            let mut out = std::io::stdout().lock();
            writeln!(out, "{resp}").map_err(|e| Error::io("writing response line", e))?;
            out.flush().map_err(|e| Error::io("flushing response", e))?;
        }
        count += 1;
        if max_renders > 0 && count >= max_renders {
            eprintln!("servo-shot: reached --serve-max-renders {max_renders}; exiting for respawn");
            break;
        }
    }
    Ok(())
}

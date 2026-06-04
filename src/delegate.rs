//! [`ShotDelegate`] — the minimal `WebViewDelegate`. Its one hard requirement is
//! forwarding `notify_new_frame_ready` to `webview.paint()`; it also records the
//! navigation-committed / load-complete / frame-count signals the render loop
//! waits on. The same delegate instance is reused across navigations in
//! `--serve` mode (cleared by [`ShotDelegate::reset`]).

use std::cell::Cell;

use servo::{LoadStatus, WebView, WebViewDelegate};
use url::Url;

/// Minimal delegate. The only thing we actually *must* do is forward
/// `notify_new_frame_ready` to `webview.paint()` — everything else
/// defaults to a no-op.
#[derive(Default)]
pub(crate) struct ShotDelegate {
    /// This request's navigation has committed — the WebView's URL changed to
    /// the new page. Reusing one WebView via `load()` means the previous page
    /// is still painted (and is the live document) until the new one commits,
    /// so callers MUST wait for this before measuring or capturing, otherwise
    /// they'd act on the stale page. `notify_url_changed` is Servo's tested
    /// "navigation committed" signal (its own navigation test waits on it).
    pub(crate) committed: Cell<bool>,
    pub(crate) loaded: Cell<bool>,
    pub(crate) frames: Cell<u32>,
}

impl ShotDelegate {
    /// Clear per-render state so one delegate can be reused across navigations
    /// (daemon mode reuses a single WebView via `load()`).
    pub(crate) fn reset(&self) {
        self.committed.set(false);
        self.loaded.set(false);
        self.frames.set(0);
    }
}

impl WebViewDelegate for ShotDelegate {
    fn notify_url_changed(&self, _webview: WebView, _url: Url) {
        self.committed.set(true);
    }

    fn notify_load_status_changed(&self, _webview: WebView, status: LoadStatus) {
        if matches!(status, LoadStatus::Complete) {
            self.loaded.set(true);
        }
    }

    fn notify_new_frame_ready(&self, webview: WebView) {
        // REQUIRED: drives the compositor. Servo's own
        // tests/common/mod.rs does exactly this. Without it the
        // `SoftwareRenderingContext`'s framebuffer never gets any
        // actual pixels and you'll get an all-white PNG.
        webview.paint();
        self.frames.set(self.frames.get() + 1);
    }
}

//! [`RenderReq`] — the parameters of a single render. In one-shot mode it is
//! built from [`Args`]; in `--serve` mode it is deserialized from a JSON line
//! on stdin. The `d_*` defaults mirror the CLI flag defaults so a daemon caller
//! can send a minimal `{"target","out"}`.

use serde::Deserialize;

use crate::cli::ShotArgs;

/// The parameters of one render. See the module docs for how it is sourced
/// (CLI args vs. JSON) and why the defaults mirror the CLI flags.
#[derive(Debug, Deserialize)]
pub(crate) struct RenderReq {
    pub(crate) target: String,
    pub(crate) out: String,
    #[serde(default = "d_width")]
    pub(crate) width: u32,
    #[serde(default = "d_height")]
    pub(crate) height: u32,
    #[serde(default = "d_dpr")]
    pub(crate) dpr: f32,
    #[serde(default)]
    pub(crate) viewport_only: bool,
    #[serde(default = "d_max_height")]
    pub(crate) max_height: u32,
    #[serde(default = "d_max_width")]
    pub(crate) max_width: u32,
    #[serde(default)]
    pub(crate) exact_width: bool,
    #[serde(default)]
    pub(crate) fit_content: bool,
    #[serde(default = "d_quality")]
    pub(crate) quality: u8,
    #[serde(default)]
    pub(crate) ready_capture: bool,
    #[serde(default = "d_timeout_secs")]
    pub(crate) timeout_secs: u64,
    #[serde(default = "d_load_wait_secs")]
    pub(crate) load_wait_secs: u64,
    #[serde(default = "d_settle_ms")]
    pub(crate) settle_ms: u64,
    #[serde(default = "d_quiet_ms")]
    pub(crate) quiet_ms: u64,
    #[serde(default)]
    pub(crate) timings: bool,
}

fn d_width() -> u32 { 1280 }
fn d_height() -> u32 { 800 }
fn d_dpr() -> f32 { 1.0 }
fn d_max_height() -> u32 { 20000 }
fn d_max_width() -> u32 { 4000 }
fn d_quality() -> u8 { 90 }
fn d_timeout_secs() -> u64 { 60 }
fn d_load_wait_secs() -> u64 { 15 }
fn d_settle_ms() -> u64 { 150 }
fn d_quiet_ms() -> u64 { 1200 }

impl RenderReq {
    /// Build the single request described by the one-shot CLI args. `target` is
    /// required for a one-shot render; the caller guarantees it is `Some`.
    pub(crate) fn from_args(a: &ShotArgs, target: String) -> Self {
        RenderReq {
            target,
            out: a.out.clone(),
            width: a.width,
            height: a.height,
            dpr: a.dpr,
            viewport_only: a.viewport_only,
            max_height: a.max_height,
            max_width: a.max_width,
            exact_width: a.exact_width,
            fit_content: a.fit_content,
            quality: a.quality,
            ready_capture: a.ready_capture,
            timeout_secs: a.timeout_secs,
            load_wait_secs: a.load_wait_secs,
            settle_ms: a.settle_ms,
            quiet_ms: a.quiet_ms,
            timings: a.timings,
        }
    }
}

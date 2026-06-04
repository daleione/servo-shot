//! Encoding the final opaque RGB screenshot to disk, choosing the format from
//! the output file's extension.

use std::path::Path;

use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use image::{ExtendedColorType, ImageEncoder};

use crate::error::{Error, Result};

/// Encode an opaque RGB screenshot to disk, choosing the format from the
/// output file's extension. Defaults to PNG for unknown/missing extensions.
///
/// Format notes (all fed pre-stripped RGB8 — no alpha):
///   - png : lossless. `Fast` deflate + `Up` filter — fast, modest size.
///   - jpg : lossy (`--quality`). Smallest + fastest, but rings around text/edges.
///   - webp: lossless (pure-Rust encoder has no lossy mode). Smaller, slower than PNG.
///   - qoi : lossless, extremely fast to encode; larger than PNG.
///   - bmp : uncompressed. Near-instant encode, very large file.
pub(crate) fn save_image(rgb: &image::RgbImage, path: &str, quality: u8) -> Result<()> {
    use image::codecs::{
        bmp::BmpEncoder, jpeg::JpegEncoder, qoi::QoiEncoder, webp::WebPEncoder,
    };

    let ext = Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("png")
        .to_ascii_lowercase();

    let (data, w, h) = (rgb.as_raw().as_slice(), rgb.width(), rgb.height());
    let file = std::fs::File::create(path).map_err(|e| Error::io(format!("creating {path}"), e))?;
    let mut out = std::io::BufWriter::new(file);

    match ext.as_str() {
        "jpg" | "jpeg" => JpegEncoder::new_with_quality(&mut out, quality)
            .write_image(data, w, h, ExtendedColorType::Rgb8)?,
        "webp" => WebPEncoder::new_lossless(&mut out)
            .write_image(data, w, h, ExtendedColorType::Rgb8)?,
        "qoi" => QoiEncoder::new(&mut out)
            .write_image(data, w, h, ExtendedColorType::Rgb8)?,
        "bmp" => BmpEncoder::new(&mut out)
            .write_image(data, w, h, ExtendedColorType::Rgb8)?,
        _ => PngEncoder::new_with_quality(&mut out, CompressionType::Fast, FilterType::Up)
            .write_image(data, w, h, ExtendedColorType::Rgb8)?,
    }
    Ok(())
}

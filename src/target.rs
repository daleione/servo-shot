//! Resolving the `target` argument (a URL or a local-file path) to a [`Url`].

use std::path::Path;

use url::Url;

use crate::error::{Error, Result};

/// Treat bare paths as file URLs so people can do `servo-shot ./index.html`.
pub(crate) fn resolve_target(target: &str) -> Result<Url> {
    if let Ok(url) = Url::parse(target) {
        // `Url::parse` accepts "C:\foo" on Windows as scheme `c`, so
        // only accept schemes that actually make sense here.
        if matches!(url.scheme(), "http" | "https" | "file" | "data" | "about") {
            return Ok(url);
        }
    }
    let path = Path::new(target);
    if path.exists() {
        let abs = path
            .canonicalize()
            .map_err(|e| Error::io(format!("canonicalising {target}"), e))?;
        return Url::from_file_path(&abs)
            .map_err(|_| Error::InvalidTarget(format!("could not convert {abs:?} to a file:// URL")));
    }
    Err(Error::InvalidTarget(format!(
        "{target:?} is neither a URL nor an existing file"
    )))
}

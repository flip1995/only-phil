//! The web pages, built from `web/` and embedded into the binary.

use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};

#[derive(rust_embed::Embed)]
#[folder = "web/dist"]
struct Assets;

/// Serves an embedded file, or a hint if the web UI was never built.
pub fn serve(path: &str) -> Response {
    match Assets::get(path) {
        Some(file) => (
            [
                (header::CONTENT_TYPE, file.metadata.mimetype().to_owned()),
                (header::CACHE_CONTROL, cache_control(path).to_owned()),
            ],
            file.data,
        )
            .into_response(),
        None if path.ends_with(".html") => (
            StatusCode::SERVICE_UNAVAILABLE,
            "The web UI is not built. Run `npm ci && npm run build` in the `web/` folder.",
        )
            .into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

/// An embedded file's contents.
pub fn get(path: &str) -> Option<std::borrow::Cow<'static, [u8]>> {
    Assets::get(path).map(|file| file.data)
}

/// Built assets have content hashes in their names and never change.
fn cache_control(path: &str) -> &'static str {
    if path.starts_with("assets/") {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    }
}

/// Every embedded file: path, MIME type, contents (for the hosted Worker).
pub fn all() -> Vec<(String, String, std::borrow::Cow<'static, [u8]>)> {
    Assets::iter()
        .filter_map(|path| {
            let file = Assets::get(&path)?;
            Some((
                path.to_string(),
                file.metadata.mimetype().to_owned(),
                file.data,
            ))
        })
        .collect()
}

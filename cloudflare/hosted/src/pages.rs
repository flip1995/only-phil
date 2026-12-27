//! The web pages built into the Worker.

use crate::http::{Answer, Body, Request, problem};
use crate::{OFFLINE, host};

pub const ADMIN_PAGE: &str = "/admin.html";
const HTML: &str = "text/html; charset=utf-8";

pub fn page(file: &str, request: &Request) -> Answer {
    let Some(html) = host::file_text(file) else {
        return offline(request);
    };
    let html = html.replace("__SITE__", &request.origin);
    Answer::new(200, HTML, Body::Text(html)).header("cache-control", "no-cache")
}

pub fn asset(path: &str) -> Answer {
    // The admin page is only served at /admin, after its login.
    let kind = host::file_type(path).filter(|_| path != ADMIN_PAGE);
    let Some(kind) = kind else {
        return Answer::new(404, "text/plain", Body::Text("Not found".into()));
    };
    let cache = match path.starts_with("/assets/") {
        true => "public, max-age=31536000, immutable",
        false => "no-cache",
    };
    Answer::new(200, &kind, Body::File(path.into())).header("cache-control", cache)
}

/// Hosting is off (or not set up): only a small "PC is off" page.
pub fn offline(request: &Request) -> Answer {
    if request.path.starts_with("/api/") {
        return problem(503, OFFLINE);
    }
    let html = include_str!("offline.html").replace("__SITE__", &request.origin);
    Answer::new(503, HTML, Body::Text(html)).header("cache-control", "no-store")
}

/// The admin page, or a note in its place.
pub fn admin(status: u16, body: Body) -> Answer {
    let policy = "default-src 'self'; style-src 'self' 'unsafe-inline'; base-uri 'none'; \
                  form-action 'self'; frame-ancestors 'none'";
    Answer::new(status, HTML, body)
        .header("cache-control", "no-store")
        .header("content-security-policy", policy)
        .header("x-frame-options", "DENY")
        .header("x-content-type-options", "nosniff")
        .header("referrer-policy", "same-origin")
}

/// A plain page with one of our own texts.
pub fn admin_note(status: u16, text: &str) -> Answer {
    let html = include_str!("admin_note.html").replace("__TEXT__", text);
    admin(status, Body::Text(html))
}

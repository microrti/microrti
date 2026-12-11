//! The administration page (docs/ADMIN-API.md, 2.4): four files of the binary, served at `/` and under
//! `/ui/` to whoever asks. They hold no data: the page shows what it reads from the API, with a token.

use std::sync::Arc;

use axum::Router;
use axum::http::{HeaderName, HeaderValue, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;

use super::AdminState;

/// One file: its path, its type and its content.
struct File {
    path: &'static str,
    media_type: &'static str,
    content: &'static str,
}

const FILES: [File; 4] = [
    File { path: "/", media_type: "text/html; charset=utf-8", content: include_str!("../../ui/index.html") },
    File {
        path: "/ui/app.css",
        media_type: "text/css; charset=utf-8",
        content: include_str!("../../ui/app.css"),
    },
    File {
        path: "/ui/app.js",
        media_type: "text/javascript; charset=utf-8",
        content: include_str!("../../ui/app.js"),
    },
    File { path: "/ui/icon.svg", media_type: "image/svg+xml", content: include_str!("../../ui/icon.svg") },
];

/// What a browser asks for on its own: it has no token to give either.
const BROWSER_ICON: &str = "/favicon.ico";

/// What the page may do, and who may do something with it. It loads its own files and calls its own
/// server, nothing else; no other page shows it or holds a window on it.
const HEADERS: [(HeaderName, &str); 6] = [
    (
        header::CONTENT_SECURITY_POLICY,
        "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' data:; connect-src 'self'; \
         base-uri 'none'; form-action 'none'; frame-ancestors 'none'",
    ),
    (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
    (header::REFERRER_POLICY, "no-referrer"),
    (HeaderName::from_static("cross-origin-opener-policy"), "same-origin"),
    (HeaderName::from_static("cross-origin-resource-policy"), "same-origin"),
    // Asked for again each time: the page is the one of the server that runs now.
    (header::CACHE_CONTROL, "no-cache"),
];

/// Whether a path is one of the page, which needs no token.
pub(crate) fn is_part(path: &str) -> bool {
    path == BROWSER_ICON || FILES.iter().any(|file| file.path == path)
}

/// Adds the files of the page to the router.
pub(crate) fn serve(mut router: Router<Arc<AdminState>>) -> Router<Arc<AdminState>> {
    for file in &FILES {
        router = router.route(file.path, get(move || std::future::ready(answer(file))));
    }
    router
}

fn answer(file: &'static File) -> Response {
    let mut response = file.content.into_response();
    let headers = response.headers_mut();
    for (name, value) in HEADERS {
        headers.insert(name, HeaderValue::from_static(value));
    }
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(file.media_type));
    response
}

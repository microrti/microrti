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

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::super::routes::ROUTES;

    const SCRIPT: &str = include_str!("../../ui/app.js");

    /// The operations the page must not know: the probe of the health of the server, which it has no
    /// use for.
    const LEFT_OUT: [&str; 1] = ["health"];

    /// Those the page is about to call.
    const AWAITED: [&str; 1] = ["endPageToken"];

    /// `getEvent: ["GET", "/v1/events/{seq}"],`, as (id, method, path).
    fn operation(line: &str) -> Option<(&str, &str, &str)> {
        let (id, call) = line.split_once(": [\"")?;
        let (method, path) = call.strip_suffix("\"],")?.split_once("\", \"")?;
        Some((id, method, path))
    }

    /// The page offers the whole API, and calls nothing else: what `OPERATIONS` of its script has, an
    /// operation per line, is what [`ROUTES`] has.
    #[test]
    fn the_page_covers_every_operation_of_the_api() {
        let table = |line: &&str| *line != "};";
        let lines: Vec<&str> = SCRIPT.lines().map(str::trim_end).collect();
        let start = lines.iter().position(|line| *line == "const OPERATIONS = {").expect("the table") + 1;
        let declared: Vec<&str> = lines[start..].iter().copied().take_while(table).collect();
        let page: BTreeSet<_> = declared
            .iter()
            .map(|line| line.trim_start())
            .filter(|line| !line.is_empty() && !line.starts_with("//"))
            .map(|line| operation(line).unwrap_or_else(|| panic!("not an operation: {line}")))
            .collect();
        let api: BTreeSet<_> = ROUTES
            .iter()
            .filter(|route| !LEFT_OUT.contains(&route.id))
            .map(|route| (route.id, route.method.as_str(), route.path))
            .collect();
        let missing: Vec<_> = api.difference(&page).filter(|(id, ..)| !AWAITED.contains(id)).collect();
        let unknown: Vec<_> = page.difference(&api).collect();
        assert!(
            missing.is_empty() && unknown.is_empty(),
            "OPERATIONS of ui/app.js\nlacks {missing:#?}\nhas, unknown to the API, {unknown:#?}"
        );
        // No call goes around the table.
        for (number, line) in lines.iter().enumerate() {
            let within = (start..start + declared.len()).contains(&number);
            let around = ["\"/v1/", "'/v1/", "`/v1/"].iter().any(|path| line.contains(path));
            assert!(within || !around, "ui/app.js calls the API around OPERATIONS: {line}");
        }
    }

    #[test]
    fn a_line_of_the_table_is_an_operation() {
        assert_eq!(
            operation("getEvent: [\"GET\", \"/v1/events/{seq}\"],"),
            Some(("getEvent", "GET", "/v1/events/{seq}"))
        );
        for line in ["getEvent: [\"GET\", \"/v1/events/{seq}\"]", "getEvent: GET /v1/events", "", "};"] {
            assert_eq!(operation(line), None, "{line}");
        }
    }
}

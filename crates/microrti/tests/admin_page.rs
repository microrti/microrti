//! End-to-end: the administration page: its files, which need no token and hold no data, the headers that
//! keep it to itself, and the setting that does without it.

mod common;

use common::admin;

const FILES: [(&str, &str, &str); 4] = [
    ("/", "text/html; charset=utf-8", include_str!("../ui/index.html")),
    ("/ui/app.css", "text/css; charset=utf-8", include_str!("../ui/app.css")),
    ("/ui/app.js", "text/javascript; charset=utf-8", include_str!("../ui/app.js")),
    ("/ui/icon.svg", "image/svg+xml", include_str!("../ui/icon.svg")),
];

#[test]
fn the_page_is_served_without_a_token_and_keeps_to_itself() {
    let (rti, api) = admin::start(|_| {});
    let browser = api.without_token();
    for (path, media_type, content) in FILES {
        let reply = browser.get(path);
        assert_eq!((reply.status, reply.text.as_str()), (200, content), "{path}");
        for (name, value) in [
            ("content-type", media_type),
            (
                "content-security-policy",
                "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' data:; \
                 connect-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'",
            ),
            ("x-content-type-options", "nosniff"),
            ("referrer-policy", "no-referrer"),
            ("cross-origin-opener-policy", "same-origin"),
            ("cross-origin-resource-policy", "same-origin"),
            ("cache-control", "no-cache"),
        ] {
            assert_eq!(reply.header(name).as_deref(), Some(value), "{path}: {name}");
        }
        assert_eq!(browser.send("HEAD", path, &[], None).status, 200, "{path}");
        let post = browser.send("POST", path, &[], None);
        assert_eq!((post.status, post.error()), (405, "method_not_allowed".to_owned()), "{path}");
        // The checks of every request: a page of another origin, a name that leads here.
        let elsewhere = browser.send("GET", path, &[("origin", "https://evil.example")], None);
        assert_eq!((elsewhere.status, elsewhere.error()), (403, "origin_not_allowed".to_owned()), "{path}");
        let request = format!("GET {path} HTTP/1.1\r\nHost: evil.example\r\nConnection: close\r\n\r\n");
        assert_eq!(admin::raw(&browser, &request).0, 403, "{path}");
    }
    // Nothing else is open: neither the rest of `/ui/`, nor the API the page calls.
    for path in
        ["/ui", "/ui/", "/ui/app.js/", "/ui/../v1/server", "/index.html", "/v1/server", "/v1/openapi.json"]
    {
        assert_eq!(browser.get(path).status, 401, "{path}");
    }
    // What a browser asks for on its own is not found, rather than refused in the event log.
    assert_eq!(browser.get("/favicon.ico").status, 404);
    // The page is not an operation of the API.
    let document = api.get("/v1/openapi.json").json();
    assert!(document["paths"].get("/").is_none(), "{document}");
    rti.shutdown();
}

#[test]
fn a_server_may_do_without_the_page() {
    let (rti, api) = admin::start(|settings| settings.admin.page = false);
    for client in [&api, &api.without_token()] {
        for (path, ..) in FILES {
            let reply = client.get(path);
            assert_eq!((reply.status, reply.error()), (404, "not_found".to_owned()), "{path}");
        }
    }
    assert_eq!(api.get("/v1/server").status, 200);
    let settings = api.get("/v1/server/settings").data()["settings"].clone();
    let row = settings.as_array().unwrap().iter().find(|row| row["key"] == "admin.page").unwrap().clone();
    assert_eq!(row["value"], serde_json::json!({ "flag": false }));
    rti.shutdown();
}

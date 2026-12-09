//! End-to-end: who may call the administration API: tokens and roles (401, 403), browser origins and their
//! CORS preflight, the rate limit of 50 requests per second per address (429).

mod common;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::WAIT;
use common::admin;
use microrti::AdminToken;

#[test]
fn tokens_give_roles() {
    let (rti, api) = admin::start(|settings| {
        settings.admin.reader_token = Some(AdminToken::new("reader-token-1").unwrap());
        settings.admin.admin_token = Some(AdminToken::new("admin-token-2").unwrap());
    });
    // The health probe needs no token.
    let health = api.get("/healthz");
    assert_eq!((health.status, health.json()["status"].as_str()), (200, Some("ok")));

    let reader = api.token("reader-token-1");
    let administrator = api.token("admin-token-2");
    for (client, path) in
        [(&api, "/v1/server"), (&api, "/v1/nothing"), (&api.token("admin-token-3"), "/v1/server")]
    {
        let refused = client.get(path);
        assert_eq!((refused.status, refused.error()), (401, "unauthenticated".to_owned()), "{path}");
        assert!(!refused.text.contains("token-1") && !refused.text.contains("token-2"));
    }
    let wrong_scheme = api.send("GET", "/v1/server", &[("authorization", "Basic admin-token-2")], None);
    assert_eq!(wrong_scheme.status, 401);
    assert_eq!(reader.get("/v1/server").data()["name"], "microrti");
    assert_eq!(administrator.get("/v1/server").data()["name"], "microrti");

    // Actions need the admin role; the reader gets 403, the admin reaches the operation, which answers
    // what it answers to anybody allowed: no log control nor stop handler given (501), no such session
    // (404), the dump (200).
    for (method, path, body, status, code) in [
        ("PUT", "/v1/server/log", Some(r#"{"filter": "debug"}"#), 501, Some("not_implemented")),
        ("POST", "/v1/server/shutdown", None, 501, Some("not_implemented")),
        ("DELETE", "/v1/sessions/00000000000000ff", None, 404, Some("session_not_found")),
        ("GET", "/v1/server/dump", None, 200, None),
    ] {
        let forbidden = reader.send(method, path, &[], body);
        assert_eq!((forbidden.status, forbidden.error()), (403, "forbidden".to_owned()), "{method} {path}");
        let reached = administrator.send(method, path, &[], body);
        assert_eq!(reached.status, status, "{method} {path}: {}", reached.text);
        if let Some(code) = code {
            assert_eq!(reached.error(), code, "{method} {path}");
        }
    }
    // The reader reads everything, streams included.
    let (status, _, _) = reader.stream("/v1/events/stream?since=0&max_records=1", &[]);
    assert_eq!(status, 200);
    rti.shutdown();
}

#[test]
fn browser_origins_must_be_allowed() {
    let (rti, api) = admin::start(|settings| {
        settings.admin.allowed_origins = vec!["https://console.example".to_owned()];
    });
    let refused = api.send("GET", "/v1/server", &[("origin", "https://evil.example")], None);
    assert_eq!((refused.status, refused.error()), (403, "origin_not_allowed".to_owned()));
    assert!(refused.json()["error"]["hint"].as_str().unwrap().contains("allowed_origins"));
    assert_eq!(refused.header("access-control-allow-origin"), None);
    let health = api.send("GET", "/healthz", &[("origin", "https://evil.example")], None);
    assert_eq!(health.status, 403, "the origin is checked on every path");

    let allowed = api.send("GET", "/v1/server", &[("origin", "https://console.example")], None);
    assert_eq!(allowed.status, 200);
    assert_eq!(allowed.header("access-control-allow-origin").as_deref(), Some("https://console.example"));
    let preflight = api.send(
        "OPTIONS",
        "/v1/server/log",
        &[("origin", "https://console.example"), ("access-control-request-method", "PUT")],
        None,
    );
    assert_eq!(preflight.status, 204);
    assert_eq!(preflight.header("access-control-allow-origin").as_deref(), Some("https://console.example"));
    assert!(preflight.header("access-control-allow-methods").unwrap().contains("PUT"));
    assert!(preflight.header("access-control-allow-headers").unwrap().contains("authorization"));
    // Without Origin (curl, microrti-cli), nothing is checked.
    assert_eq!(api.get("/v1/server").status, 200);
    rti.shutdown();
}

#[test]
fn more_than_fifty_requests_a_second_from_one_address_are_refused() {
    let (rti, api) = admin::start(|_| {});
    // From several threads at once until refused: the bucket holds 50 and refills at 50 per second, so
    // requests faster than that, even on a loaded machine, are refused sooner or later.
    let refused: Arc<Mutex<Option<common::admin::Reply>>> = Arc::new(Mutex::new(None));
    let accepted = Arc::new(AtomicUsize::new(0));
    let threads: Vec<_> = (0..4)
        .map(|_| {
            let (api, refused, accepted) = (api.clone(), Arc::clone(&refused), Arc::clone(&accepted));
            std::thread::spawn(move || {
                let deadline = Instant::now() + WAIT;
                while refused.lock().unwrap().is_none() && Instant::now() < deadline {
                    let reply = api.get("/healthz");
                    match reply.status {
                        429 => *refused.lock().unwrap() = Some(reply),
                        200 => {
                            accepted.fetch_add(1, Ordering::Relaxed);
                        }
                        other => panic!("unexpected status {other}: {}", reply.text),
                    }
                }
            })
        })
        .collect();
    for thread in threads {
        thread.join().unwrap();
    }
    let limited = refused.lock().unwrap().take().expect("a request refused within the time limit");
    assert!(accepted.load(Ordering::Relaxed) >= 50, "the first 50 pass");
    assert_eq!(limited.error(), "rate_limited");
    assert!(limited.json()["error"]["hint"].is_string());
    // The bucket refills.
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(api.get("/healthz").status, 200);
    rti.shutdown();
}

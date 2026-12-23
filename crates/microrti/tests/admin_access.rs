//! End-to-end: who may call the administration API: tokens and roles (401, 403), the token generated when
//! the settings give none, the hosts a request may ask for, browser origins and their CORS preflight, the
//! requests refused in the event log, the rate limit of 50 requests per second per address (429), which
//! requests without a token do not use up for those with one.

use crate::common;

use std::io::{Read, Write};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::TempDirectory;
use common::WAIT;
use common::admin::{self, raw, wait_for_event};
use microrti::{
    AdminListen, AdminToken, RtiServer, ServerError, ServerSettings, SettingsError, TransportKind,
};
use microrti_admin_proto::token_file;
use serde_json::Value;

/// A request refused before its body has arrived: the rest of the body does not make the client lose the
/// answer, as a connection closed whole at once would (a reset; an aborted connection on Windows).
#[test]
fn a_refusal_reaches_a_client_that_is_still_sending() {
    let (rti, api) = admin::start(|_| {});
    let address = rti.server().admin_endpoint().unwrap().strip_prefix("http://").unwrap().to_owned();
    for (method, path, status) in [("POST", "/v1/server/shutdown", 401), ("POST", "/", 405)] {
        let mut stream = std::net::TcpStream::connect(&address).expect("connect");
        stream.set_read_timeout(Some(WAIT)).unwrap();
        let head = format!("{method} {path} HTTP/1.1\r\nHost: {address}\r\nContent-Length: 20000\r\n\r\n");
        stream.write_all(head.as_bytes()).expect("send the head");
        // The answer is there, unread, when the body leaves in two parts: the first would provoke the reset.
        assert!(stream.peek(&mut [0]).expect("the answer") > 0);
        for _ in 0..2 {
            stream.write_all(&[b' '; 10_000]).expect("send the body");
            std::thread::sleep(Duration::from_millis(50));
        }
        let mut answer = String::new();
        stream.read_to_string(&mut answer).unwrap_or_else(|error| panic!("{method} {path}: {error}"));
        assert!(answer.starts_with(&format!("HTTP/1.1 {status} ")), "{method} {path}: {answer}");
    }
    assert_eq!(api.get("/healthz").status, 200, "the server goes on");
    rti.shutdown();
}

#[test]
fn tokens_give_roles() {
    let (rti, api) = admin::start(|settings| {
        settings.admin.reader_token = Some(AdminToken::new("reader-token-1").unwrap());
        settings.admin.admin_token = Some(AdminToken::new("admin-token-2").unwrap());
    });
    assert_eq!(rti.server().admin_token_file(), None, "nothing is generated");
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
fn a_reader_token_alone_leaves_the_actions_to_nobody() {
    let (rti, api) = admin::start(|settings| {
        settings.admin.reader_token = Some(AdminToken::new("reader-token-1").unwrap());
    });
    assert_eq!(rti.server().admin_token_file(), None, "nothing is generated");
    assert_eq!(api.get("/v1/server").status, 401);
    let reader = api.token("reader-token-1");
    assert_eq!(reader.get("/v1/server").status, 200);
    assert_eq!(reader.send("POST", "/v1/server/shutdown", &[], None).error(), "forbidden");
    rti.shutdown();
}

/// What a program that embeds the server sees of the token it generates. The test runs itself again in a
/// process of its own, which the environment tells where the token goes.
#[test]
fn a_program_that_embeds_the_server_finds_the_generated_token() {
    const CHILD: &str = "MICRORTI_TEST_GENERATED_TOKEN";
    if std::env::var_os(CHILD).is_none() {
        let tokens = TempDirectory::new("tokens");
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "admin_access::a_program_that_embeds_the_server_finds_the_generated_token"])
            .env(CHILD, "1")
            .env(token_file::DIRECTORY_VARIABLE, &tokens.0)
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success() && text.contains("1 passed"), "{text}");
        assert_eq!(std::fs::read_dir(&tokens.0).unwrap().count(), 0, "removed with the server");
        return;
    }
    let mut settings = ServerSettings::loopback(&[TransportKind::Tcp]);
    settings.admin.listen = Some(AdminListen::loopback());
    let server = RtiServer::start(settings).unwrap();
    let file = server.admin_token_file().expect("a generated token").to_owned();
    assert_eq!(Some(&file), token_file::path(server.admin_listener().unwrap().address).as_ref());
    let token = AdminToken::from_file("token", &file).unwrap();
    let api = admin::Api::new(&server.admin_endpoint().unwrap());
    assert_eq!(api.get("/v1/server").status, 401, "nobody passes without it");
    assert_eq!(api.token(token.secret()).get("/v1/server/dump").status, 200, "it is an admin token");
    drop(server);
    assert!(!file.exists());
}

#[test]
fn settings_made_in_code_are_checked_too() {
    // An address of other hosts, and no token: refused before anything is opened.
    let mut settings = ServerSettings::loopback(&[TransportKind::Tcp]);
    settings.admin.listen = Some(AdminListen::http(([192, 0, 2, 1], 0).into()));
    match RtiServer::start(settings) {
        Err(ServerError::Settings(SettingsError::Invalid { key, message })) => {
            assert_eq!(key, "admin.listen");
            assert!(message.contains("needs a token"), "{message}");
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_page_that_leads_its_name_to_this_host_is_refused() {
    let (rti, api) = admin::start(|settings| {
        settings.admin.allowed_origins = vec!["https://console.example".to_owned()];
    });
    let get = |path: &str, host: &str| {
        raw(
            &api,
            &format!(
                "GET {path} HTTP/1.1\r\n{host}Authorization: Bearer {}\r\nConnection: close\r\n\r\n",
                admin::TOKEN
            ),
        )
    };
    for host in ["evil.example", "evil.example:15170", "127.0.0.1.evil.example", "localhost.evil.example"] {
        for path in ["/v1/server", "/healthz", "/v1/nothing"] {
            let (status, answer) = get(path, &format!("Host: {host}\r\n"));
            assert_eq!(status, 403, "{host} {path}: {answer}");
            assert!(answer.contains(r#""code":"host_not_allowed""#), "{answer}");
        }
    }
    // Two hosts, and the host of a whole URI, which counts rather than the header.
    assert_eq!(get("/healthz", "Host: localhost\r\nHost: evil.example\r\n").0, 403);
    assert_eq!(get("http://evil.example/healthz", "Host: localhost\r\n").0, 403);
    for host in
        ["localhost", "LOCALHOST:15170", "localhost.", "127.0.0.1", "[::1]:15170", "console.example:443"]
    {
        let (status, answer) = get("/v1/server", &format!("Host: {host}\r\n"));
        assert_eq!(status, 200, "{host}: {answer}");
    }
    assert_eq!(get("/v1/server", "").0, 200, "no browser leaves the host out");
    let refused = wait_for_event(&api, "kind=access_refused", |event| {
        event["details"]["access_refused"]["reason"] == "host_not_allowed"
    });
    assert_eq!(refused["details"]["access_refused"]["asked_host"], "evil.example");
    rti.shutdown();
}

#[test]
fn the_pages_of_the_api_itself_are_not_of_another_origin() {
    let (rti, api) = admin::start(|_| {});
    let endpoint = rti.server().admin_endpoint().unwrap();
    let own = api.send("GET", "/v1/server", &[("origin", &endpoint)], None);
    assert_eq!(own.status, 200, "{}", own.text);
    assert_eq!(own.header("access-control-allow-origin"), None, "nothing to allow");
    // It needs the token all the same.
    let without = api.without_token().send("GET", "/v1/server", &[("origin", &endpoint)], None);
    assert_eq!((without.status, without.error()), (401, "unauthenticated".to_owned()));
    // Another port, another scheme or another name of this host is another origin.
    let port = rti.server().admin_listener().unwrap().address.port();
    for origin in [
        "http://127.0.0.1:1".to_owned(),
        format!("https://127.0.0.1:{port}"),
        format!("http://localhost:{port}"),
        "null".to_owned(),
    ] {
        let refused = api.send("GET", "/v1/server", &[("origin", &origin)], None);
        assert_eq!((refused.status, refused.error()), (403, "origin_not_allowed".to_owned()), "{origin}");
    }
    rti.shutdown();
}

/// The `access_refused` events among `events`, as their reason, host and count.
fn refusals<'a>(events: impl IntoIterator<Item = &'a Value>) -> Vec<(String, String, u64)> {
    events
        .into_iter()
        .filter(|event| event["kind"] == "access_refused")
        .map(|event| {
            let details = &event["details"]["access_refused"];
            assert_eq!(event["level"], "warn", "{event}");
            (
                details["reason"].as_str().unwrap().to_owned(),
                event["host"].as_str().unwrap().to_owned(),
                admin::uint64(&details["count"]).unwrap(),
            )
        })
        .collect()
}

#[test]
fn the_requests_refused_are_in_the_event_log_grouped() {
    const WRONG: &str = "a-token-somebody-tried";
    let log = TempDirectory::new("refusals");
    let directory = log.0.clone();
    let (rti, api) = admin::start(move |settings| {
        settings.admin.reader_token = Some(AdminToken::new("reader-token-1").unwrap());
        settings.admin.admin_token = Some(AdminToken::new("admin-token-2").unwrap());
        settings.admin.event_log_directory = Some(directory);
    });
    let (reader, administrator) = (api.token("reader-token-1"), api.token("admin-token-2"));
    let start = Instant::now();
    let wrong = api.token(WRONG);
    for _ in 0..20 {
        assert_eq!(wrong.get("/v1/server?token=a-token-somebody-tried").status, 401);
    }
    assert_eq!(reader.send("PUT", "/v1/server/log", &[], Some("{}")).status, 403);
    assert_eq!(api.send("GET", "/healthz", &[("origin", "https://evil.example")], None).status, 403);

    let page = administrator.get("/v1/events?kind=access_refused&host=127.0.0.1").data();
    let events = page["items"].as_array().unwrap();
    let details = |reason: &str| {
        let event = events.iter().find(|event| event["details"]["access_refused"]["reason"] == reason);
        event.unwrap_or_else(|| panic!("no {reason}: {page}"))["details"].clone()
    };
    assert_eq!(
        details("unauthenticated"),
        serde_json::json!({ "access_refused": {
            "reason": "unauthenticated", "method": "GET", "path": "/v1/server", "count": "1"
        } })
    );
    assert_eq!(
        details("forbidden"),
        serde_json::json!({ "access_refused": {
            "reason": "forbidden", "method": "PUT", "path": "/v1/server/log", "count": "1"
        } })
    );
    assert_eq!(
        details("origin_not_allowed"),
        serde_json::json!({ "access_refused": {
            "reason": "origin_not_allowed", "method": "GET", "path": "/healthz", "count": "1",
            "origin": "https://evil.example"
        } })
    );
    if start.elapsed() < Duration::from_secs(50) {
        assert_eq!(events.len(), 3, "one event per reason: {page}");
    }
    rti.shutdown();

    // Those that were grouped are written when the server stops, at the latest.
    let mut text = String::new();
    for entry in std::fs::read_dir(&log.0).unwrap() {
        text.push_str(&std::fs::read_to_string(entry.unwrap().path()).unwrap());
    }
    for token in [WRONG, "reader-token-1", "admin-token-2"] {
        assert!(!text.contains(token), "{token} is in the event files");
    }
    let events: Vec<Value> = text.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    let refused: Vec<_> =
        refusals(&events).into_iter().filter(|(reason, ..)| reason == "unauthenticated").collect();
    assert!(refused.iter().all(|(_, host, _)| host == "127.0.0.1"));
    let counts: Vec<u64> = refused.iter().map(|(.., count)| *count).collect();
    assert_eq!((counts[0], counts.iter().sum::<u64>()), (1, 20), "{counts:?}");
    if start.elapsed() < Duration::from_secs(50) {
        assert_eq!(counts, [1, 19]);
    }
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

/// What any web page open in a browser of this host can do: requests as fast as it likes, which the API
/// refuses, from the address of the operator.
#[test]
fn requests_without_a_token_do_not_take_the_api_away_from_the_operator() {
    let (rti, api) = admin::start(|_| {});
    let page = api.without_token();
    let stop = Arc::new(AtomicUsize::new(0));
    let limited = Arc::new(AtomicUsize::new(0));
    let threads: Vec<_> = (0..4)
        .map(|_| {
            let (page, stop, limited) = (page.clone(), Arc::clone(&stop), Arc::clone(&limited));
            std::thread::spawn(move || {
                let deadline = Instant::now() + WAIT;
                while stop.load(Ordering::Relaxed) == 0 && Instant::now() < deadline {
                    if page.get("/v1/server").status == 429 {
                        limited.fetch_add(1, Ordering::Relaxed);
                    }
                }
            })
        })
        .collect();
    common::wait_until("the page is limited", || limited.load(Ordering::Relaxed) >= 20);
    // At most half of what one address may ask for in a second.
    let statuses: Vec<u16> = (0..25).map(|_| api.get("/v1/server").status).collect();
    stop.store(1, Ordering::Relaxed);
    for thread in threads {
        thread.join().unwrap();
    }
    assert!(statuses.iter().all(|status| *status == 200), "{statuses:?}");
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

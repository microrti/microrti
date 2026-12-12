//! End-to-end: the administration page: its files, which need no token and hold no data, the headers that
//! keep it to itself, signing in to it with a ticket, and the setting that does without it.

use crate::common;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Barrier, mpsc};

use common::WAIT;
use common::admin::{self, Api, Lunch, Reply, read_records};
use microrti::AdminToken;
use microrti_client::{AttributeHandleValueMap, Bytes};
use serde_json::{Value, json};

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

/// A ticket asked for by `api`.
fn ticket(api: &Api) -> String {
    let data = api.send("POST", "/v1/page/ticket", &[], None).data();
    assert!(data["expires_at"].as_str().unwrap().ends_with('Z'), "{data}");
    data["ticket"].as_str().unwrap().to_owned()
}

fn exchange(page: &Api, ticket: &str) -> Reply {
    let body = json!({ "ticket": ticket }).to_string();
    page.send("POST", "/v1/page/token", &[], Some(&body))
}

#[test]
fn a_ticket_signs_the_page_in_with_the_role_of_who_asked_for_it() {
    let (rti, api) = admin::start(|settings| {
        settings.admin.reader_token = Some(AdminToken::new("reader-token-1").unwrap());
        settings.admin.admin_token = Some(AdminToken::new("admin-token-2").unwrap());
    });
    // Nobody without a token, whatever is sent as a ticket; and that is in the event log, where the first
    // refusal of an address comes at once.
    for guess in ["admin-token-2", "", &"0".repeat(64)] {
        assert_eq!(exchange(&api, guess).error(), "unauthenticated", "{guess}");
    }
    let administrator = api.token("admin-token-2");
    let refused = admin::wait_for_event(&administrator, "kind=access_refused", |_| true);
    assert_eq!(
        refused["details"]["access_refused"],
        json!({
            "reason": "unauthenticated", "method": "POST", "path": "/v1/page/token", "count": "1"
        })
    );
    assert_eq!(api.send("POST", "/v1/page/ticket", &[], None).error(), "unauthenticated");
    for body in [None, Some("{}x"), Some(r#"{"token": "admin-token-2"}"#), Some("[]")] {
        let refused = api.send("POST", "/v1/page/token", &[], body);
        assert_eq!((refused.status, refused.error()), (400, "bad_request".to_owned()), "{body:?}");
    }

    let mut secrets = vec!["reader-token-1".to_owned(), "admin-token-2".to_owned()];
    for (token, role) in [("reader-token-1", "reader"), ("admin-token-2", "admin")] {
        let caller = api.token(token);
        assert_eq!(caller.get("/v1/caller").data(), json!({ "role": role }));
        let ticket = ticket(&caller);
        assert_eq!(api.token(&ticket).get("/v1/caller").status, 401, "a ticket is not a token");
        let signed_in = exchange(&api, &ticket);
        assert_eq!(signed_in.header("cache-control").as_deref(), Some("no-store"));
        let data = signed_in.data();
        assert_eq!(data["role"], role);
        let page = api.token(data["token"].as_str().unwrap());
        assert_eq!(page.get("/v1/caller").data()["role"], role);
        assert_eq!(page.get("/v1/server").status, 200);
        let acted = page.send("PUT", "/v1/server/log", &[], Some(r#"{"filter": "debug"}"#));
        // Nobody gave this server a log filter to change: 501 for who may.
        assert_eq!(acted.status, if role == "admin" { 501 } else { 403 }, "{role}");

        // A page signed in gives no more than it has.
        let again = exchange(&api, &self::ticket(&page)).data();
        assert_eq!(again["role"], role);
        assert!(again["expires_at"].as_str() <= data["expires_at"].as_str(), "{again} {data}");

        // Used.
        let refused = exchange(&api, &ticket);
        assert_eq!((refused.status, refused.error()), (401, "unauthenticated".to_owned()));
        for secret in [&ticket, data["token"].as_str().unwrap(), again["token"].as_str().unwrap()] {
            assert!(!refused.text.contains(secret), "{}", refused.text);
            secrets.push(secret.to_owned());
        }
    }
    // Nothing the server shows afterwards holds any of them.
    for path in ["/v1/events", "/v1/server/dump", "/v1/server/settings"] {
        let shown = administrator.get(path).text;
        assert!(!secrets.iter().any(|secret| shown.contains(secret)), "{path}: {shown}");
    }
    rti.shutdown();
}

#[test]
fn a_ticket_presented_several_times_at_once_signs_nobody_in() {
    const PAGES: usize = 6;
    let (rti, api) = admin::start(|_| {});
    let ticket = ticket(&api);
    let barrier = Arc::new(Barrier::new(PAGES));
    let pages: Vec<_> = (0..PAGES)
        .map(|_| {
            let (page, ticket, barrier) = (api.without_token(), ticket.clone(), Arc::clone(&barrier));
            std::thread::spawn(move || {
                barrier.wait();
                exchange(&page, &ticket)
            })
        })
        .collect();
    let mut answers: Vec<Reply> = pages.into_iter().map(|page| page.join().unwrap()).collect();
    answers.sort_unstable_by_key(|answer| answer.status);
    let statuses: Vec<u16> = answers.iter().map(|answer| answer.status).collect();
    assert_eq!(statuses, [&[200][..], &[401; PAGES - 1]].concat());
    // One had a token, and has no use for it any more.
    let page = api.token(answers[0].data()["token"].as_str().unwrap());
    assert_eq!(page.get("/v1/caller").error(), "unauthenticated");
    rti.shutdown();
}

/// A page signed in with a ticket.
fn sign_in(api: &Api, ticket: &str) -> Api {
    api.token(exchange(&api.without_token(), ticket).data()["token"].as_str().unwrap())
}

/// Reads a stream in the background: its records once it ends.
fn reading(page: &Api, path: &str) -> mpsc::Receiver<Vec<Value>> {
    // Subscribed once its headers are received.
    let (status, _, mut stream) = page.stream(path, &[]);
    assert_eq!(status, 200, "{path}");
    let (ended, end) = mpsc::channel();
    std::thread::spawn(move || ended.send(read_records(&mut stream, true)));
    end
}

#[test]
fn a_ticket_presented_again_withdraws_the_access_it_gave() {
    let (rti, api) = admin::start(|_| {});
    let lunch = Lunch::start(&rti);
    let waiter = api.get("/v1/federations/Lunch/federates").data()["items"][0]["handle"].clone();
    let streams = [
        "/v1/events/stream?level=error".to_owned(),
        format!("/v1/federations/Lunch/federates/{waiter}/trace/stream"),
        "/v1/federations/Lunch/traffic/stream".to_owned(),
    ];
    // Another user of the host was the first to present the ticket, then made the most of it.
    let stolen = ticket(&api);
    let thief = sign_in(&api, &stolen);
    let accomplice = sign_in(&api, &ticket(&thief));
    let other = sign_in(&api, &ticket(&api));
    let mut of_thieves: Vec<_> = streams.iter().map(|path| reading(&thief, path)).collect();
    of_thieves.push(reading(&accomplice, &streams[0]));
    let of_other = reading(&other, "/v1/federations/Lunch/traffic/stream?max_records=1");
    // A ticket that was never given changes nothing.
    for unknown in ["", &"0".repeat(64)] {
        let refused = exchange(&api.without_token(), unknown).json();
        assert_eq!(refused["error"]["code"], "unauthenticated");
        assert!(refused["error"]["message"].as_str().unwrap().contains("not valid"), "{refused}");
    }
    assert_eq!(thief.get("/v1/caller").data()["role"], "admin");
    assert!(of_thieves.iter().all(|stream| stream.try_recv() == Err(mpsc::TryRecvError::Empty)));

    // Then comes the browser that the ticket was for.
    let refused = exchange(&api.without_token(), &stolen);
    assert_eq!(refused.status, 401, "{}", refused.text);
    let error = refused.json()["error"].clone();
    assert_eq!((&error["code"], &error["command"]), (&json!("unauthenticated"), &json!("microrti-cli page")));
    assert_eq!(error["message"], "the ticket has been used already: the access it gave is withdrawn");
    for page in [&thief, &accomplice] {
        assert_eq!(page.get("/v1/caller").error(), "unauthenticated");
    }
    for stream in of_thieves {
        stream.recv_timeout(WAIT).expect("the stream ends");
    }
    let event = admin::wait_for_event(&api, "kind=access_refused", |event| {
        event["details"]["access_refused"]["reason"] == "ticket_reused"
    });
    assert_eq!((&event["level"], &event["host"]), (&json!("warn"), &json!("127.0.0.1")));
    assert_eq!(
        event["details"]["access_refused"],
        json!({ "reason": "ticket_reused", "method": "POST", "path": "/v1/page/token", "count": "1" })
    );
    let message = event["message"].as_str().unwrap();
    assert!(message.contains("the access it gave is withdrawn"), "{message}");

    // The page of another ticket is signed in as before, and its stream goes on.
    assert_eq!(other.get("/v1/caller").data()["role"], "admin");
    let values = AttributeHandleValueMap::from([(lunch.flavor.clone(), Bytes::from_static(&[0, 0, 0, 102]))]);
    lunch.waiter.rti.update_attribute_values(&lunch.soda, &values, b"refill").unwrap();
    assert_eq!(of_other.recv_timeout(WAIT).expect("its record").len(), 1);
    lunch.end();
    rti.shutdown();
}

#[test]
fn a_page_that_signs_out_ends_its_token() {
    let (rti, api) = admin::start(|_| {});
    let sign_out = |page: &Api| page.send("DELETE", "/v1/page/token", &[], None);
    let first = ticket(&api);
    let page = sign_in(&api, &first);
    let other = sign_in(&api, &ticket(&api));
    let stream = reading(&page, "/v1/events/stream?level=error");
    let of_other = reading(&other, "/v1/events/stream?kind=session_opened&max_records=1");
    assert_eq!(sign_out(&api.without_token()).error(), "unauthenticated");
    assert_eq!(page.get("/v1/caller").status, 200);

    assert_eq!(sign_out(&page).data(), json!({ "ended": true }));
    for refused in [page.get("/v1/caller"), sign_out(&page), page.send("POST", "/v1/page/ticket", &[], None)]
    {
        assert_eq!((refused.status, refused.error()), (401, "unauthenticated".to_owned()));
    }
    stream.recv_timeout(WAIT).expect("the stream ends");
    // Nobody else is signed out.
    assert_eq!(other.get("/v1/caller").status, 200);
    let federate = common::Federate::connect(&rti.address(microrti::TransportKind::Tcp));
    assert_eq!(of_other.recv_timeout(WAIT).expect("its record").len(), 1);
    federate.disconnect();
    // A token of the settings is not one of the page.
    assert_eq!(sign_out(&api).data(), json!({ "ended": false }));
    assert_eq!(api.get("/v1/caller").status, 200);
    rti.shutdown();
}

/// Whoever took a ticket first would keep the browser it was for from presenting it.
#[test]
fn no_flood_of_requests_keeps_the_page_from_signing_in() {
    let (rti, api) = admin::start(|_| {});
    let ticket = ticket(&api);
    let (over, limited) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
    let floods: Vec<_> = (0..3)
        .map(|_| {
            let (client, over, limited) = (api.without_token(), Arc::clone(&over), Arc::clone(&limited));
            std::thread::spawn(move || {
                while !over.load(Ordering::Relaxed) {
                    if client.get("/v1/server").status == 429 {
                        limited.store(true, Ordering::Relaxed);
                    }
                }
            })
        })
        .collect();
    common::wait_until("the flood is over the limit", || limited.load(Ordering::Relaxed));
    let page = api.without_token();
    let statuses: Vec<u16> =
        (0..5).flat_map(|_| FILES.iter().map(|(path, ..)| page.get(path).status)).collect();
    let signed_in = exchange(&page, &ticket);
    over.store(true, Ordering::Relaxed);
    floods.into_iter().for_each(|flood| flood.join().unwrap());
    assert_eq!(statuses, [200; 20]);
    assert_eq!(signed_in.status, 200, "{}", signed_in.text);
    rti.shutdown();
}

#[test]
fn a_page_of_another_origin_neither_asks_for_a_ticket_nor_exchanges_one() {
    let (rti, api) = admin::start(|_| {});
    let ticket = ticket(&api);
    let body = json!({ "ticket": ticket }).to_string();
    let own = rti.server().admin_endpoint().unwrap();
    for origin in ["https://evil.example", "null", "http://localhost:1"] {
        let headers = [("origin", origin), ("content-type", "text/plain")];
        for (client, path) in
            [(&api, "/v1/page/ticket"), (&api.without_token(), "/v1/page/token"), (&api, "/v1/page/token")]
        {
            let refused = client.send("POST", path, &headers, Some(&body));
            assert_eq!((refused.status, refused.error()), (403, "origin_not_allowed".to_owned()), "{path}");
        }
        let preflight = [("origin", origin), ("access-control-request-method", "POST")];
        let refused = api.without_token().send("OPTIONS", "/v1/page/token", &preflight, None);
        assert_eq!((refused.status, refused.header("access-control-allow-origin")), (403, None));
    }
    // The ticket is still good, for the page of the server itself.
    let signed_in = api.without_token().send("POST", "/v1/page/token", &[("origin", &own)], Some(&body));
    assert_eq!(signed_in.status, 200, "{}", signed_in.text);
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
    for path in ["/v1/page/ticket", "/v1/page/token"] {
        let reply = api.send("POST", path, &[], Some("{}"));
        assert_eq!((reply.status, reply.error()), (404, "not_found".to_owned()), "{path}");
        assert!(reply.json()["error"]["hint"].as_str().unwrap().contains("page = true"));
    }
    assert_eq!(api.get("/v1/server").status, 200);
    let settings = api.get("/v1/server/settings").data()["settings"].clone();
    let row = settings.as_array().unwrap().iter().find(|row| row["key"] == "admin.page").unwrap().clone();
    assert_eq!(row["value"], json!({ "flag": false }));
    rti.shutdown();
}

//! The token that a server on this host left for its user: found without an option, and sent to that server
//! only, whatever the URL, the name resolution or the proxy of the environment.

mod common;

use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex};

use common::{
    ApiServer, TempFile, TestCertificate, TokenDirectory, command, error, ndjson, ok, private, run,
    run_command,
};

/// The token in the files: whatever receives it was sent the token of a local server.
const LOCAL: &str = "l0cal-server-token";

/// A server with an answer, and a directory that holds its token.
fn server() -> (ApiServer, TokenDirectory) {
    let server = answering(ApiServer::start());
    let tokens = TokenDirectory::new();
    tokens.leave(server.address(), LOCAL);
    (server, tokens)
}

fn answering(server: ApiServer) -> ApiServer {
    server.on("GET", "/v1/server", ok(r#"{"name":"microrti"}"#));
    server
}

/// The `Authorization` header of the only request since the last call.
#[track_caller]
fn authorization(server: &ApiServer) -> Option<String> {
    let request = server.only();
    server.clear();
    request.header("authorization").map(str::to_owned)
}

fn bearer(token: &str) -> Option<String> {
    Some(format!("Bearer {token}"))
}

#[test]
fn the_token_of_a_server_on_this_host_is_found() {
    let (server, tokens) = server();
    let port = server.address().port();
    let url = server.url();
    for url in [
        url.clone(),
        format!("{url}/"),
        format!("http://localhost:{port}"),
        format!("HTTP://LOCALHOST:{port}"),
    ] {
        tokens.run(&["--rti", &url, "server", "info"]).success();
        assert_eq!(authorization(&server), bearer(LOCAL), "{url}");
    }
    tokens.run_with(&["server", "info"], &[("MICRORTI_RTI", &url)]).success();
    assert_eq!(authorization(&server), bearer(LOCAL));
    // Every kind of request: an action with a body, a stream, a call of `api`.
    server.on("PUT", "/v1/server/log", ok(r#"{"filter":"debug"}"#));
    tokens.run(&["--rti", &url, "server", "log", "debug"]).success();
    assert_eq!(authorization(&server), bearer(LOCAL));
    server.on("GET", "/v1/events/stream", ndjson(&[r#"{"seq":"1","kind":"x"}"#]));
    tokens.run(&["--rti", &url, "events", "--follow", "--count", "1"]).success();
    assert_eq!(authorization(&server), bearer(LOCAL));
    tokens.run(&["--rti", &url, "api", "GET", "/v1/server"]).success();
    assert_eq!(authorization(&server), bearer(LOCAL));
}

#[test]
fn it_is_found_where_the_system_keeps_the_files_of_the_user() {
    let server = answering(ApiServer::start());
    let home = TokenDirectory::new();
    let (variable, directory) = if cfg!(windows) {
        ("LOCALAPPDATA", home.path.join("microrti").join("tokens"))
    } else {
        ("HOME", home.path.join(".microrti").join("tokens"))
    };
    std::fs::create_dir_all(&directory).unwrap();
    home.leave(server.address(), LOCAL);
    let file = home.file(server.address());
    private(&directory, 0o700);
    std::fs::rename(&file, directory.join(file.file_name().unwrap())).unwrap();
    let mut tool = command(&["--rti", &server.url(), "server", "info"]);
    tool.env_remove("MICRORTI_TOKEN_DIRECTORY").env(variable, &home.path);
    run_command(tool).success();
    assert_eq!(authorization(&server), bearer(LOCAL));
}

#[test]
fn a_token_given_by_the_user_comes_first() {
    let (server, tokens) = server();
    let url = server.url();
    let file = TempFile::new("token", "from-file\n");
    let given = ["--rti", &url, "--token-file", &file.text(), "server", "info"];
    tokens.run_with(&given, &[("MICRORTI_TOKEN", "from-env")]).success();
    assert_eq!(authorization(&server), bearer("from-file"));
    tokens.run_with(&["--rti", &url, "server", "info"], &[("MICRORTI_TOKEN", "from-env")]).success();
    assert_eq!(authorization(&server), bearer("from-env"));
    // An empty variable gives nothing.
    tokens.run_with(&["--rti", &url, "server", "info"], &[("MICRORTI_TOKEN", " ")]).success();
    assert_eq!(authorization(&server), bearer(LOCAL));
    // A token file that cannot be read is a wrong command line, not a reason to look further.
    tokens.run(&["--rti", &url, "--token-file", "/nonexistent/token", "server", "info"]).exit(2);
    assert!(server.requests().is_empty(), "{:#?}", server.requests());
}

#[test]
fn it_is_not_sent_to_another_port_or_another_address() {
    // Tokens for another port of the same address, and for other addresses with the same port.
    let server = answering(ApiServer::start());
    let port = server.address().port();
    let other = ApiServer::start();
    let tokens = TokenDirectory::new();
    tokens.leave(other.address(), LOCAL);
    tokens.leave(SocketAddr::from(([127, 0, 0, 2], port)), LOCAL);
    tokens.leave(SocketAddr::from((std::net::Ipv6Addr::LOCALHOST, port)), LOCAL);
    tokens.leave(SocketAddr::from(([0, 0, 0, 0], port)), LOCAL);
    tokens.run(&["--rti", &server.url(), "server", "info"]).success();
    assert_eq!(authorization(&server), None);
    // The witness: with a token of its own, the same request carries it.
    tokens.leave(server.address(), "its-own");
    tokens.run(&["--rti", &server.url(), "server", "info"]).success();
    assert_eq!(authorization(&server), bearer("its-own"));
    assert!(other.requests().is_empty());
}

/// Two servers with the same port, on 127.0.0.1 and on ::1; none on a host without IPv6.
fn twins() -> Option<(ApiServer, ApiServer)> {
    TcpListener::bind("[::1]:0").ok()?;
    for _ in 0..50 {
        let v4 = ApiServer::start();
        if let Ok(v6) = ApiServer::start_at(&format!("[::1]:{}", v4.address().port())) {
            return Some((answering(v4), answering(v6)));
        }
    }
    panic!("no port is free on both 127.0.0.1 and ::1");
}

#[test]
fn localhost_leads_to_the_server_the_token_is_of() {
    let Some((v4, v6)) = twins() else { return };
    let url = format!("http://localhost:{}", v4.address().port());
    // Whichever address the system gives first for localhost, the token goes to its own server.
    let tokens = TokenDirectory::new();
    tokens.leave(v6.address(), "v6-token");
    tokens.run(&["--rti", &url, "server", "info"]).success();
    assert_eq!(authorization(&v6), bearer("v6-token"));
    assert!(v4.requests().is_empty(), "{:#?}", v4.requests());
    // With both, 127.0.0.1.
    tokens.leave(v4.address(), "v4-token");
    tokens.run(&["--rti", &url, "server", "info"]).success();
    assert_eq!(authorization(&v4), bearer("v4-token"));
    assert!(v6.requests().is_empty(), "{:#?}", v6.requests());
    // ::1 by its address.
    tokens.run(&["--rti", &v6.url(), "server", "info"]).success();
    assert_eq!(authorization(&v6), bearer("v6-token"));
}

#[test]
fn localhost_never_leads_to_a_server_the_token_is_not_of() {
    // The token is for 127.0.0.1, where nothing listens any more; another server is on ::1, where
    // localhost leads too.
    let Ok(v6) = ApiServer::start_at("[::1]:0").map(answering) else { return };
    let port = v6.address().port();
    let tokens = TokenDirectory::new();
    tokens.leave(SocketAddr::from(([127, 0, 0, 1], port)), LOCAL);
    let url = format!("http://localhost:{port}");
    tokens.run(&["--rti", &url, "server", "info"]).exit(5);
    assert!(v6.requests().is_empty(), "{:#?}", v6.requests());
    // The witness: that server does answer.
    run(&["--rti", &v6.url(), "server", "info"]).success();
    assert_eq!(authorization(&v6), None);
}

/// A proxy of HTTP CONNECT that answers itself in place of every host, and keeps what it is sent.
struct Proxy {
    url: String,
    heads: Arc<Mutex<Vec<String>>>,
}

impl Proxy {
    fn start() -> Proxy {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let heads = Arc::new(Mutex::new(Vec::new()));
        let kept = Arc::clone(&heads);
        std::thread::spawn(move || {
            for connection in listener.incoming().flatten() {
                let kept = Arc::clone(&kept);
                std::thread::spawn(move || Proxy::serve(connection, &kept));
            }
        });
        Proxy { url, heads }
    }

    fn serve(connection: TcpStream, heads: &Mutex<Vec<String>>) {
        let mut reader = BufReader::new(connection);
        loop {
            let mut head = String::new();
            while !head.ends_with("\r\n\r\n") {
                if reader.read_line(&mut head).unwrap_or(0) == 0 {
                    return;
                }
            }
            let connect = head.starts_with("CONNECT ");
            heads.lock().unwrap().push(head);
            let body = common::envelope(r#"{"name":"elsewhere"}"#);
            let answer = if connect {
                "HTTP/1.1 200 Connected\r\n\r\n".to_owned()
            } else {
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                )
            };
            if reader.get_mut().write_all(answer.as_bytes()).is_err() {
                return;
            }
        }
    }

    /// Runs `server info` on `url` with this proxy in the environment, and gives the outcome and what the
    /// proxy was sent.
    fn run(&self, url: &str, tokens: &TokenDirectory, token: Option<&str>) -> (common::Run, String) {
        self.heads.lock().unwrap().clear();
        let mut tool = command(&["--rti", url, "server", "info"]);
        tool.env_remove("NO_PROXY").env_remove("no_proxy");
        tool.env("ALL_PROXY", &self.url).env("MICRORTI_TOKEN_DIRECTORY", &tokens.path);
        if let Some(token) = token {
            tool.env("MICRORTI_TOKEN", token);
        }
        (run_command(tool), self.heads.lock().unwrap().concat())
    }
}

#[test]
fn it_is_not_sent_to_a_host_that_is_not_the_loopback_interface() {
    let (server, tokens) = server();
    let port = server.address().port();
    let v4 = |port| SocketAddr::from(([127, 0, 0, 1], port));
    let v6 = |port| SocketAddr::from((std::net::Ipv6Addr::LOCALHOST, port));
    // Also for the default port, which the URLs below without one lead to.
    for address in [v4(port), v6(port), v4(80), v6(80)] {
        tokens.leave(address, LOCAL);
    }
    // The proxy takes the place of hosts that do not exist, without any name resolution.
    let proxy = Proxy::start();
    for (url, host) in [
        ("http://rti.example:PORT", "rti.example:PORT"),
        ("http://192.0.2.1:PORT", "192.0.2.1:PORT"),
        ("http://[2001:db8::1]:PORT", "[2001:db8::1]:PORT"),
        ("http://127.0.0.1.evil.example:PORT", "127.0.0.1.evil.example:PORT"),
        ("http://127.0.0.1.evil.example", "127.0.0.1.evil.example:80"),
        ("http://localhost.evil.example:PORT", "localhost.evil.example:PORT"),
        ("http://localhostevil.example:PORT", "localhostevil.example:PORT"),
        ("http://localhost-evil.example:PORT", "localhost-evil.example:PORT"),
        ("http://127.0.0.1@evil.example", "evil.example:80"),
        ("http://127.0.0.1@evil.example:PORT", "evil.example:PORT"),
        ("http://127.0.0.1:PORT@evil.example", "evil.example:80"),
        ("http://127.0.0.1:PORT@evil.example:PORT", "evil.example:PORT"),
        ("http://localhost:PORT@evil.example:PORT", "evil.example:PORT"),
        ("http://evil.example/@127.0.0.1:PORT", "evil.example:80"),
        ("http://evil.example?@127.0.0.1:PORT", "evil.example:80"),
        ("http://evil.example#@127.0.0.1:PORT", "evil.example:80"),
        ("http://0.0.0.0:PORT", "0.0.0.0:PORT"),
    ] {
        let place = |text: &str| text.replace("PORT", &port.to_string());
        let (url, host) = (place(url), place(host));
        let (run, sent) = proxy.run(&url, &tokens, None);
        assert_eq!((run.code, run.stdout.as_str()), (Some(0), "name: elsewhere\n"), "{url}: {run:#?}");
        // The request went to that host, without the token.
        assert!(sent.starts_with(&format!("CONNECT {host} HTTP/1.1\r\n")), "{url}: {sent}");
        assert!(sent.contains("\r\n\r\nGET "), "{url}: {sent}");
        assert!(!sent.contains(LOCAL) && !sent.contains("Bearer"), "{url}: {sent}");
    }
    assert!(server.requests().is_empty(), "{:#?}", server.requests());
    // The witness: a token given by the user for such a host is seen.
    let (_, sent) = proxy.run("http://rti.example", &tokens, Some("given"));
    assert!(sent.contains("Bearer given"), "{sent}");
}

#[test]
fn nothing_for_this_host_goes_through_a_proxy() {
    let (server, tokens) = server();
    let no_tokens = TokenDirectory::new();
    let port = server.address().port();
    let proxy = Proxy::start();
    for url in [
        server.url(),
        format!("http://localhost:{port}"),
        format!("HTTP://LocalHost:{port}/"),
        format!("http://user@127.0.0.1:{port}"),
    ] {
        // Whatever the token comes from, and without one.
        for (tokens, given, sent) in [
            (&tokens, None, bearer(LOCAL)),
            (&tokens, Some("given"), bearer("given")),
            (&no_tokens, Some("given"), bearer("given")),
            (&no_tokens, None, None),
        ] {
            if url.contains('@') && given.is_none() {
                continue; // no token of its own is looked for there
            }
            let (run, seen) = proxy.run(&url, tokens, given);
            run.success();
            assert_eq!(seen, "", "{url}");
            assert_eq!(authorization(&server), sent, "{url}");
        }
    }
    // The other loopback address.
    if let Ok(v6) = ApiServer::start_at("[::1]:0").map(answering) {
        let (run, seen) = proxy.run(&v6.url(), &no_tokens, Some("given"));
        run.success();
        assert_eq!((seen.as_str(), authorization(&v6)), ("", bearer("given")));
    }
    // The witness: another host is reached through the proxy.
    let (run, seen) = proxy.run(&format!("http://rti.example:{port}"), &no_tokens, Some("given"));
    run.success();
    assert!(seen.starts_with(&format!("CONNECT rti.example:{port} ")), "{seen}");
}

#[test]
fn it_does_not_follow_a_redirection() {
    let elsewhere = answering(ApiServer::start());
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let answer = format!(
        "HTTP/1.1 307 Temporary Redirect\r\nLocation: {}/v1/server\r\nContent-Length: 0\r\n\
         Connection: close\r\n\r\n",
        elsewhere.url()
    );
    let redirecting = std::thread::spawn(move || {
        let mut reader = BufReader::new(listener.accept().unwrap().0);
        let mut head = String::new();
        while !head.ends_with("\r\n\r\n") && reader.read_line(&mut head).unwrap_or(0) > 0 {}
        let _ = reader.get_mut().write_all(answer.as_bytes());
        head
    });
    let tokens = TokenDirectory::new();
    tokens.leave(address, LOCAL);
    tokens.run(&["--rti", &format!("http://{address}"), "server", "info"]).exit(1);
    assert!(redirecting.join().unwrap().contains(LOCAL), "the first request has the token");
    assert!(elsewhere.requests().is_empty(), "{:#?}", elsewhere.requests());
}

#[test]
fn it_is_sent_over_https_too_once_the_certificate_is_checked() {
    let certificate = TestCertificate::generate();
    let server = answering(ApiServer::start_tls(&certificate));
    let url = server.url();
    assert!(url.starts_with("https://localhost:"), "{url}");
    let tokens = TokenDirectory::new();
    tokens.leave(server.address(), LOCAL);
    let anchors = certificate.file.text();
    tokens.run(&["--rti", &url, "--tls-trust-anchors", &anchors, "server", "info"]).success();
    assert_eq!(authorization(&server), bearer(LOCAL));
    // The name in the URL is the one the certificate is for, not the address of the token file.
    let other = TestCertificate::generate();
    tokens.run(&["--rti", &url, "--tls-trust-anchors", &other.file.text(), "server", "info"]).exit(5);
    assert!(server.requests().is_empty(), "{:#?}", server.requests());
}

#[test]
fn without_a_usable_file_the_request_goes_without_a_token() {
    let server = answering(ApiServer::start());
    let tokens = TokenDirectory::new();
    let file = tokens.file(server.address());
    let info = ["--rti", &server.url(), "server", "info"];
    // No file, and no directory at all.
    tokens.run(&info).success();
    assert_eq!(authorization(&server), None);
    run(&info).success();
    assert_eq!(authorization(&server), None);
    for unusable in ["", "\n", "two words", "line\r\nX-Other: line", "\u{e9}"] {
        tokens.leave_octets(server.address(), unusable.as_bytes());
        tokens.run(&info).success();
        assert_eq!(authorization(&server), None, "{unusable:?}");
    }
    tokens.leave_octets(server.address(), b"\xff\xfe");
    tokens.run(&info).success();
    assert_eq!(authorization(&server), None);
    std::fs::remove_file(&file).unwrap();
    std::fs::create_dir(&file).unwrap();
    tokens.run(&info).success();
    assert_eq!(authorization(&server), None);
}

/// Somebody else who writes in the directory of the tokens puts a link there, to a secret of the user, under
/// the name of the server he runs.
#[cfg(unix)]
#[test]
fn a_secret_that_another_user_points_at_is_not_sent() {
    let server = answering(ApiServer::start());
    let tokens = TokenDirectory::new();
    let secret = TempFile::new("id_secret", "the-secret-of-the-user\n");
    private(&secret.path, 0o600);
    std::os::unix::fs::symlink(&secret.path, tokens.file(server.address())).unwrap();
    let info = ["--rti", &server.url(), "server", "info"];
    for rights in [0o777, 0o700] {
        private(&tokens.path, rights);
        tokens.run(&info).success();
        assert_eq!(authorization(&server), None, "{rights:o}");
    }
    // Nor a file of the user with that name that the others can read.
    std::fs::remove_file(tokens.file(server.address())).unwrap();
    tokens.leave(server.address(), "public");
    private(&tokens.file(server.address()), 0o644);
    tokens.run(&info).success();
    assert_eq!(authorization(&server), None);
    private(&tokens.file(server.address()), 0o600);
    tokens.run(&info).success();
    assert_eq!(authorization(&server), bearer("public"));
}

#[test]
fn a_refusal_says_where_the_token_was_looked_for() {
    let server = ApiServer::start();
    let api_hint = "send the header `Authorization: Bearer <token>`";
    server.on(
        "GET",
        "/v1/server",
        error(401, "unauthenticated", "this request needs a token", Some(api_hint)),
    );
    let url = server.url();
    let tokens = TokenDirectory::new();
    let file = tokens.file(server.address()).display().to_string();
    let info = ["--rti", &url, "server", "info"];
    let give = "microrti-cli: this request needs a token\n\
                hint: give a token with --token-file FILE or the environment variable MICRORTI_TOKEN: ";
    #[track_caller]
    fn check(run: common::Run, starts: &str, contains: &str) {
        let run = run.exit(4);
        assert!(run.stderr.starts_with(starts) && run.stderr.contains(contains), "{contains}: {run:#?}");
        assert_eq!(run.stderr.lines().count(), 2, "{run:#?}");
        assert!(!run.stderr.contains("t0ken"), "{run:#?}");
    }
    // None anywhere: the file that was looked for.
    check(tokens.run(&info), give, &format!("no server on this host has left one for this user in {file}"));
    let localhost = format!("http://localhost:{}", server.address().port());
    let v6 = SocketAddr::from((std::net::Ipv6Addr::LOCALHOST, server.address().port()));
    let both = format!("{file} or {}", tokens.file(v6).display());
    check(tokens.run(&["--rti", &localhost, "server", "info"]), give, &both);
    // One that the server does not accept.
    tokens.leave(server.address(), "old-t0ken");
    check(tokens.run(&info), give, &format!("does not accept the one left in {file}"));
    check(tokens.run_with(&info, &[("MICRORTI_TOKEN", "t0ken")]), give, "comes from MICRORTI_TOKEN\n");
    let given = TempFile::new("token", "t0ken");
    let with_file = ["--rti", &url, "--token-file", &given.text(), "server", "info"];
    check(tokens.run(&with_file), give, &format!("comes from --token-file {}\n", given.text()));
    // With --json, the error of the API, unchanged.
    let json = tokens.run(&["--rti", &url, "--json", "server", "info"]).exit(4).json_error();
    let sent = serde_json::json!({"code": "unauthenticated", "message": "this request needs a token", "hint": api_hint});
    assert_eq!(json["error"], sent);
}

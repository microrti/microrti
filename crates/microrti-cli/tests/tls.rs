//! The administration API over HTTPS: a certificate checked against `--tls-trust-anchors`, refused
//! without it, accepted with `--tls-insecure`; the key exchange the tool offers.

use crate::common;

use common::{ApiServer, KeyExchangeOffer, TempFile, TestCertificate, X25519OnlyServer, ok, run};

#[test]
fn https_checks_the_certificate_of_the_server() {
    let certificate = TestCertificate::generate();
    let server = ApiServer::start_tls(&certificate);
    server.on("GET", "/v1/server", ok(r#"{"name":"secure"}"#));
    let url = server.url();
    assert!(url.starts_with("https://localhost:"), "{url}");

    let output =
        run(&["--rti", &url, "--tls-trust-anchors", &certificate.file.text(), "--json", "server", "info"])
            .success();
    assert_eq!(output.json(), serde_json::json!({"name": "secure"}));
    assert_eq!(server.only().target, "/v1/server");

    // Not trusted by the system: refused, with what to do.
    let output = run(&["--rti", &url, "server", "info"]).exit(5);
    assert!(output.stderr.contains("TLS"), "{output:#?}");
    assert!(output.stderr.contains("hint: the certificate of the server is not trusted"), "{output:#?}");

    // A test bench may accept anything.
    let output = run(&["--rti", &url, "--tls-insecure", "server", "info"]).success();
    assert_eq!(output.stdout, "name: secure\n");

    // Trust anchors that are not certificates.
    let junk = TempFile::new("junk.pem", "not a certificate\n");
    run(&["--rti", &url, "--tls-trust-anchors", &junk.text(), "server", "info"]).exit(2);
    run(&["--rti", &url, "--tls-trust-anchors", "/nonexistent/anchor.pem", "server", "info"]).exit(2);
}

/// The tool lists X25519, P-256 and P-384, in that order, and sends a key share for X25519, whatever the
/// version of rustls (from 0.23.48 the *ring* provider of rustls puts P-384 first). The update check uses
/// the same provider.
#[test]
fn the_tool_offers_x25519_first_with_its_key_share() {
    let certificate = TestCertificate::generate();
    let server = X25519OnlyServer::start(&certificate);
    let url = format!("https://localhost:{}", server.address.port());
    // The server leaves after the handshake: no answer.
    let output = run(&["--rti", &url, "--tls-trust-anchors", &certificate.file.text(), "server", "info"]);
    assert_ne!(output.code, Some(0), "{output:#?}");
    assert_eq!(server.offer(), KeyExchangeOffer::ours());
}

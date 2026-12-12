//! The administration API over HTTPS: a certificate checked against `--tls-trust-anchors`, refused
//! without it, accepted with `--tls-insecure`.

use crate::common;

use common::{ApiServer, TempFile, TestCertificate, ok, run};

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

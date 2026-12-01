//! The certificate and private key of the RTI: the formats OpenSSL and LibreSSL write are accepted, and
//! the ones TLS cannot use are refused with the reason and the remedy.
//!
//! The files of `tests/data/tls` are throwaway test material made with LibreSSL 3.3.6 (the `openssl` of
//! macOS), valid until 2126, for `localhost` and `127.0.0.1`:
//!
//! * `ec-explicit-*`: `openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -addext ...`,
//!   which gives the curve by explicit parameters in the key and in the certificate;
//! * `ec-sec1-key.pem`: `openssl ecparam -name prime256v1 -genkey` (an `EC PARAMETERS` block, then the
//!   SEC1 key), `ec-sec1-cert.pem` its certificate;
//! * `rsa-pkcs1-key.pem`: `openssl genrsa 2048`; `rsa-pkcs8-key.pem` the same key through
//!   `openssl pkcs8 -topk8 -nocrypt`; `rsa-cert.pem` its certificate, `rsa-v1-cert.pem` the same made
//!   without `-addext` (X.509 version 1);
//! * `rsa-pkcs1-encrypted-key.pem` (`openssl rsa -aes256`) and `rsa-pkcs8-encrypted-key.pem`
//!   (`openssl pkcs8 -topk8 -v2 aes-256-cbc`).

mod common;

use common::*;
use microrti_fedpro::transport::Listener;
use microrti_fedpro::{
    ClientSession, Endpoint, FedProError, ListenerConfig, ServerConfig, ServerTls, TlsMode, TrustAnchors,
};

fn data(name: &str) -> Vec<u8> {
    let path = format!("{}/tests/data/tls/{name}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read(&path).unwrap_or_else(|error| panic!("{path}: {error}"))
}

/// Starts a TLS listener with this material, then runs a call over a session that validates the
/// certificate.
async fn serves(certificate: Vec<u8>, key: Vec<u8>) {
    let listener = ListenerConfig::tls(loopback(), ServerTls::from_pem(certificate.clone(), key));
    let server = TestServer::start(ServerConfig::new(vec![listener])).await;
    let trusted = TlsMode::ServerAuth(TrustAnchors::Pem(certificate));
    let endpoint = Endpoint::tls("127.0.0.1", server.addr().port(), trusted);
    let (session, _callbacks) = ClientSession::connect(client_config(endpoint)).await.expect("connect");
    assert_eq!(session.call(echo_request("over TLS")).await, Ok(echo_response("over TLS")));
    assert_eq!(session.terminate().await, Ok(()));
    server.stop().await;
}

/// Binds a TLS listener with this material and returns the configuration error.
async fn refused(certificate: Vec<u8>, key: Vec<u8>) -> String {
    let listener = ListenerConfig::tls(loopback(), ServerTls::from_pem(certificate, key));
    match Listener::bind(&listener).await {
        Err(FedProError::Config(text)) => text,
        other => panic!("expected a configuration error, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_key_formats_openssl_writes_serve_tls_sessions() {
    bounded(async {
        // PKCS#1 and PKCS#8 RSA, SEC1 behind an EC PARAMETERS block, PKCS#8 ECDSA (rcgen).
        serves(data("rsa-cert.pem"), data("rsa-pkcs1-key.pem")).await;
        serves(data("rsa-cert.pem"), data("rsa-pkcs8-key.pem")).await;
        let sec1 = String::from_utf8(data("ec-sec1-key.pem")).expect("PEM text");
        assert!(sec1.starts_with("-----BEGIN EC PARAMETERS-----"), "the parameters block comes first");
        serves(data("ec-sec1-cert.pem"), sec1.into_bytes()).await;
        let generated = TestCertificate::generate();
        serves(generated.certificate_pem.into_bytes(), generated.key_pem.into_bytes()).await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explicit_curve_parameters_are_refused_with_the_remedy() {
    bounded(async {
        // The material of the report: LibreSSL's `req -newkey ec -pkeyopt ec_paramgen_curve:P-256`.
        let text = refused(data("ec-explicit-cert.pem"), data("ec-explicit-key.pem")).await;
        assert!(text.starts_with("private key: its elliptic curve is given by explicit parameters"), "{text}");
        assert!(text.contains("-pkeyopt ec_param_enc:named_curve"), "{text}");
        assert!(text.contains("issue the certificate again"), "{text}");
        // The certificate alone, with a key that is fine.
        let text = refused(data("ec-explicit-cert.pem"), data("rsa-pkcs1-key.pem")).await;
        assert!(text.starts_with("certificate chain: the public key of the certificate gives its elliptic curve by explicit parameters"), "{text}");
        assert!(text.contains("ec_param_enc:named_curve"), "{text}");
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_version_1_certificate_is_refused_with_the_remedy() {
    bounded(async {
        let text = refused(data("rsa-v1-cert.pem"), data("rsa-pkcs1-key.pem")).await;
        assert!(
            text.starts_with("certificate chain: the certificate is an X.509 version 1 certificate"),
            "{text}"
        );
        assert!(text.contains("-addext subjectAltName=DNS:HOST"), "{text}");
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn other_unusable_material_is_named() {
    bounded(async {
        for encrypted in ["rsa-pkcs1-encrypted-key.pem", "rsa-pkcs8-encrypted-key.pem"] {
            let text = refused(data("rsa-cert.pem"), data(encrypted)).await;
            assert!(text.starts_with("private key: the key is encrypted"), "{encrypted}: {text}");
        }
        // No key at all: the certificate given twice.
        let text = refused(data("rsa-cert.pem"), data("rsa-cert.pem")).await;
        assert!(text.starts_with("private key: no private key found; expected RSA, ECDSA"), "{text}");
        // A key that is fine but belongs to another certificate.
        let text = refused(data("rsa-cert.pem"), data("ec-sec1-key.pem")).await;
        assert!(text.starts_with("certificate and private key do not fit"), "{text}");
        // A PRIVATE KEY block whose content no supported algorithm can load (the start of a PKCS#8
        // structure naming Ed448, cut short).
        let unknown = "-----BEGIN PRIVATE KEY-----\nMEcCAQAwBQYDK2VxBDsEOQ==\n-----END PRIVATE KEY-----\n";
        let text = refused(data("rsa-cert.pem"), unknown.as_bytes().to_vec()).await;
        assert!(text.starts_with("private key: unsupported key ("), "{text}");
        assert!(text.contains("expected RSA, ECDSA on P-256 or P-384, or Ed25519"), "{text}");
    })
    .await;
}

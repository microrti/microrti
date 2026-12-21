//! The key exchange of TLS does not depend on the version of rustls the server is built with. The `tls`
//! and `wss` listeners and the `https` listener of the administration API take the first group the client
//! lists among X25519, P-256 and P-384, in one round trip when the client sent a key share for it (built
//! with rustls 0.23.49 and left to rustls, the choice would be P-384 whenever the client lists it, after a
//! HelloRetryRequest for a client that sent an X25519 key share, as most do). The reader of FOM modules
//! named by URL lists X25519, P-256 and P-384, in that order, with a key share for X25519 (from rustls
//! 0.23.48 the *ring* provider puts P-384 first). The federate side is in `microrti-fedpro`
//! (`session.rs`).

use crate::common;

use std::io::Write;
use std::net::{SocketAddr, TcpStream};
use std::sync::Arc;

use common::admin;
use common::{KeyExchangeOffer, OUR_GROUPS, TestCertificate, WAIT, X25519OnlyServer};
use microrti::{AdminListen, FomUrlReader, TransportKind};
use rustls::client::{Resumption, WebPkiServerVerifier};
use rustls::crypto::SupportedKxGroup;
use rustls::crypto::ring::kx_group::{SECP256R1, SECP384R1, X25519};
use rustls::{HandshakeKind, NamedGroup, SupportedProtocolVersion};

/// A verifier that trusts the certificate of the test server.
fn verifier(certificate: &TestCertificate) -> Arc<WebPkiServerVerifier> {
    let mut roots = rustls::RootCertStore::empty();
    for parsed in rustls_pemfile::certs(&mut certificate.certificate_pem.as_bytes()) {
        roots.add(parsed.expect("certificate")).expect("trust anchor");
    }
    WebPkiServerVerifier::builder_with_provider(Arc::new(roots), Arc::new(common::ring_provider()))
        .build()
        .expect("verifier")
}

/// The configuration of a TLS client of `version` that lists `groups` in that order, sends a key share for
/// the first one and keeps its sessions in `resumption`.
fn client(
    verifier: &Arc<WebPkiServerVerifier>,
    version: &'static SupportedProtocolVersion,
    groups: &[&'static dyn SupportedKxGroup],
    resumption: &Resumption,
) -> rustls::ClientConfig {
    let provider = rustls::crypto::CryptoProvider { kx_groups: groups.to_vec(), ..common::ring_provider() };
    let mut config = rustls::ClientConfig::builder_with_provider(Arc::new(provider))
        .with_protocol_versions(&[version])
        .expect("protocol version")
        .with_webpki_verifier(Arc::clone(verifier))
        .with_no_client_auth();
    config.resumption = resumption.clone();
    config
}

/// A TLS handshake of `config` with `address`, on a new connection where `before` is sent first.
fn handshake(
    address: SocketAddr,
    config: Arc<rustls::ClientConfig>,
    before: &[u8],
) -> (rustls::ClientConnection, TcpStream) {
    let name = rustls::pki_types::ServerName::try_from("localhost").expect("server name");
    let mut connection = rustls::ClientConnection::new(config, name).expect("client");
    let mut tcp = TcpStream::connect(address).expect("connect");
    tcp.set_read_timeout(Some(WAIT)).expect("timeout");
    tcp.write_all(before).expect("the bytes before the handshake");
    while connection.is_handshaking() {
        connection.complete_io(&mut tcp).expect("the TLS handshake");
    }
    (connection, tcp)
}

/// The group a handshake settled on, and the kind of handshake.
fn outcome(connection: &rustls::ClientConnection) -> (Option<NamedGroup>, Option<HandshakeKind>) {
    (connection.negotiated_key_exchange_group().map(|group| group.name()), connection.handshake_kind())
}

/// The group a handshake with `address` settles on, and the kind of handshake, for a client of `version`
/// that lists `groups` in that order and sends a key share for the first one.
fn key_exchange(
    address: SocketAddr,
    certificate: &TestCertificate,
    version: &'static SupportedProtocolVersion,
    groups: &[&'static dyn SupportedKxGroup],
) -> (Option<NamedGroup>, Option<HandshakeKind>) {
    let config = client(&verifier(certificate), version, groups, &Resumption::disabled());
    outcome(&handshake(address, Arc::new(config), &[]).0)
}

/// A server with the `tls`, `wss` and `https` listeners, and their addresses.
fn three_listeners() -> (common::TestRti, [(&'static str, SocketAddr); 3]) {
    let (rti, _api) = admin::start(|settings| {
        settings.admin.listen = Some(AdminListen::https(([127, 0, 0, 1], 0).into()));
    });
    let endpoint = rti.server().admin_endpoint().expect("the administration API");
    let admin: SocketAddr = endpoint.trim_start_matches("https://").parse().expect("the address of the API");
    let listeners = [
        ("tls", rti.socket_addr(TransportKind::Tls)),
        ("wss", rti.socket_addr(TransportKind::WebSocketSecure)),
        ("https", admin),
    ];
    (rti, listeners)
}

/// Clients by the order of their groups, and the group each one gets.
const CLIENTS: [(&[&dyn SupportedKxGroup], NamedGroup); 7] = [
    (&OUR_GROUPS, NamedGroup::X25519),
    (&[X25519, SECP384R1, SECP256R1], NamedGroup::X25519),
    (&[SECP384R1, X25519, SECP256R1], NamedGroup::secp384r1),
    (&[SECP256R1, X25519, SECP384R1], NamedGroup::secp256r1),
    (&[SECP256R1, SECP384R1], NamedGroup::secp256r1),
    (&[SECP384R1], NamedGroup::secp384r1),
    (&[SECP256R1], NamedGroup::secp256r1),
];

/// The `tls`, `wss` and `https` listeners of the server take the first group the client lists, in one
/// round trip; P-256 and P-384 alone are accepted. The `https` listener does the same over TLS 1.2 (no
/// HelloRetryRequest there, but rustls 0.23.49 would take P-384 there too).
#[test]
fn the_listeners_take_the_first_group_the_client_lists() {
    let (rti, [tls, wss, https]) = three_listeners();
    let listeners = [
        (tls.0, tls.1, &rustls::version::TLS13),
        (wss.0, wss.1, &rustls::version::TLS13),
        (https.0, https.1, &rustls::version::TLS13),
        ("https over TLS 1.2", https.1, &rustls::version::TLS12),
    ];
    for (listener, address, version) in listeners {
        for (groups, expected) in CLIENTS {
            let names: Vec<_> = groups.iter().map(|group| group.name()).collect();
            assert_eq!(
                key_exchange(address, &rti.certificate, version, groups),
                (Some(expected), Some(HandshakeKind::Full)),
                "{listener}, a client that lists {names:?}"
            );
        }
    }
    rti.shutdown();
}

/// A warning alert before the ClientHello (some clients send `user_canceled` before they close) is let pass
/// by the three listeners, and the handshake that follows takes the first group the client lists, in one
/// round trip: the reading of the ClientHello skips the alert. Built with rustls 0.23.49, a listener that
/// left the choice to rustls after such an alert would give P-384 after a HelloRetryRequest.
#[test]
fn a_handshake_after_a_warning_alert_takes_the_first_group_the_client_lists() {
    const USER_CANCELED: [u8; 7] = [21, 3, 3, 0, 2, 1, 90];
    let (rti, listeners) = three_listeners();
    let verifier = verifier(&rti.certificate);
    for (listener, address) in listeners {
        for (groups, expected) in
            [(&OUR_GROUPS[..], NamedGroup::X25519), (&[SECP256R1, X25519], NamedGroup::secp256r1)]
        {
            let config = client(&verifier, &rustls::version::TLS13, groups, &Resumption::disabled());
            let (connection, _) = handshake(address, Arc::new(config), &USER_CANCELED);
            assert_eq!(outcome(&connection), (Some(expected), Some(HandshakeKind::Full)), "{listener}");
        }
    }
    rti.shutdown();
}

/// A TLS 1.3 session made on a connection of one group resumes on a connection of another: the
/// configurations of the groups share one store of sessions.
#[test]
fn a_session_resumes_whatever_the_group_of_its_connection() {
    let (rti, listeners) = three_listeners();
    let verifier = verifier(&rti.certificate);
    for (listener, address) in listeners {
        let sessions = Resumption::in_memory_sessions(8);
        let first = client(&verifier, &rustls::version::TLS13, &OUR_GROUPS, &sessions);
        // rustls resumes a session only with the verifier and the client certificates that made it.
        let mut second = client(&verifier, &rustls::version::TLS13, &[SECP256R1], &sessions);
        second.client_auth_cert_resolver = Arc::clone(&first.client_auth_cert_resolver);
        let (mut connection, mut tcp) = handshake(address, Arc::new(first), &[]);
        assert_eq!(outcome(&connection), (Some(NamedGroup::X25519), Some(HandshakeKind::Full)), "{listener}");
        // The tickets follow the handshake.
        while connection.tls13_tickets_received() == 0 {
            assert_ne!(connection.read_tls(&mut tcp).expect("a ticket"), 0, "{listener}: no ticket");
            connection.process_new_packets().expect("a ticket");
        }
        let (connection, _) = handshake(address, Arc::new(second), &[]);
        assert_eq!(
            outcome(&connection),
            (Some(NamedGroup::secp256r1), Some(HandshakeKind::Resumed)),
            "{listener}"
        );
    }
    rti.shutdown();
}

/// The reader of FOM modules named by URL lists X25519, P-256 and P-384, and sends an X25519 key share.
#[test]
fn the_reader_of_fom_modules_offers_x25519_first_with_its_key_share() {
    let certificate = TestCertificate::generate();
    let server = X25519OnlyServer::start(&certificate);
    let reader = FomUrlReader::default()
        .with_root_certificates(certificate.certificate_pem.as_bytes())
        .expect("the certificate of the server");
    let url = format!("https://localhost:{}/fom.xml", server.address.port());
    // The server leaves after the handshake: the module itself is not read.
    assert!(reader.read_all([url.as_str()]).get(&url).is_some_and(|read| read.is_err()));
    assert_eq!(server.offer(), KeyExchangeOffer::ours());
}

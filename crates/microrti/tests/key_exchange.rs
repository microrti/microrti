//! The key exchange of TLS does not depend on the version of rustls the server is built with. The `tls`
//! and `wss` listeners and the `https` listener of the administration API take the first group the client
//! lists among X25519, P-256 and P-384, in one round trip when the client sent a key share for it (built
//! with rustls 0.23.49 and left to rustls, the choice would be P-384 whenever the client lists it, after a
//! HelloRetryRequest for a client that sent an X25519 key share, as most do). The reader of FOM modules
//! named by URL lists X25519, P-256 and P-384, in that order, with a key share for X25519 (from rustls
//! 0.23.48 the *ring* provider puts P-384 first). The federate side is in `microrti-fedpro`
//! (`session.rs`).

use crate::common;

use std::net::{SocketAddr, TcpStream};
use std::sync::Arc;

use common::admin;
use common::{KeyExchangeOffer, OUR_GROUPS, TestCertificate, WAIT, X25519OnlyServer};
use microrti::{AdminListen, FomUrlReader, TransportKind};
use rustls::crypto::SupportedKxGroup;
use rustls::crypto::ring::kx_group::{SECP256R1, SECP384R1, X25519};
use rustls::{HandshakeKind, NamedGroup, SupportedProtocolVersion};

/// The group a handshake with `address` settles on, and the kind of handshake, for a client of `version`
/// that lists `groups` in that order and sends a key share for the first one.
fn key_exchange(
    address: SocketAddr,
    certificate: &TestCertificate,
    version: &'static SupportedProtocolVersion,
    groups: &[&'static dyn SupportedKxGroup],
) -> (Option<NamedGroup>, Option<HandshakeKind>) {
    let mut roots = rustls::RootCertStore::empty();
    for parsed in rustls_pemfile::certs(&mut certificate.certificate_pem.as_bytes()) {
        roots.add(parsed.expect("certificate")).expect("trust anchor");
    }
    let provider = rustls::crypto::CryptoProvider { kx_groups: groups.to_vec(), ..common::ring_provider() };
    let config = rustls::ClientConfig::builder_with_provider(Arc::new(provider))
        .with_protocol_versions(&[version])
        .expect("protocol version")
        .with_root_certificates(roots)
        .with_no_client_auth();
    let name = rustls::pki_types::ServerName::try_from("localhost").expect("server name");
    let mut connection = rustls::ClientConnection::new(Arc::new(config), name).expect("client");
    let mut tcp = TcpStream::connect(address).expect("connect");
    tcp.set_read_timeout(Some(WAIT)).expect("timeout");
    while connection.is_handshaking() {
        connection.complete_io(&mut tcp).expect("the TLS handshake");
    }
    (connection.negotiated_key_exchange_group().map(|group| group.name()), connection.handshake_kind())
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
    let (rti, _api) = admin::start(|settings| {
        settings.admin.listen = Some(AdminListen::https(([127, 0, 0, 1], 0).into()));
    });
    let endpoint = rti.server().admin_endpoint().expect("the administration API");
    let admin: SocketAddr = endpoint.trim_start_matches("https://").parse().expect("the address of the API");
    let listeners = [
        ("tls", rti.socket_addr(TransportKind::Tls), &rustls::version::TLS13),
        ("wss", rti.socket_addr(TransportKind::WebSocketSecure), &rustls::version::TLS13),
        ("https", admin, &rustls::version::TLS13),
        ("https over TLS 1.2", admin, &rustls::version::TLS12),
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

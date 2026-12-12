//! Listening addresses of the RTI side: a port another listener already serves is refused, and a port
//! whose last connections are still in TIME_WAIT can be bound again at once (quick restart).

use crate::common;

use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};

use common::*;
use microrti_fedpro::transport::Listener;
use microrti_fedpro::{FedProError, ListenerConfig};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

fn v4(ip: Ipv4Addr, port: u16) -> ListenerConfig {
    ListenerConfig::tcp(SocketAddr::from((ip, port)))
}

/// Binds `config` and expects the refusal of a shared port, naming the address that was asked for.
async fn refused(config: ListenerConfig) -> String {
    match Listener::bind(&config).await {
        Err(FedProError::Transport(text)) => {
            assert!(text.contains(&format!("cannot listen on {}", config.addr)), "{text}");
            text
        }
        other => panic!("expected {} to be refused, got {other:?}", config.addr),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_port_another_listener_serves_is_refused() {
    bounded(async {
        // A specific address under a wildcard one (the case of a second RTI started on 127.0.0.1).
        let wildcard = Listener::bind(&v4(Ipv4Addr::UNSPECIFIED, 0)).await.expect("bind");
        let port = wildcard.local_addr().port();
        let text = refused(v4(Ipv4Addr::LOCALHOST, port)).await;
        if cfg!(target_vendor = "apple") {
            assert!(text.contains(&format!("0.0.0.0:{port}")), "the holder is named: {text}");
        }
        // The same address twice.
        refused(v4(Ipv4Addr::UNSPECIFIED, port)).await;
        drop(wildcard);
        // Now free: the specific address can be bound.
        let specific = Listener::bind(&v4(Ipv4Addr::LOCALHOST, port)).await.expect("the port is free again");

        // A wildcard address over a loopback one.
        let text = refused(v4(Ipv4Addr::UNSPECIFIED, port)).await;
        if cfg!(target_vendor = "apple") {
            assert!(text.contains(&format!("127.0.0.1:{port}")), "the holder is named: {text}");
        }
        drop(specific);

        // Port 0 is never shared: each listener gets a port of its own.
        let first = Listener::bind(&v4(Ipv4Addr::UNSPECIFIED, 0)).await.expect("bind");
        let second = Listener::bind(&v4(Ipv4Addr::LOCALHOST, 0)).await.expect("bind");
        assert_ne!(first.local_addr().port(), second.local_addr().port());
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_ipv6_wildcard_address_does_not_share_a_port_with_the_ipv4_one() {
    bounded(async {
        let v6_any = |port| ListenerConfig::tcp(SocketAddr::from((Ipv6Addr::UNSPECIFIED, port)));
        // Hosts without IPv6 have nothing to check.
        let Ok(probe) = Listener::bind(&v6_any(0)).await else { return };
        drop(probe);
        let wildcard = Listener::bind(&v4(Ipv4Addr::UNSPECIFIED, 0)).await.expect("bind");
        let port = wildcard.local_addr().port();
        // A dual-stack IPv6 listener would receive the IPv4 connections as well. Where the system makes
        // [::] IPv6 only (a Linux setting), both may listen and nothing is shared.
        match Listener::bind(&v6_any(port)).await {
            Err(FedProError::Transport(text)) => assert!(text.contains("cannot listen on [::]"), "{text}"),
            Err(other) => panic!("unexpected error {other:?}"),
            Ok(_) if cfg!(target_vendor = "apple") => panic!("macOS listens on both stacks"),
            Ok(_) => {}
        }
        drop(wildcard);
        // And the other way round.
        let dual = Listener::bind(&v6_any(0)).await.expect("bind");
        let port = dual.local_addr().port();
        if cfg!(target_vendor = "apple") {
            refused(v4(Ipv4Addr::LOCALHOST, port)).await;
            refused(v4(Ipv4Addr::UNSPECIFIED, port)).await;
        }
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_port_can_be_bound_again_while_its_connections_are_in_time_wait() {
    bounded(async {
        for ip in [Ipv4Addr::LOCALHOST, Ipv4Addr::UNSPECIFIED] {
            let listener = Listener::bind(&v4(ip, 0)).await.expect("bind");
            let port = listener.local_addr().port();
            let mut client = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).await.expect("connect");
            let incoming = listener.accept().await.expect("accept");
            let mut server_side = incoming.handshake(1024).await.expect("plain TCP");
            // The RTI side closes first (as when the RTI stops), so its side goes through TIME_WAIT.
            server_side.close().await.expect("close");
            drop(server_side);
            let mut rest = Vec::new();
            client.read_to_end(&mut rest).await.expect("end of stream");
            client.shutdown().await.expect("close the federate side");
            drop(client);
            drop(listener);
            // Bound again at once, as a restarted RTI does: the specific address, then the wildcard one
            // (whose trial bind of the loopback address meets the old connection).
            let again = Listener::bind(&v4(Ipv4Addr::LOCALHOST, port)).await.expect("bind again");
            drop(again);
            let again =
                Listener::bind(&v4(Ipv4Addr::UNSPECIFIED, port)).await.expect("bind the wildcard again");
            drop(again);
        }
    })
    .await;
}

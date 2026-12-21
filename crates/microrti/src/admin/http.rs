//! The connections of the administration API: HTTP/1.1, over TCP or TLS, on a runtime of its own. The peer
//! address of each connection is given to the router (`ConnectInfo`) for the rate limit.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::extract::ConnectInfo;
use hyper::body::Incoming;
use hyper_util::rt::{TokioIo, TokioTimer};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Semaphore, watch};
use tokio::task::JoinSet;
use tokio_rustls::TlsAcceptor;
use tracing::debug;

/// Connections served at once; others are closed at once.
const MAX_CONNECTIONS: usize = 256;

/// How long a client may take to send the headers of a request, and to complete a TLS handshake.
const HEADER_TIMEOUT: Duration = Duration::from_secs(10);

/// How long open connections may take to finish once the server stops.
const DRAIN: Duration = Duration::from_secs(2);

/// Accepts connections until `shutdown` turns true (or goes away), then lets the open ones finish their
/// response for a moment.
pub(crate) async fn serve(
    listener: TcpListener,
    tls: Option<TlsAcceptor>,
    router: Router,
    mut shutdown: watch::Receiver<bool>,
) {
    let slots = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            biased;
            _ = shutdown.changed() => break,
            Some(_) = connections.join_next(), if !connections.is_empty() => {}
            accepted = listener.accept() => {
                let (stream, peer) = match accepted {
                    Ok(accepted) => accepted,
                    Err(error) => {
                        // Out of descriptors, for example: wait a little rather than spin.
                        debug!(%error, "the administration listener could not accept a connection");
                        tokio::time::sleep(Duration::from_millis(50)).await;
                        continue;
                    }
                };
                let Ok(slot) = Arc::clone(&slots).try_acquire_owned() else {
                    debug!(%peer, "too many connections to the administration API: closed");
                    continue;
                };
                let (tls, router, shutdown) = (tls.clone(), router.clone(), shutdown.clone());
                connections.spawn(async move {
                    connection(stream, peer, tls, router, shutdown).await;
                    drop(slot);
                });
            }
        }
    }
    let _ = tokio::time::timeout(DRAIN, async { while connections.join_next().await.is_some() {} }).await;
    connections.abort_all();
}

async fn connection(
    stream: TcpStream,
    peer: SocketAddr,
    tls: Option<TlsAcceptor>,
    router: Router,
    shutdown: watch::Receiver<bool>,
) {
    let _ = stream.set_nodelay(true);
    match tls {
        None => http(stream, peer, router, shutdown).await,
        Some(acceptor) => match tokio::time::timeout(HEADER_TIMEOUT, acceptor.accept(stream)).await {
            Ok(Ok(stream)) => http(stream, peer, router, shutdown).await,
            Ok(Err(error)) => debug!(%peer, %error, "TLS handshake with the administration API failed"),
            Err(_) => debug!(%peer, "TLS handshake with the administration API timed out"),
        },
    }
}

async fn http<S>(stream: S, peer: SocketAddr, router: Router, mut shutdown: watch::Receiver<bool>)
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let service = hyper::service::service_fn(move |mut request: hyper::Request<Incoming>| {
        request.extensions_mut().insert(ConnectInfo(peer));
        let mut router = router.clone();
        async move { tower::Service::call(&mut router, request).await }
    });
    let connection = hyper::server::conn::http1::Builder::new()
        .timer(TokioTimer::new())
        .header_read_timeout(HEADER_TIMEOUT)
        .serve_connection(TokioIo::new(stream), service);
    tokio::pin!(connection);
    tokio::select! {
        served = connection.as_mut() => {
            if let Err(error) = served {
                debug!(%peer, %error, "administration API connection ended with an error");
            }
        }
        _ = shutdown.changed() => {
            connection.as_mut().graceful_shutdown();
            let _ = connection.await;
        }
    }
}

/// The *ring* provider of rustls, as before. rustls 0.23.48 deprecates its constructor, *ring* having no
/// post-quantum key exchange. The key exchange groups, and the order of preference among them, are those
/// of the rustls that is built: X25519 first up to 0.23.47, P-384 first from 0.23.48 (`Cargo.lock` of
/// the repository: X25519; see `the_tls_listener_settles_on_x25519_in_one_round_trip` in
/// `microrti-fedpro`).
#[allow(deprecated)]
fn ring_provider() -> rustls::crypto::CryptoProvider {
    rustls::crypto::ring::default_provider()
}

/// The TLS configuration of an `https` listener, from the certificate of the `tls` and `wss` listeners:
/// TLS 1.2 and 1.3, HTTP/1.1.
pub(crate) fn tls_acceptor(tls: &microrti_fedpro::ServerTls) -> Result<TlsAcceptor, String> {
    let mut chain: &[u8] = &tls.certificate_chain_pem;
    let certificates = rustls_pemfile::certs(&mut chain)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| format!("certificate chain: {error}"))?;
    let mut key: &[u8] = &tls.private_key_pem;
    let key = rustls_pemfile::private_key(&mut key)
        .map_err(|error| format!("private key: {error}"))?
        .ok_or_else(|| "no private key".to_owned())?;
    let provider = Arc::new(ring_provider());
    let mut config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|error| error.to_string())?
        .with_no_client_auth()
        .with_single_cert(certificates, key)
        .map_err(|error| error.to_string())?;
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(TlsAcceptor::from(Arc::new(config)))
}

//! The connections of the administration API: HTTP/1.1, over TCP or TLS, on a runtime of its own. The peer
//! address of each connection is given to the router (`ConnectInfo`) for the rate limit.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::extract::ConnectInfo;
use hyper::body::Incoming;
use hyper_util::rt::{TokioIo, TokioTimer};
use rustls::crypto::CryptoProvider;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Semaphore, watch};
use tokio::task::JoinSet;
use tokio_rustls::LazyConfigAcceptor;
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

/// The *ring* provider of rustls, whose constructor rustls 0.23.48 deprecates (*ring* has no post-quantum
/// key exchange), with the key exchange groups X25519, P-256 and P-384 in that order: those of the
/// listeners of `microrti-fedpro`, fixed there and here because *ring* puts P-384 first from rustls 0.23.48.
#[allow(deprecated)]
fn ring_provider() -> CryptoProvider {
    use rustls::crypto::ring::kx_group::{SECP256R1, SECP384R1, X25519};
    CryptoProvider {
        kx_groups: vec![X25519, SECP256R1, SECP384R1],
        ..rustls::crypto::ring::default_provider()
    }
}

/// The TLS handshakes of an `https` listener, with the rule of the `tls` and `wss` listeners of
/// `microrti-fedpro`: the key exchange group is the first group the client lists (its `supported_groups`)
/// among those of [`ring_provider`], and the handshake goes on with a configuration that has that group
/// only. rustls up to 0.23.48 chooses that way itself; from 0.23.49 it takes P-384 whenever the client
/// lists it, and a client that sent an X25519 key share, as browsers do, gets a HelloRetryRequest, one more
/// round trip. Here the choice is the same whatever the version of rustls.
#[derive(Clone)]
pub(crate) struct TlsAcceptor {
    /// One configuration per group of [`ring_provider`], in its order, with that group only.
    by_group: Arc<[(rustls::NamedGroup, Arc<rustls::ServerConfig>)]>,
    /// The configuration with every group, for a client that lists none of them: rustls refuses it.
    every_group: Arc<rustls::ServerConfig>,
}

impl TlsAcceptor {
    /// The TLS handshake over `stream`. Not bounded in time. As in `microrti-fedpro`, only a connection
    /// whose first record is a handshake record is read for its ClientHello first; anything else goes to
    /// rustls as it comes, with every group.
    async fn accept(&self, stream: TcpStream) -> std::io::Result<tokio_rustls::server::TlsStream<TcpStream>> {
        let mut first = [0; 1];
        let peeked = matches!(stream.peek(&mut first).await, Ok(1));
        if !peeked || rustls::ContentType::from(first[0]) != rustls::ContentType::Handshake {
            return tokio_rustls::TlsAcceptor::from(Arc::clone(&self.every_group)).accept(stream).await;
        }
        let hello = LazyConfigAcceptor::new(rustls::server::Acceptor::default(), stream).await?;
        let groups = hello.client_hello().named_groups().unwrap_or_default();
        let chosen = groups.iter().find_map(|listed| self.by_group.iter().find(|(group, _)| group == listed));
        let config = Arc::clone(chosen.map_or(&self.every_group, |(_, config)| config));
        hello.into_stream(config).await
    }
}

/// The TLS of an `https` listener, from the certificate of the `tls` and `wss` listeners: TLS 1.2 and 1.3,
/// HTTP/1.1, the key exchange of [`TlsAcceptor`].
pub(crate) fn tls_acceptor(tls: &microrti_fedpro::ServerTls) -> Result<TlsAcceptor, String> {
    let mut chain: &[u8] = &tls.certificate_chain_pem;
    let certificates = rustls_pemfile::certs(&mut chain)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| format!("certificate chain: {error}"))?;
    let mut key: &[u8] = &tls.private_key_pem;
    let key = rustls_pemfile::private_key(&mut key)
        .map_err(|error| format!("private key: {error}"))?
        .ok_or_else(|| "no private key".to_owned())?;
    let config = |provider: CryptoProvider| -> Result<rustls::ServerConfig, String> {
        let mut config = rustls::ServerConfig::builder_with_provider(Arc::new(provider))
            .with_safe_default_protocol_versions()
            .map_err(|error| error.to_string())?
            .with_no_client_auth()
            .with_single_cert(certificates.clone(), key.clone_key())
            .map_err(|error| error.to_string())?;
        config.alpn_protocols = vec![b"http/1.1".to_vec()];
        Ok(config)
    };
    let provider = ring_provider();
    let every_group = config(provider.clone())?;
    let mut by_group = Vec::with_capacity(provider.kx_groups.len());
    for group in &provider.kx_groups {
        // One store of sessions for all the configurations.
        let mut one = config(CryptoProvider { kx_groups: vec![*group], ..provider.clone() })?;
        one.session_storage = Arc::clone(&every_group.session_storage);
        by_group.push((group.name(), Arc::new(one)));
    }
    Ok(TlsAcceptor { by_group: by_group.into(), every_group: Arc::new(every_group) })
}

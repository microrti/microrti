//! The connections of the administration API: HTTP/1.1, over TCP or TLS, on a runtime of its own. The peer
//! address of each connection is given to the router (`ConnectInfo`) for the rate limit.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::extract::ConnectInfo;
use hyper::body::Incoming;
use hyper_util::rt::{TokioIo, TokioTimer};
use microrti_fedpro::transport::TlsAcceptor;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Semaphore, watch};
use tokio::task::JoinSet;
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

/// The TLS of an `https` listener, from the certificate of the `tls` and `wss` listeners: TLS 1.2 and 1.3,
/// HTTP/1.1, and the key exchange of those listeners (`TlsAcceptor` of `microrti-fedpro`: the first group
/// the client lists among X25519, P-256 and P-384, whatever the version of rustls).
pub(crate) fn tls_acceptor(tls: &microrti_fedpro::ServerTls) -> Result<TlsAcceptor, String> {
    let mut chain: &[u8] = &tls.certificate_chain_pem;
    let certificates = rustls_pemfile::certs(&mut chain)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| format!("certificate chain: {error}"))?;
    let mut key: &[u8] = &tls.private_key_pem;
    let key = rustls_pemfile::private_key(&mut key)
        .map_err(|error| format!("private key: {error}"))?
        .ok_or_else(|| "no private key".to_owned())?;
    TlsAcceptor::new(|provider| {
        let mut config = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|error| error.to_string())?
            .with_no_client_auth()
            .with_single_cert(certificates.clone(), key.clone_key())
            .map_err(|error| error.to_string())?;
        config.alpn_protocols = vec![b"http/1.1".to_vec()];
        Ok(config)
    })
}

#[cfg(test)]
mod tests {
    use rustls::NamedGroup::{X448, X25519, secp256r1, secp384r1};

    use super::*;

    /// Each configuration of the `https` listener is one of the API (HTTP/1.1, the certificate of the
    /// listeners) with the group the client lists first, or every group, and all keep one store of sessions.
    #[test]
    fn the_https_listener_has_one_configuration_per_group() {
        let generated = rcgen::generate_simple_self_signed(vec!["localhost".to_owned()]).unwrap();
        let tls =
            microrti_fedpro::ServerTls::from_pem(generated.cert.pem(), generated.signing_key.serialize_pem());
        let acceptor = tls_acceptor(&tls).unwrap();
        let every = acceptor.config_for(&[]);
        for (listed, chosen) in [
            (&[X25519, secp256r1][..], &[X25519][..]),
            (&[secp256r1, X25519], &[secp256r1]),
            (&[X448, secp384r1], &[secp384r1]),
            (&[X448], &[X25519, secp256r1, secp384r1]),
        ] {
            let config = acceptor.config_for(listed);
            let groups: Vec<_> =
                config.crypto_provider().kx_groups.iter().map(|group| group.name()).collect();
            assert_eq!(groups, chosen, "{listed:?}");
            assert_eq!(config.alpn_protocols, [b"http/1.1".to_vec()], "{listed:?}");
            assert!(Arc::ptr_eq(&config.session_storage, &every.session_storage), "{listed:?}");
        }
    }
}

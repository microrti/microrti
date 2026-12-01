//! The transport layer (IEEE 1516.1-2025, 12.13.5): one message stream abstraction over TCP, TLS 1.3,
//! WebSocket and secure WebSocket.
//!
//! * TCP and TLS carry the protocol messages back to back in the byte stream.
//! * WebSocket carries them in binary data frames only (12.13.5.2); this implementation sends one protocol
//!   message per binary frame and accepts any split of the byte stream over frames (several messages in
//!   one frame, one message over several frames). No subprotocol or extension is negotiated and no ping
//!   is ever sent.
//! * TLS is restricted to version 1.3. The federate either validates the RTI certificate against
//!   configured trust anchors or uses encryption only (12.13.5.1); the RTI presents a certificate chain
//!   and proves possession of its private key in both cases.

use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;

use bytes::Bytes;
use futures_util::{Sink, SinkExt, Stream, StreamExt};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::{TlsAcceptor, TlsConnector};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Error as WsError;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;

use crate::config::{Endpoint, ListenerConfig, ServerTls, TlsMode, TransportKind, TrustAnchors};
use crate::error::FedProError;
use crate::frame::{Decoder, Frame};

type BoxedRead = Box<dyn AsyncRead + Send + Unpin>;
type BoxedWrite = Box<dyn AsyncWrite + Send + Unpin>;
type WsSource = Pin<Box<dyn Stream<Item = Result<WsMessage, WsError>> + Send>>;
type WsSink = Pin<Box<dyn Sink<WsMessage, Error = WsError> + Send>>;

/// Messages up to this size are gathered into one write when several are sent together.
const COALESCE_LIMIT: usize = 64 * 1024;

enum ReadHalf {
    Bytes(BoxedRead),
    WebSocket(WsSource),
}

enum WriteHalf {
    Bytes(BoxedWrite),
    WebSocket(WsSink),
}

/// The receiving half of a [`MessageStream`].
pub struct MessageReader {
    inner: ReadHalf,
    decoder: Decoder,
}

impl MessageReader {
    /// Receives the next protocol message.
    ///
    /// `Ok(None)` means the peer closed the connection between two messages. A malformed message gives
    /// [`FedProError::Protocol`], a broken connection [`FedProError::Transport`]; in both cases the reader
    /// must not be used any more.
    pub async fn recv(&mut self) -> Result<Option<Frame>, FedProError> {
        loop {
            if let Some(frame) = self.decoder.decode()? {
                return Ok(Some(frame));
            }
            match &mut self.inner {
                ReadHalf::Bytes(io) => {
                    let buffer = self.decoder.buffer_mut();
                    if buffer.capacity() - buffer.len() < 4096 {
                        buffer.reserve(32 * 1024);
                    }
                    let read =
                        io.read_buf(buffer).await.map_err(|error| FedProError::transport("read", error))?;
                    if read == 0 {
                        return self.end_of_stream();
                    }
                }
                ReadHalf::WebSocket(source) => match source.next().await {
                    Some(Ok(WsMessage::Binary(data))) => self.decoder.feed(&data),
                    Some(Ok(WsMessage::Text(_))) => {
                        return Err(FedProError::Protocol("WebSocket text data frame received".to_owned()));
                    }
                    Some(Ok(WsMessage::Close(_))) | None => return self.end_of_stream(),
                    Some(Ok(_)) => {}
                    Some(Err(WsError::ConnectionClosed | WsError::AlreadyClosed)) => {
                        return self.end_of_stream();
                    }
                    Some(Err(WsError::Capacity(error))) => {
                        return Err(FedProError::Protocol(format!("WebSocket message too large: {error}")));
                    }
                    Some(Err(error)) => return Err(FedProError::transport("WebSocket read", error)),
                },
            }
        }
    }

    fn end_of_stream(&self) -> Result<Option<Frame>, FedProError> {
        if self.decoder.buffered() == 0 {
            Ok(None)
        } else {
            Err(FedProError::Transport("connection closed in the middle of a message".to_owned()))
        }
    }
}

/// The sending half of a [`MessageStream`].
pub struct MessageWriter {
    inner: WriteHalf,
    scratch: Vec<u8>,
}

impl MessageWriter {
    /// Sends one encoded protocol message and flushes.
    pub async fn send(&mut self, message: Bytes) -> Result<(), FedProError> {
        self.send_all(std::slice::from_ref(&message)).await
    }

    /// Sends several encoded protocol messages in order and flushes once.
    pub async fn send_all(&mut self, messages: &[Bytes]) -> Result<(), FedProError> {
        match &mut self.inner {
            WriteHalf::Bytes(io) => {
                let failed = |error| FedProError::transport("write", error);
                if let [message] = messages {
                    io.write_all(message).await.map_err(failed)?;
                } else {
                    self.scratch.clear();
                    for message in messages {
                        if !self.scratch.is_empty() && self.scratch.len() + message.len() > COALESCE_LIMIT {
                            io.write_all(&self.scratch).await.map_err(failed)?;
                            self.scratch.clear();
                        }
                        if message.len() >= COALESCE_LIMIT {
                            io.write_all(message).await.map_err(failed)?;
                        } else {
                            self.scratch.extend_from_slice(message);
                        }
                    }
                    if !self.scratch.is_empty() {
                        io.write_all(&self.scratch).await.map_err(failed)?;
                        self.scratch.clear();
                    }
                }
                io.flush().await.map_err(failed)
            }
            WriteHalf::WebSocket(sink) => {
                let failed = |error| FedProError::transport("WebSocket write", error);
                for message in messages {
                    sink.feed(WsMessage::Binary(message.clone())).await.map_err(failed)?;
                }
                sink.flush().await.map_err(failed)
            }
        }
    }

    /// Closes the sending direction in an orderly way (TCP FIN, TLS close notification, WebSocket close
    /// frame). The peer then sees the end of the stream after the last message.
    pub async fn close(&mut self) -> Result<(), FedProError> {
        match &mut self.inner {
            WriteHalf::Bytes(io) => {
                io.shutdown().await.map_err(|error| FedProError::transport("close", error))
            }
            WriteHalf::WebSocket(sink) => match sink.close().await {
                Ok(()) | Err(WsError::ConnectionClosed | WsError::AlreadyClosed) => Ok(()),
                Err(error) => Err(FedProError::transport("WebSocket close", error)),
            },
        }
    }
}

/// A bidirectional stream of protocol messages over one transport connection.
pub struct MessageStream {
    reader: MessageReader,
    writer: MessageWriter,
    kind: TransportKind,
    peer_addr: Option<SocketAddr>,
}

impl std::fmt::Debug for MessageStream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MessageStream").field("kind", &self.kind).field("peer_addr", &self.peer_addr).finish()
    }
}

impl MessageStream {
    /// Opens a connection to `endpoint` (federate side), including the TLS and WebSocket handshakes.
    ///
    /// The call is not bounded in time; wrap it in a timeout. Messages larger than `max_message_size`
    /// bytes are refused when received.
    pub async fn connect(endpoint: &Endpoint, max_message_size: usize) -> Result<MessageStream, FedProError> {
        let tcp = TcpStream::connect((endpoint.host.as_str(), endpoint.port))
            .await
            .map_err(|error| FedProError::Transport(format!("cannot connect to {endpoint}: {error}")))?;
        let peer_addr = tcp.peer_addr().ok();
        // Messages are small request/response units: never wait for more data before sending.
        let _ = tcp.set_nodelay(true);
        let (inner_reader, inner_writer) = match endpoint.kind {
            TransportKind::Tcp => split_bytes(tcp),
            TransportKind::Tls => split_bytes(tls_connect(endpoint, tcp).await?),
            TransportKind::WebSocket => ws_connect(endpoint, tcp, max_message_size).await?,
            TransportKind::WebSocketSecure => {
                ws_connect(endpoint, tls_connect(endpoint, tcp).await?, max_message_size).await?
            }
        };
        Ok(MessageStream::assemble(inner_reader, inner_writer, endpoint.kind, peer_addr, max_message_size))
    }

    fn assemble(
        reader: ReadHalf,
        writer: WriteHalf,
        kind: TransportKind,
        peer_addr: Option<SocketAddr>,
        max_message_size: usize,
    ) -> MessageStream {
        MessageStream {
            reader: MessageReader { inner: reader, decoder: Decoder::new(max_message_size) },
            writer: MessageWriter { inner: writer, scratch: Vec::new() },
            kind,
            peer_addr,
        }
    }

    /// The transport of this connection.
    pub fn kind(&self) -> TransportKind {
        self.kind
    }

    /// Address of the peer, when the operating system reports it.
    pub fn peer_addr(&self) -> Option<SocketAddr> {
        self.peer_addr
    }

    /// Receives the next protocol message; see [`MessageReader::recv`].
    pub async fn recv(&mut self) -> Result<Option<Frame>, FedProError> {
        self.reader.recv().await
    }

    /// Sends one encoded protocol message; see [`MessageWriter::send`].
    pub async fn send(&mut self, message: Bytes) -> Result<(), FedProError> {
        self.writer.send(message).await
    }

    /// Closes the sending direction; see [`MessageWriter::close`].
    pub async fn close(&mut self) -> Result<(), FedProError> {
        self.writer.close().await
    }

    /// Splits the stream so that receiving and sending can proceed independently (12.13.5: both sides
    /// send at the same time).
    pub fn split(self) -> (MessageReader, MessageWriter) {
        (self.reader, self.writer)
    }
}

fn split_bytes<S>(io: S) -> (ReadHalf, WriteHalf)
where
    S: AsyncRead + AsyncWrite + Send + Unpin + 'static,
{
    let (reader, writer) = tokio::io::split(io);
    (ReadHalf::Bytes(Box::new(reader)), WriteHalf::Bytes(Box::new(writer)))
}

fn split_websocket<S>(websocket: WebSocketStream<S>) -> (ReadHalf, WriteHalf)
where
    S: AsyncRead + AsyncWrite + Send + Unpin + 'static,
{
    let (sink, source) = websocket.split();
    (ReadHalf::WebSocket(Box::pin(source)), WriteHalf::WebSocket(Box::pin(sink)))
}

fn websocket_config(max_message_size: usize) -> WebSocketConfig {
    // One WebSocket message may hold several protocol messages: leave some room above one message.
    let limit = max_message_size.saturating_add(1024 * 1024);
    WebSocketConfig::default().max_message_size(Some(limit)).max_frame_size(Some(limit))
}

async fn ws_connect<S>(
    endpoint: &Endpoint,
    io: S,
    max_message_size: usize,
) -> Result<(ReadHalf, WriteHalf), FedProError>
where
    S: AsyncRead + AsyncWrite + Send + Unpin + 'static,
{
    let url = format!("{}://{}{}", endpoint.kind.scheme(), endpoint.authority(), endpoint.path);
    let (websocket, _response) =
        tokio_tungstenite::client_async_with_config(url, io, Some(websocket_config(max_message_size)))
            .await
            .map_err(|error| {
                FedProError::Transport(format!("WebSocket handshake with {endpoint} failed: {error}"))
            })?;
    Ok(split_websocket(websocket))
}

async fn tls_connect(
    endpoint: &Endpoint,
    tcp: TcpStream,
) -> Result<tokio_rustls::client::TlsStream<TcpStream>, FedProError> {
    let config = client_tls_config(&endpoint.tls)?;
    let name = endpoint.server_name.as_deref().unwrap_or(&endpoint.host);
    let server_name = ServerName::try_from(name.to_owned()).map_err(|error| {
        FedProError::Config(format!("`{name}` cannot be used as a TLS server name: {error}"))
    })?;
    TlsConnector::from(Arc::new(config))
        .connect(server_name, tcp)
        .await
        .map_err(|error| FedProError::Transport(format!("TLS handshake with {endpoint} failed: {error}")))
}

fn crypto_provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

fn parse_certificates(pem: &[u8], what: &str) -> Result<Vec<CertificateDer<'static>>, FedProError> {
    let mut reader = pem;
    let certificates = rustls_pemfile::certs(&mut reader)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| FedProError::Config(format!("{what}: invalid PEM: {error}")))?;
    if certificates.is_empty() {
        return Err(FedProError::Config(format!("{what}: no certificate found")));
    }
    Ok(certificates)
}

fn parse_private_key(pem: &[u8]) -> Result<PrivateKeyDer<'static>, FedProError> {
    let mut reader = pem;
    rustls_pemfile::private_key(&mut reader)
        .map_err(|error| FedProError::Config(format!("private key: invalid PEM: {error}")))?
        .ok_or_else(|| FedProError::Config("private key: no private key found".to_owned()))
}

/// Builds the TLS 1.3 configuration of the federate side.
fn client_tls_config(mode: &TlsMode) -> Result<rustls::ClientConfig, FedProError> {
    let provider = crypto_provider();
    let builder = rustls::ClientConfig::builder_with_provider(provider.clone())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|error| FedProError::Config(format!("TLS 1.3 is not available: {error}")))?;
    match mode {
        TlsMode::EncryptionOnly => Ok(builder
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(EncryptionOnly {
                algorithms: provider.signature_verification_algorithms,
            }))
            .with_no_client_auth()),
        TlsMode::ServerAuth(anchors) => {
            let pem = match anchors {
                TrustAnchors::Pem(pem) => pem.clone(),
                TrustAnchors::PemFile(path) => std::fs::read(path).map_err(|error| {
                    FedProError::Config(format!("cannot read trust anchors {}: {error}", path.display()))
                })?,
            };
            let mut roots = rustls::RootCertStore::empty();
            for certificate in parse_certificates(&pem, "trust anchors")? {
                roots.add(certificate).map_err(|error| {
                    FedProError::Config(format!("trust anchors: unusable certificate: {error}"))
                })?;
            }
            Ok(builder.with_root_certificates(roots).with_no_client_auth())
        }
    }
}

/// Builds the TLS 1.3 configuration of the RTI side.
fn server_tls_config(tls: &ServerTls) -> Result<rustls::ServerConfig, FedProError> {
    let certificates = parse_certificates(&tls.certificate_chain_pem, "certificate chain")?;
    let key = parse_private_key(&tls.private_key_pem)?;
    rustls::ServerConfig::builder_with_provider(crypto_provider())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|error| FedProError::Config(format!("TLS 1.3 is not available: {error}")))?
        .with_no_client_auth()
        .with_single_cert(certificates, key)
        .map_err(|error| FedProError::Config(format!("certificate and private key do not fit: {error}")))
}

/// Certificate verifier of the encryption-only mode (12.13.5.1 a): any certificate is accepted, but the
/// handshake signature must still prove that the RTI holds the matching private key.
#[derive(Debug)]
struct EncryptionOnly {
    algorithms: rustls::crypto::WebPkiSupportedAlgorithms,
}

impl rustls::client::danger::ServerCertVerifier for EncryptionOnly {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        certificate: &CertificateDer<'_>,
        signature: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, certificate, signature, &self.algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        certificate: &CertificateDer<'_>,
        signature: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, certificate, signature, &self.algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.algorithms.supported_schemes()
    }
}

/// A listening address of the RTI side.
pub struct Listener {
    tcp: TcpListener,
    kind: TransportKind,
    tls: Option<TlsAcceptor>,
    local_addr: SocketAddr,
}

impl std::fmt::Debug for Listener {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Listener").field("kind", &self.kind).field("local_addr", &self.local_addr).finish()
    }
}

impl Listener {
    /// Binds the address of `config` (port 0 lets the system choose) and prepares TLS when required.
    pub async fn bind(config: &ListenerConfig) -> Result<Listener, FedProError> {
        let tls = if config.kind.is_secure() {
            let material = config.tls.as_ref().ok_or_else(|| {
                FedProError::Config(format!(
                    "the {} listener on {} needs a certificate and a private key",
                    config.kind, config.addr
                ))
            })?;
            Some(TlsAcceptor::from(Arc::new(server_tls_config(material)?)))
        } else {
            None
        };
        let tcp = TcpListener::bind(config.addr)
            .await
            .map_err(|error| FedProError::Transport(format!("cannot listen on {}: {error}", config.addr)))?;
        let local_addr = tcp.local_addr().map_err(|error| FedProError::transport("local address", error))?;
        Ok(Listener { tcp, kind: config.kind, tls, local_addr })
    }

    /// The bound address, with the port the system chose when port 0 was requested.
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// The transport spoken on this address.
    pub fn kind(&self) -> TransportKind {
        self.kind
    }

    /// Waits for the next TCP connection. The TLS and WebSocket handshakes are left to
    /// [`Incoming::handshake`] so that a slow peer does not delay other connections.
    pub async fn accept(&self) -> Result<Incoming, FedProError> {
        let (tcp, peer_addr) =
            self.tcp.accept().await.map_err(|error| FedProError::transport("accept", error))?;
        let _ = tcp.set_nodelay(true);
        Ok(Incoming { tcp, peer_addr, kind: self.kind, tls: self.tls.clone() })
    }
}

/// An accepted TCP connection whose transport handshakes are still to be done.
pub struct Incoming {
    tcp: TcpStream,
    peer_addr: SocketAddr,
    kind: TransportKind,
    tls: Option<TlsAcceptor>,
}

impl Incoming {
    /// Address of the connecting federate.
    pub fn peer_addr(&self) -> SocketAddr {
        self.peer_addr
    }

    /// The transport of the listener that accepted the connection.
    pub(crate) fn kind(&self) -> TransportKind {
        self.kind
    }

    /// Performs the TLS and WebSocket handshakes the transport requires.
    ///
    /// The call is not bounded in time; wrap it in a timeout.
    pub async fn handshake(self, max_message_size: usize) -> Result<MessageStream, FedProError> {
        self.accept_transport(max_message_size).await.map_err(HandshakeError::into_error)
    }

    /// [`Incoming::handshake`], telling a failed TLS handshake from the others.
    pub(crate) async fn accept_transport(
        self,
        max_message_size: usize,
    ) -> Result<MessageStream, HandshakeError> {
        let Incoming { tcp, peer_addr, kind, tls } = self;
        let (reader, writer) = match (kind, tls) {
            (TransportKind::Tcp, _) => split_bytes(tcp),
            (TransportKind::WebSocket, _) => ws_accept(tcp, max_message_size).await?,
            (TransportKind::Tls, Some(acceptor)) => split_bytes(tls_accept(&acceptor, tcp).await?),
            (TransportKind::WebSocketSecure, Some(acceptor)) => {
                ws_accept(tls_accept(&acceptor, tcp).await?, max_message_size).await?
            }
            (TransportKind::Tls | TransportKind::WebSocketSecure, None) => {
                return Err(FedProError::Config("secure listener without TLS material".to_owned()).into());
            }
        };
        Ok(MessageStream::assemble(reader, writer, kind, Some(peer_addr), max_message_size))
    }
}

/// Why the transport handshakes of an incoming connection failed.
#[derive(Debug)]
pub(crate) enum HandshakeError {
    /// The peer sent something that is not an acceptable TLS handshake, or refused the certificate of the
    /// RTI with an alert: worth telling the operator.
    Tls(FedProError),
    /// Anything else, among which a peer that closed or reset the connection in the middle of the TLS
    /// handshake, as port scans do.
    Other(FedProError),
}

impl HandshakeError {
    pub(crate) fn into_error(self) -> FedProError {
        match self {
            HandshakeError::Tls(error) | HandshakeError::Other(error) => error,
        }
    }
}

impl From<FedProError> for HandshakeError {
    fn from(error: FedProError) -> Self {
        HandshakeError::Other(error)
    }
}

async fn tls_accept(
    acceptor: &TlsAcceptor,
    tcp: TcpStream,
) -> Result<tokio_rustls::server::TlsStream<TcpStream>, HandshakeError> {
    acceptor.accept(tcp).await.map_err(|error| {
        let peer_left = matches!(
            error.kind(),
            std::io::ErrorKind::UnexpectedEof
                | std::io::ErrorKind::ConnectionReset
                | std::io::ErrorKind::ConnectionAborted
                | std::io::ErrorKind::BrokenPipe
        );
        let error = FedProError::transport("TLS handshake", error);
        if peer_left { HandshakeError::Other(error) } else { HandshakeError::Tls(error) }
    })
}

async fn ws_accept<S>(io: S, max_message_size: usize) -> Result<(ReadHalf, WriteHalf), FedProError>
where
    S: AsyncRead + AsyncWrite + Send + Unpin + 'static,
{
    let websocket = tokio_tungstenite::accept_async_with_config(io, Some(websocket_config(max_message_size)))
        .await
        .map_err(|error| FedProError::transport("WebSocket handshake", error))?;
    Ok(split_websocket(websocket))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    const MAX: usize = 1 << 20;

    /// A self-signed certificate for 127.0.0.1, as PEM certificate and key.
    fn self_signed() -> (String, String) {
        let generated = rcgen::generate_simple_self_signed(vec!["127.0.0.1".to_owned()]).unwrap();
        (generated.cert.pem(), generated.signing_key.serialize_pem())
    }

    /// What the handshakes of the next connection to `listener` give while `peer` plays the other side.
    async fn accepted(listener: &Listener, peer: impl Future<Output = ()>) -> Option<HandshakeError> {
        let server = async { listener.accept().await.unwrap().accept_transport(MAX).await.err() };
        let both = async { tokio::join!(server, peer).0 };
        tokio::time::timeout(Duration::from_secs(20), both).await.expect("the handshakes end")
    }

    #[tokio::test]
    async fn a_failed_tls_handshake_is_told_from_a_peer_that_left() {
        let (certificate, key) = self_signed();
        let tls = ServerTls::from_pem(certificate.clone(), key);
        let listener = Listener::bind(&ListenerConfig::tls(([127, 0, 0, 1], 0).into(), tls)).await.unwrap();
        let addr = listener.local_addr();
        let endpoint = |anchor: String| {
            Endpoint::tls(
                "127.0.0.1",
                addr.port(),
                TlsMode::ServerAuth(TrustAnchors::Pem(anchor.into_bytes())),
            )
        };

        // A port scan opens the connection and closes it: nothing to report.
        let scan = accepted(&listener, async { drop(TcpStream::connect(addr).await.unwrap()) }).await;
        assert!(matches!(scan, Some(HandshakeError::Other(_))), "{scan:?}");

        // A federate that speaks the Federate Protocol without TLS.
        let plain = accepted(&listener, async {
            let mut tcp = TcpStream::connect(addr).await.unwrap();
            tcp.write_all(&[0; 24]).await.unwrap();
            let _ = tcp.read(&mut [0; 64]).await;
        })
        .await;
        assert!(matches!(plain, Some(HandshakeError::Tls(_))), "{plain:?}");

        // A federate that does not trust the certificate of the RTI tells it so with an alert.
        let (stranger, _) = self_signed();
        let distrust = accepted(&listener, async {
            assert!(MessageStream::connect(&endpoint(stranger), MAX).await.is_err());
        })
        .await;
        assert!(
            matches!(&distrust, Some(HandshakeError::Tls(error)) if error.to_string().contains("alert")),
            "{distrust:?}"
        );

        // A federate that trusts it gets through.
        let trusted = accepted(&listener, async {
            let _stream = MessageStream::connect(&endpoint(certificate), MAX).await.unwrap();
        })
        .await;
        assert!(trusted.is_none(), "{trusted:?}");
    }
}

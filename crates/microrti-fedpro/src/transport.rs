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
//!   and proves possession of its private key in both cases. The key exchange group is X25519, P-256 or
//!   P-384: the federate lists them in that order, the RTI takes the first one the federate lists, whatever
//!   the version of rustls.

use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use futures_util::{Sink, SinkExt, Stream, StreamExt};
use rustls::crypto::CryptoProvider;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::TlsConnector;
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

/// `WSAENOBUFS`, what `connect` gives on Windows when the system finds no local port. It also gives it now
/// and then with thousands of ports free, at the moment it has handed out the last port of its range and
/// starts again at the first; the same `connect` then succeeds. No other system has an error of this number.
const NO_LOCAL_PORT: i32 = 10055;

/// The wait before each new attempt after [`NO_LOCAL_PORT`]; when they are used up the error is reported.
const NO_LOCAL_PORT_WAITS: [Duration; 3] =
    [Duration::from_millis(10), Duration::from_millis(50), Duration::from_millis(100)];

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
    /// must not be used any more. An HLA service message larger than the maximum message size is read
    /// to its end without being kept and returned as
    /// [`Message::Oversized`](crate::frame::Message::Oversized).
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
        if self.decoder.is_between_messages() {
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
    local_addr: Option<SocketAddr>,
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
    /// bytes are refused when received. A connection that Windows refuses for want of a local port (error
    /// 10055) is tried again, three times at most, after short waits.
    pub async fn connect(endpoint: &Endpoint, max_message_size: usize) -> Result<MessageStream, FedProError> {
        let failed = |error| FedProError::Transport(format!("cannot connect to {endpoint}: {error}"));
        let addrs = tokio::net::lookup_host((endpoint.host.as_str(), endpoint.port)).await.map_err(failed)?;
        let tcp = connect_first(addrs, TcpStream::connect).await.map_err(failed)?;
        let peer_addr = tcp.peer_addr().ok();
        let local_addr = tcp.local_addr().ok();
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
        let addrs = (peer_addr, local_addr);
        Ok(MessageStream::assemble(inner_reader, inner_writer, endpoint.kind, addrs, max_message_size))
    }

    fn assemble(
        reader: ReadHalf,
        writer: WriteHalf,
        kind: TransportKind,
        (peer_addr, local_addr): (Option<SocketAddr>, Option<SocketAddr>),
        max_message_size: usize,
    ) -> MessageStream {
        MessageStream {
            reader: MessageReader { inner: reader, decoder: Decoder::new(max_message_size) },
            writer: MessageWriter { inner: writer, scratch: Vec::new() },
            kind,
            peer_addr,
            local_addr,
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

    /// Address of this side of the connection, when the operating system reports it.
    pub fn local_addr(&self) -> Option<SocketAddr> {
        self.local_addr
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

/// Connects with `connect` to the first of `addrs` that accepts, and gives the error of the last one when
/// none does, as tokio does for a host name.
///
/// After [`NO_LOCAL_PORT`], and after no other error, the same address is tried again: with a host name of
/// several addresses the error of the next one would otherwise hide it. [`NO_LOCAL_PORT_WAITS`] holds for
/// all the addresses together.
async fn connect_first<T, F>(
    addrs: impl Iterator<Item = SocketAddr>,
    mut connect: impl FnMut(SocketAddr) -> F,
) -> std::io::Result<T>
where
    F: Future<Output = std::io::Result<T>>,
{
    let mut waits = NO_LOCAL_PORT_WAITS.into_iter();
    let mut last_error = None;
    for addr in addrs {
        last_error = loop {
            let error = match connect(addr).await {
                Ok(connected) => return Ok(connected),
                Err(error) => error,
            };
            if error.raw_os_error() != Some(NO_LOCAL_PORT) {
                break Some(error);
            }
            let Some(wait) = waits.next() else { break Some(error) };
            tokio::time::sleep(wait).await;
        };
    }
    Err(last_error.unwrap_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "could not resolve to any address")
    }))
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
    // One WebSocket message may hold several protocol messages: leave some room above one message. The
    // WebSocket layer holds a whole message in memory and refuses a larger one before reading it, so the
    // stream cannot be followed past it: `recv` reports a bad message, which ends the session. Up to
    // this limit an oversized protocol message is dropped by the decoder like over TCP.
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

/// The *ring* provider of rustls, whose constructor rustls 0.23.48 deprecates (*ring* has no post-quantum
/// key exchange), with the key exchange groups X25519, P-256 and P-384 in that order: the federate side
/// sends a key share for X25519 and lists the other two. That is the order of *ring* up to rustls 0.23.47;
/// from 0.23.48 *ring* puts P-384 first, hence the groups set here, so that the TLS of the crate does not
/// depend on the rustls that is built. The RTI side chooses among them with [`TlsAcceptor`].
#[allow(deprecated)]
pub(crate) fn crypto_provider() -> Arc<CryptoProvider> {
    use rustls::crypto::ring::kx_group::{SECP256R1, SECP384R1, X25519};
    Arc::new(CryptoProvider {
        kx_groups: vec![X25519, SECP256R1, SECP384R1],
        ..rustls::crypto::ring::default_provider()
    })
}

/// The TLS handshakes of a server: the `tls` and `wss` listeners, and the `https` listener of the
/// administration API of `microrti`, which builds its own configurations. Not a stable part of the API of
/// this crate (its signatures carry types of rustls).
///
/// The key exchange group is the first group the client lists (its `supported_groups`) among those of
/// [`crypto_provider`]: X25519, P-256, P-384. The handshake goes on with a configuration that has that
/// group only, so that rustls has no choice left. rustls up to 0.23.48 chooses that way itself, the rustls
/// of the `Cargo.lock` of the repository among them. From 0.23.49 it prefers P-384 whenever the client
/// lists it, whatever the order of the groups of the client or of the provider; that preference is refused
/// on purpose: a client that sent an X25519 key share, as most clients do, would get a HelloRetryRequest,
/// one more round trip, and the slower P-384, against its own order and that of 0.7.0 and 0.7.1.
#[doc(hidden)]
#[derive(Clone)]
pub struct TlsAcceptor {
    /// One configuration per group of [`crypto_provider`], in its order, with that group only.
    by_group: Arc<[(rustls::NamedGroup, Arc<rustls::ServerConfig>)]>,
    /// The configuration with every group, for a connection that does not start with a ClientHello that
    /// lists one of them (see [`TlsAcceptor::accept`]).
    every_group: Arc<rustls::ServerConfig>,
}

impl TlsAcceptor {
    /// The configurations `config` builds for the provider of every group and for that of each group. One
    /// store of sessions serves them all, so that a session resumes whatever the group of its connection.
    pub fn new<E>(
        config: impl Fn(Arc<CryptoProvider>) -> Result<rustls::ServerConfig, E>,
    ) -> Result<TlsAcceptor, E> {
        let provider = crypto_provider();
        let every_group = config(Arc::clone(&provider))?;
        let mut by_group = Vec::with_capacity(provider.kx_groups.len());
        for group in &provider.kx_groups {
            let one = CryptoProvider { kx_groups: vec![*group], ..CryptoProvider::clone(&provider) };
            let mut one = config(Arc::new(one))?;
            one.session_storage = Arc::clone(&every_group.session_storage);
            by_group.push((group.name(), Arc::new(one)));
        }
        Ok(TlsAcceptor { by_group: by_group.into(), every_group: Arc::new(every_group) })
    }

    /// The configuration for a client that lists `groups`: the one of the first group listed that the
    /// server has, the one of every group when there is none.
    pub fn config_for(&self, groups: &[rustls::NamedGroup]) -> Arc<rustls::ServerConfig> {
        let chosen = groups.iter().find_map(|listed| self.by_group.iter().find(|(group, _)| group == listed));
        Arc::clone(chosen.map_or(&self.every_group, |(_, config)| config))
    }

    /// The TLS handshake over `tcp`. Not bounded in time.
    ///
    /// The start of the connection is read until it holds a whole ClientHello, to learn the groups of the
    /// client; then rustls is given every byte read and the rest of the connection, with the configuration
    /// of the chosen group. rustls thus handles the connection as if nothing had been read: what came with
    /// the ClientHello is answered at once, and errors, alerts and reports are those of a plain handshake.
    /// Alerts before the ClientHello (some clients send `user_canceled` before they close) go at once to
    /// rustls on a connection of their own, which lets warnings pass (up to four) and answers anything else
    /// as it would; the connection of the handshake then starts at the ClientHello, so that a peer may send
    /// up to four more warnings in the handshake. A connection that starts any other way (a peer that
    /// leaves, bytes that are not TLS, a ClientHello rustls cannot read) gets the configuration of every
    /// group: rustls refuses such a start anyway.
    pub async fn accept(
        &self,
        mut tcp: TcpStream,
    ) -> std::io::Result<tokio_rustls::server::TlsStream<Prefixed<TcpStream>>> {
        let mut read = Vec::new();
        let (config, error) = match read_start(&mut tcp, &mut read, &self.every_group).await {
            Start::Hello(groups) => (self.config_for(&groups), None),
            Start::Other(error) => (Arc::clone(&self.every_group), error),
            Start::Refused(error) => return Err(error),
        };
        let tcp = Prefixed { read, at: 0, error, inner: tcp };
        tokio_rustls::TlsAcceptor::from(config).accept(tcp).await
    }
}

/// How a connection starts.
enum Start {
    /// With a ClientHello that lists these groups.
    Hello(Vec<rustls::NamedGroup>),
    /// Any other way: for rustls to handle with every group, from what was read, then the error that
    /// ended the reading if any.
    Other(Option<std::io::Error>),
    /// With alerts that rustls refused; its alert went to the peer.
    Refused(std::io::Error),
}

/// Reads the start of a connection into `read` until it holds a whole ClientHello, and gives the groups it
/// lists. The ClientHello is counted in `read`, and parsed by rustls once whole. Alert records before it go
/// to rustls at once, on a connection with `every_group` (see [`TlsAcceptor::accept`]), and leave `read`.
/// Any other start is told as soon as it shows. rustls bounds what is read: it refuses a handshake message
/// larger than it accepts.
async fn read_start(
    tcp: &mut TcpStream,
    read: &mut Vec<u8>,
    every_group: &Arc<rustls::ServerConfig>,
) -> Start {
    // An alert record holds one alert (RFC 8446, 5.1 and 6): type, version, length 2, level, description.
    const ALERT_RECORD: usize = 7;
    const READ_SIZE: usize = 4096;
    let mut acceptor = rustls::server::Acceptor::default();
    let mut alerts: Option<rustls::ServerConnection> = None;
    // `read[..taken]` went to the acceptor; the alerts before the ClientHello left `read`.
    let (mut taken, mut in_hello) = (0, false);
    let mut hello = HelloRecords::default();
    loop {
        while !in_hello && let Some(&kind) = read.first() {
            if rustls::ContentType::from(kind) != rustls::ContentType::Alert {
                in_hello = true;
            } else if let Some(record) = read.get(..ALERT_RECORD) {
                if record[3..5] != [0, 2] {
                    // An alert record rustls refuses: it gets it first, with what follows.
                    return Start::Other(None);
                }
                if alerts.is_none() {
                    alerts = rustls::ServerConnection::new(Arc::clone(every_group)).ok();
                }
                let Some(connection) = alerts.as_mut() else { return Start::Other(None) };
                if connection.read_tls(&mut &record[..]).is_err() {
                    return Start::Other(None);
                }
                if let Err(error) = connection.process_new_packets() {
                    let mut alert = Vec::new();
                    let _ = connection.write_tls(&mut alert);
                    let _ = tcp.write_all(&alert).await;
                    return Start::Refused(std::io::Error::new(std::io::ErrorKind::InvalidData, error));
                }
                read.drain(..ALERT_RECORD);
            } else {
                break;
            }
        }
        // The acceptor keeps a copy of what it is given: nothing until the ClientHello is whole.
        let waits = in_hello && taken == 0 && hello.is_partial(read);
        // Given to the acceptor a record or so at a time: what follows a whole ClientHello stays for rustls.
        while in_hello
            && !waits
            && let Some(rest) = read.get(taken..).filter(|rest| !rest.is_empty())
        {
            match acceptor.read_tls(&mut &rest[..]) {
                Ok(count) if count > 0 => taken += count,
                _ => return Start::Other(None),
            }
            match acceptor.accept() {
                Ok(Some(accepted)) => {
                    return Start::Hello(accepted.client_hello().named_groups().unwrap_or_default().to_vec());
                }
                Ok(None) => {}
                Err(_) => return Start::Other(None),
            }
        }
        read.reserve(READ_SIZE);
        match tcp.read_buf(read).await {
            Ok(0) => return Start::Other(None),
            Ok(_) => {}
            Err(error) => return Start::Other(Some(error)),
        }
    }
}

/// The records at the start of a connection, counted until they hold a whole ClientHello.
#[derive(Default)]
struct HelloRecords {
    /// Where the first record not counted yet starts.
    at: usize,
    /// The bytes of the handshake message in the records counted, and the first four: its type and length.
    held: usize,
    header: [u8; 4],
}

impl HelloRecords {
    /// `true` while `read`, which only grows from one call to the next, is the start of a ClientHello in
    /// records rustls accepts, and not the whole. `false` for anything else, which is for rustls to judge.
    fn is_partial(&mut self, read: &[u8]) -> bool {
        // What rustls accepts of a handshake message (RFC 8446, 5.1, for a record). It bounds the bytes of
        // the records it holds by the same number.
        const MAX_MESSAGE: usize = 0xffff;
        const MAX_RECORD: usize = 1 << 14;
        const HANDSHAKE: u8 = 22;
        const CLIENT_HELLO: u8 = 1;
        if read.len() > MAX_MESSAGE {
            return false;
        }
        loop {
            let rest = read.get(self.at..).unwrap_or_default();
            if rest.first().is_some_and(|kind| *kind != HANDSHAKE)
                || rest.get(1).is_some_and(|major| *major != 3)
            {
                return false;
            }
            let Some(&[_, _, _, high, low]) = rest.get(..5) else { return true };
            let len = usize::from(u16::from_be_bytes([high, low]));
            if len == 0 || len > MAX_RECORD {
                return false;
            }
            let Some(payload) = rest.get(5..5 + len) else { return true };
            for (to, from) in self.header.iter_mut().skip(self.held).zip(payload) {
                *to = *from;
            }
            self.held += len;
            self.at += 5 + len;
            if self.held >= 4 {
                let [kind, high, middle, low] = self.header;
                let message = u32::from_be_bytes([0, high, middle, low]) as usize;
                if kind != CLIENT_HELLO || message > MAX_MESSAGE || self.held >= 4 + message {
                    return false;
                }
            }
        }
    }
}

/// A connection whose first bytes were read already: they are read again first, then the error that ended
/// that reading if any, then the rest of the connection.
#[doc(hidden)]
pub struct Prefixed<S> {
    read: Vec<u8>,
    at: usize,
    error: Option<std::io::Error>,
    inner: S,
}

impl<S: AsyncRead + Unpin> AsyncRead for Prefixed<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        let this = &mut *self;
        if let Some(rest) = this.read.get(this.at..).filter(|rest| !rest.is_empty()) {
            let count = rest.len().min(buf.remaining());
            buf.put_slice(&rest[..count]);
            this.at += count;
            if this.at == this.read.len() {
                this.read = Vec::new();
                this.at = 0;
            }
            return std::task::Poll::Ready(Ok(()));
        }
        if let Some(error) = this.error.take() {
            return std::task::Poll::Ready(Err(error));
        }
        Pin::new(&mut this.inner).poll_read(cx, buf)
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Prefixed<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(cx, buf)
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        bufs: &[std::io::IoSlice<'_>],
    ) -> std::task::Poll<std::io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write_vectored(cx, bufs)
    }

    fn is_write_vectored(&self) -> bool {
        self.inner.is_write_vectored()
    }

    fn poll_flush(
        mut self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(
        mut self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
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

/// The kinds of private key the RTI accepts, for the error messages.
const ACCEPTED_KEYS: &str = "RSA, ECDSA on P-256 or P-384, or Ed25519, unencrypted, in a PEM block \
     PRIVATE KEY (PKCS#8), RSA PRIVATE KEY (PKCS#1) or EC PRIVATE KEY (SEC1)";

/// Takes the first private key of a PEM text. Other blocks (such as the `EC PARAMETERS` block that
/// `openssl ecparam -genkey` writes before the key) are skipped.
fn parse_private_key(pem: &[u8]) -> Result<PrivateKeyDer<'static>, FedProError> {
    if is_encrypted_private_key(pem) {
        return Err(FedProError::Config(
            "private key: the key is encrypted; give it unencrypted (`openssl pkey -in KEY -out PLAIN`)"
                .to_owned(),
        ));
    }
    let mut reader = pem;
    rustls_pemfile::private_key(&mut reader)
        .map_err(|error| FedProError::Config(format!("private key: invalid PEM: {error}")))?
        .ok_or_else(|| {
            FedProError::Config(format!("private key: no private key found; expected {ACCEPTED_KEYS}"))
        })
}

/// `true` when the PEM text holds an encrypted private key: PKCS#8 (`ENCRYPTED PRIVATE KEY`) or the
/// legacy OpenSSL form (`Proc-Type: 4,ENCRYPTED` inside the block).
pub(crate) fn is_encrypted_private_key(pem: &[u8]) -> bool {
    let text = String::from_utf8_lossy(pem);
    text.contains("-----BEGIN ENCRYPTED PRIVATE KEY-----") || text.contains("Proc-Type: 4,ENCRYPTED")
}

/// DER of the object identifiers that name the field of an elliptic curve given by its parameters
/// (id-prime-Field and id-characteristic-two-field of ANSI X9.62). They appear only in explicit curve
/// parameters, never where the curve is named.
const EXPLICIT_CURVE_FIELDS: [[u8; 9]; 2] = [
    [0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x01, 0x01],
    [0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x01, 0x02],
];

/// `true` when a key or certificate gives an elliptic curve by explicit parameters instead of by name.
fn has_explicit_curve(der: &[u8]) -> bool {
    der.windows(9).any(|window| EXPLICIT_CURVE_FIELDS.iter().any(|field| window == field))
}

/// How to get a key and certificate with a named curve, for the error messages.
const NAMED_CURVE_ADVICE: &str = "TLS accepts named curves only (RFC 5480, 2.1.1). LibreSSL's \
     `openssl req -newkey ec -pkeyopt ec_paramgen_curve:P-256` writes such keys and certificates: add \
     `-pkeyopt ec_param_enc:named_curve`, or make the key with `openssl ecparam -name prime256v1 -genkey`, \
     and issue the certificate again";

/// The tag, the content and what follows of the DER element at the start of `der`.
fn der_element(der: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let (&tag, rest) = der.split_first()?;
    let (&first, rest) = rest.split_first()?;
    let (len, rest) = if first < 0x80 {
        (usize::from(first), rest)
    } else {
        let (bytes, rest) = rest.split_at_checked(usize::from(first & 0x7f))?;
        if bytes.is_empty() || bytes.len() > 4 {
            return None;
        }
        (bytes.iter().fold(0usize, |len, byte| (len << 8) | usize::from(*byte)), rest)
    };
    let (content, rest) = rest.split_at_checked(len)?;
    Some((tag, content, rest))
}

/// `true` for an X.509 version 1 certificate: its TBSCertificate does not start with the explicit
/// `[0]` version field.
fn is_x509_v1(certificate: &[u8]) -> bool {
    let Some((0x30, certificate, _)) = der_element(certificate) else { return false };
    let Some((0x30, tbs, _)) = der_element(certificate) else { return false };
    matches!(der_element(tbs), Some((tag, _, _)) if tag != 0xa0)
}

/// Why rustls cannot use a private key, in terms an operator can act on.
fn unusable_key(key: &PrivateKeyDer<'_>, error: &rustls::Error) -> String {
    if has_explicit_curve(key.secret_der()) {
        format!(
            "private key: its elliptic curve is given by explicit parameters instead of by name. {NAMED_CURVE_ADVICE}"
        )
    } else {
        format!("private key: unsupported key ({error}); expected {ACCEPTED_KEYS}")
    }
}

/// Why the leaf certificate cannot be used with a key rustls accepted, when that can be told.
fn unusable_certificate(leaf: &CertificateDer<'_>) -> Option<String> {
    if is_x509_v1(leaf) {
        Some(
            "certificate chain: the certificate is an X.509 version 1 certificate; TLS peers require \
             version 3. LibreSSL's `openssl req -x509` writes version 1 unless an extension is given: add \
             for example `-addext subjectAltName=DNS:HOST`"
                .to_owned(),
        )
    } else if has_explicit_curve(leaf) {
        Some(format!(
            "certificate chain: the public key of the certificate gives its elliptic curve by explicit \
             parameters instead of by name. {NAMED_CURVE_ADVICE}"
        ))
    } else {
        None
    }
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

/// The TLS handshakes of the RTI side with `tls`: TLS 1.3 (see [`TlsAcceptor`]).
pub(crate) fn server_tls(tls: &ServerTls) -> Result<TlsAcceptor, FedProError> {
    TlsAcceptor::new(|provider| server_tls_config(tls, provider))
}

/// Builds the TLS 1.3 configuration of the RTI side with `provider`.
fn server_tls_config(
    tls: &ServerTls,
    provider: Arc<CryptoProvider>,
) -> Result<rustls::ServerConfig, FedProError> {
    let certificates = parse_certificates(&tls.certificate_chain_pem, "certificate chain")?;
    let key = parse_private_key(&tls.private_key_pem)?;
    if let Err(error) = provider.key_provider.load_private_key(key.clone_key()) {
        return Err(FedProError::Config(unusable_key(&key, &error)));
    }
    let leaf_problem = certificates.first().and_then(unusable_certificate);
    rustls::ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|error| FedProError::Config(format!("TLS 1.3 is not available: {error}")))?
        .with_no_client_auth()
        .with_single_cert(certificates, key)
        .map_err(|error| {
            FedProError::Config(match leaf_problem {
                Some(problem) => problem,
                None => format!("certificate and private key do not fit: {error}"),
            })
        })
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
    allowed_origins: Arc<[String]>,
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
            Some(server_tls(material)?)
        } else {
            None
        };
        let tcp = listen(config.addr)
            .await
            .map_err(|error| FedProError::Transport(format!("cannot listen on {}: {error}", config.addr)))?;
        let local_addr = tcp.local_addr().map_err(|error| FedProError::transport("local address", error))?;
        Ok(Listener {
            tcp,
            kind: config.kind,
            tls,
            local_addr,
            allowed_origins: config.allowed_origins.clone().into(),
        })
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
        let local_addr = tcp.local_addr().ok();
        Ok(Incoming {
            tcp,
            peer_addr,
            local_addr,
            kind: self.kind,
            tls: self.tls.clone(),
            allowed_origins: Arc::clone(&self.allowed_origins),
        })
    }
}

/// Listens on `addr`, as tokio does, unless another socket listens on an address that shares its port.
#[cfg(not(windows))]
async fn listen(addr: SocketAddr) -> std::io::Result<TcpListener> {
    refuse_shared_port(addr)?;
    TcpListener::bind(addr).await
}

/// Listens on `addr` with the exclusive use of its port (see [`listen_alone`]).
#[cfg(windows)]
async fn listen(addr: SocketAddr) -> std::io::Result<TcpListener> {
    TcpListener::from_std(listen_alone(addr)?)
}

/// Listens on `addr`, unless another socket listens on an address that shares its port, for a listener
/// that is not one of this crate: the one of the administration API of `microrti`. The listener does not
/// block. Not a stable part of the API of this crate.
#[doc(hidden)]
#[cfg(not(windows))]
pub fn listen_alone(addr: SocketAddr) -> std::io::Result<std::net::TcpListener> {
    refuse_shared_port(addr)?;
    let listener = std::net::TcpListener::bind(addr)?;
    listener.set_nonblocking(true)?;
    Ok(listener)
}

/// Listens on `addr` with the exclusive use of its port (`SO_EXCLUSIVEADDRUSE`), without blocking. Not a
/// stable part of the API of this crate.
///
/// Without that option Windows lets a second socket listen on a specific address while another listens on
/// the wildcard address of the same port, or the reverse, without an error: a second RTI would silently
/// take part of the connections.
#[doc(hidden)]
#[cfg(windows)]
pub fn listen_alone(addr: SocketAddr) -> std::io::Result<std::net::TcpListener> {
    use socket2::{Domain, Protocol, Socket, Type};
    let socket = Socket::new(Domain::for_address(addr), Type::STREAM, Some(Protocol::TCP))?;
    socket.set_exclusive_address(true)?;
    socket.set_nonblocking(true)?;
    socket.bind(&addr.into())?;
    // The length of the queue that tokio asks for.
    socket.listen(1024)?;
    Ok(socket.into())
}

/// Fails when another socket already listens on an address that covers `addr` or that `addr` covers,
/// with the same port.
///
/// tokio, as the standard library, sets `SO_REUSEADDR` on a listening socket, so that a restarted RTI can
/// bind its port while the connections of the previous one are in TIME_WAIT. On macOS the same option also lets one socket listen
/// on a specific address while another listens on the wildcard address of the same port, without an
/// error: a second RTI would silently take part of the connections. A trial bind of the other address,
/// with `SO_REUSEADDR` too, finds a socket bound to exactly that address (connections never get in the
/// way). Covered: a specific address under a wildcard one, the IPv4 wildcard under the IPv6 one (which
/// accepts IPv4 too), and a wildcard address over a loopback one. A wildcard address over another
/// specific address is not detected. Other systems are not probed: Linux refuses such a bind by itself,
/// since a listening socket conflicts there with every overlapping address, `SO_REUSEADDR` or not, and so
/// does Windows for a socket with the exclusive use of its port (see [`listen_alone`]).
#[cfg(not(windows))]
fn refuse_shared_port(addr: SocketAddr) -> std::io::Result<()> {
    for other in overlapping_addresses(addr) {
        let socket = match other {
            SocketAddr::V4(_) => tokio::net::TcpSocket::new_v4(),
            SocketAddr::V6(_) => tokio::net::TcpSocket::new_v6(),
        };
        let trial = socket.and_then(|socket| {
            socket.set_reuseaddr(true)?;
            socket.bind(other)
        });
        if let Err(error) = trial
            && error.kind() == std::io::ErrorKind::AddrInUse
        {
            return Err(std::io::Error::new(
                error.kind(),
                format!("another socket listens on {other}, which shares the port with it ({error})"),
            ));
        }
    }
    Ok(())
}

/// The addresses whose listeners the system would let share the port of `addr` without an error.
#[cfg(target_vendor = "apple")]
fn overlapping_addresses(addr: SocketAddr) -> Vec<SocketAddr> {
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
    let port = addr.port();
    let at = |ip: IpAddr| SocketAddr::new(ip, port);
    let (v4_any, v4_loopback) = (at(Ipv4Addr::UNSPECIFIED.into()), at(Ipv4Addr::LOCALHOST.into()));
    let (v6_any, v6_loopback) = (at(Ipv6Addr::UNSPECIFIED.into()), at(Ipv6Addr::LOCALHOST.into()));
    match addr.ip() {
        _ if port == 0 => Vec::new(),
        // The bind itself fails when the IPv6 wildcard address is taken.
        IpAddr::V4(ip) if ip.is_unspecified() => vec![v4_loopback],
        // The trial bind also fails when the IPv6 wildcard address is taken (it accepts IPv4 too).
        IpAddr::V4(_) => vec![v4_any],
        IpAddr::V6(ip) if ip.is_unspecified() => vec![v4_any, v4_loopback, v6_loopback],
        IpAddr::V6(_) => vec![v6_any],
    }
}

/// Not probed on other systems (see [`refuse_shared_port`]).
#[cfg(not(any(target_vendor = "apple", windows)))]
fn overlapping_addresses(_addr: SocketAddr) -> Vec<SocketAddr> {
    Vec::new()
}

/// An accepted TCP connection whose transport handshakes are still to be done.
pub struct Incoming {
    tcp: TcpStream,
    peer_addr: SocketAddr,
    local_addr: Option<SocketAddr>,
    kind: TransportKind,
    tls: Option<TlsAcceptor>,
    allowed_origins: Arc<[String]>,
}

impl Incoming {
    /// Address of the connecting federate.
    pub fn peer_addr(&self) -> SocketAddr {
        self.peer_addr
    }

    /// Address of this side of the connection, when the operating system reports it.
    pub fn local_addr(&self) -> Option<SocketAddr> {
        self.local_addr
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
        let Incoming { tcp, peer_addr, local_addr, kind, tls, allowed_origins } = self;
        let (reader, writer) = match (kind, tls) {
            (TransportKind::Tcp, _) => split_bytes(tcp),
            (TransportKind::WebSocket, _) => ws_accept(tcp, max_message_size, &allowed_origins).await?,
            (TransportKind::Tls, Some(acceptor)) => split_bytes(tls_accept(&acceptor, tcp).await?),
            (TransportKind::WebSocketSecure, Some(acceptor)) => {
                ws_accept(tls_accept(&acceptor, tcp).await?, max_message_size, &allowed_origins).await?
            }
            (TransportKind::Tls | TransportKind::WebSocketSecure, None) => {
                return Err(FedProError::Config("secure listener without TLS material".to_owned()).into());
            }
        };
        Ok(MessageStream::assemble(reader, writer, kind, (Some(peer_addr), local_addr), max_message_size))
    }
}

/// Why the transport handshakes of an incoming connection failed.
#[derive(Debug)]
pub(crate) enum HandshakeError {
    /// The peer sent something that is not an acceptable TLS handshake, or refused the certificate of the
    /// RTI with an alert: worth telling the operator.
    Tls(FedProError),
    /// A WebSocket handshake from a browser page whose origin the listener does not allow: worth telling
    /// the operator too. The origin, as the `Origin` header gave it.
    OriginRefused(String),
    /// Anything else, among which a peer that closed or reset the connection in the middle of the TLS
    /// handshake, as port scans do.
    Other(FedProError),
}

impl HandshakeError {
    pub(crate) fn into_error(self) -> FedProError {
        match self {
            HandshakeError::Tls(error) | HandshakeError::Other(error) => error,
            HandshakeError::OriginRefused(origin) => FedProError::Transport(format!(
                "WebSocket handshake refused: the origin {origin:?} is not allowed on this listener"
            )),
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
) -> Result<tokio_rustls::server::TlsStream<Prefixed<TcpStream>>, HandshakeError> {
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

/// The WebSocket handshake (RFC 6455, 4.2), refusing with `403 Forbidden` a browser page whose origin is not
/// in `allowed_origins` (RFC 6455, 10.2: the `Origin` header is how a server tells which page connects).
async fn ws_accept<S>(
    io: S,
    max_message_size: usize,
    allowed_origins: &[String],
) -> Result<(ReadHalf, WriteHalf), HandshakeError>
where
    S: AsyncRead + AsyncWrite + Send + Unpin + 'static,
{
    use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
    use tokio_tungstenite::tungstenite::http::{StatusCode, header};

    let mut refused = None;
    // The signature is the one of the `Callback` trait of tungstenite: its error is the HTTP response.
    #[allow(clippy::result_large_err)]
    let check_origin = |request: &Request, response: Response| -> Result<Response, ErrorResponse> {
        let Some(origin) = request.headers().get(header::ORIGIN) else { return Ok(response) };
        if origin.to_str().is_ok_and(|origin| allowed_origins.iter().any(|allowed| allowed == origin)) {
            return Ok(response);
        }
        refused = Some(String::from_utf8_lossy(origin.as_bytes()).into_owned());
        let mut forbidden = ErrorResponse::new(Some("this origin is not allowed to connect".to_owned()));
        *forbidden.status_mut() = StatusCode::FORBIDDEN;
        Err(forbidden)
    };
    let accepted = tokio_tungstenite::accept_hdr_async_with_config(
        io,
        check_origin,
        Some(websocket_config(max_message_size)),
    )
    .await;
    match (accepted, refused) {
        (Ok(websocket), _) => Ok(split_websocket(websocket)),
        (Err(_), Some(origin)) => Err(HandshakeError::OriginRefused(origin)),
        (Err(error), None) => {
            Err(HandshakeError::Other(FedProError::transport("WebSocket handshake", error)))
        }
    }
}

#[cfg(test)]
mod tests {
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

    /// The status a WebSocket handshake from `origin` (none: no `Origin` header) gets from `listener`, and
    /// what the listener made of it.
    async fn websocket_from(
        listener: &Listener,
        origin: Option<&'static str>,
    ) -> (Result<(), u16>, Option<HandshakeError>) {
        use tokio_tungstenite::tungstenite::client::IntoClientRequest;
        use tokio_tungstenite::tungstenite::http::{HeaderValue, header};
        let addr = listener.local_addr();
        let client = async {
            let tcp = TcpStream::connect(addr).await.unwrap();
            let mut request = format!("ws://{addr}/").into_client_request().unwrap();
            if let Some(origin) = origin {
                request.headers_mut().insert(header::ORIGIN, HeaderValue::from_static(origin));
            }
            match tokio_tungstenite::client_async(request, tcp).await {
                Ok(_) => Ok(()),
                Err(WsError::Http(response)) => Err(response.status().as_u16()),
                Err(other) => panic!("the handshake broke: {other}"),
            }
        };
        let server = async { listener.accept().await.unwrap().accept_transport(MAX).await.err() };
        let both = async { tokio::join!(client, server) };
        tokio::time::timeout(Duration::from_secs(20), both).await.expect("the handshakes end")
    }

    #[tokio::test]
    async fn websocket_handshakes_from_an_origin_not_allowed_are_refused() {
        let allowed = ListenerConfig::ws(([127, 0, 0, 1], 0).into())
            .with_allowed_origins(["https://console.example:8443"]);
        let listener = Listener::bind(&allowed).await.unwrap();
        // A federate that is not a browser sends no Origin: accepted.
        assert!(matches!(websocket_from(&listener, None).await, (Ok(()), None)));
        assert!(matches!(
            websocket_from(&listener, Some("https://console.example:8443")).await,
            (Ok(()), None)
        ));
        // A page of another origin, a page opened from a file (`null`), another port, another scheme.
        for origin in
            ["https://evil.example", "null", "https://console.example", "http://console.example:8443"]
        {
            match websocket_from(&listener, Some(origin)).await {
                (Err(403), Some(HandshakeError::OriginRefused(refused))) => assert_eq!(refused, origin),
                other => panic!("{origin}: {other:?}"),
            }
        }

        // By default no browser page may connect, and the refusal names the origin.
        let listener = Listener::bind(&ListenerConfig::ws(([127, 0, 0, 1], 0).into())).await.unwrap();
        assert!(matches!(websocket_from(&listener, None).await, (Ok(()), None)));
        let (status, refused) = websocket_from(&listener, Some("http://localhost:3000")).await;
        assert_eq!(status, Err(403));
        let error = refused.expect("refused").into_error().to_string();
        assert!(error.contains("\"http://localhost:3000\" is not allowed"), "{error}");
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

    /// The warning alert `user_canceled` as a record.
    const USER_CANCELED: [u8; 7] = [21, 3, 3, 0, 2, 1, 90];

    /// A warning alert `user_canceled` before the ClientHello, as some clients send before they close, is let
    /// pass, as rustls does: the peer that then leaves did not fail a handshake, and a handshake that
    /// follows the alert succeeds. The reading of the ClientHello, to choose the key exchange group, skips
    /// such alerts.
    #[tokio::test]
    async fn a_warning_alert_before_the_client_hello_is_let_pass() {
        let (certificate, key) = self_signed();
        let tls = ServerTls::from_pem(certificate, key);
        let listener = Listener::bind(&ListenerConfig::tls(([127, 0, 0, 1], 0).into(), tls)).await.unwrap();
        let addr = listener.local_addr();

        let left = accepted(&listener, async {
            TcpStream::connect(addr).await.unwrap().write_all(&USER_CANCELED).await.unwrap();
        })
        .await;
        assert!(matches!(left, Some(HandshakeError::Other(_))), "{left:?}");

        let served = accepted(&listener, async {
            let mut tcp = TcpStream::connect(addr).await.unwrap();
            tcp.write_all(&USER_CANCELED).await.unwrap();
            let config = client_tls_config(&TlsMode::EncryptionOnly).unwrap();
            let name = ServerName::try_from("127.0.0.1").unwrap();
            TlsConnector::from(Arc::new(config))
                .connect(name, tcp)
                .await
                .expect("the handshake after the alert");
        })
        .await;
        assert!(served.is_none(), "{served:?}");
    }

    /// The ClientHello of a federate of this crate (the first flight of its handshake).
    fn client_hello() -> Vec<u8> {
        let config = client_tls_config(&TlsMode::EncryptionOnly).unwrap();
        let name = ServerName::try_from("127.0.0.1").unwrap();
        let mut client = rustls::ClientConnection::new(Arc::new(config), name).unwrap();
        let mut hello = Vec::new();
        client.write_tls(&mut hello).unwrap();
        hello
    }

    /// A ClientHello followed, in the same write, by a record rustls refuses: the RTI answers at once, as
    /// it does without reading the ClientHello first, and the failure is a failed TLS handshake (reported to
    /// the operator), not a wait until the time limit of the handshake.
    #[tokio::test]
    async fn what_comes_with_the_client_hello_is_handled_at_once() {
        let (certificate, key) = self_signed();
        let tls = ServerTls::from_pem(certificate, key);
        let listener = Listener::bind(&ListenerConfig::tls(([127, 0, 0, 1], 0).into(), tls)).await.unwrap();
        let addr = listener.local_addr();
        let failed = accepted(&listener, async {
            let mut tcp = TcpStream::connect(addr).await.unwrap();
            let mut bytes = client_hello();
            // A record of a content type that does not exist.
            bytes.extend_from_slice(&[0xff, 3, 3, 0, 1, 0]);
            tcp.write_all(&bytes).await.unwrap();
            let mut answer = Vec::new();
            let closed = tokio::time::timeout(Duration::from_secs(10), tcp.read_to_end(&mut answer)).await;
            assert!(closed.is_ok(), "the RTI still holds the connection");
        })
        .await;
        assert!(matches!(failed, Some(HandshakeError::Tls(_))), "{failed:?}");
    }

    /// How a connection starts when the peer sends `chunks`, one write each, then closes its side, and the
    /// bytes read that go to rustls with the configuration chosen.
    async fn start_read(chunks: Vec<Vec<u8>>) -> (Start, Vec<u8>) {
        let (certificate, key) = self_signed();
        let acceptor = server_tls(&ServerTls::from_pem(certificate, key)).unwrap();
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let peer = tokio::spawn(async move {
            let mut tcp = TcpStream::connect(addr).await.unwrap();
            for chunk in chunks {
                tcp.write_all(&chunk).await.unwrap();
                tcp.flush().await.unwrap();
            }
            tcp.shutdown().await.unwrap();
            // Kept open until the other side is done.
            let _ = tcp.read_to_end(&mut Vec::new()).await;
        });
        let (mut tcp, _) = listener.accept().await.unwrap();
        let mut read = Vec::new();
        let start = read_start(&mut tcp, &mut read, &acceptor.every_group).await;
        drop(tcp);
        peer.await.unwrap();
        (start, read)
    }

    /// The groups a ClientHello lists are read after warning alerts, whatever the cut of the bytes; the
    /// alerts go to rustls at once, which lets four of them pass and refuses a fifth, or a fatal one, as it
    /// would on the connection; any other start gives no groups, and every byte read is kept for rustls.
    #[tokio::test]
    async fn the_groups_of_the_client_hello_are_read_after_warning_alerts() {
        use rustls::NamedGroup::{X25519, secp256r1, secp384r1};
        let ours = vec![X25519, secp256r1, secp384r1];
        let hello = client_hello();
        let alerts = |count: usize| USER_CANCELED.repeat(count);

        let (start, read) = start_read(vec![hello.clone()]).await;
        assert!(matches!(&start, Start::Hello(groups) if *groups == ours) && read == hello);
        let (start, read) = start_read(vec![[alerts(4), hello.clone()].concat()]).await;
        assert!(matches!(&start, Start::Hello(groups) if *groups == ours) && read == hello);
        // One byte per write: the reading waits for the rest of each record.
        let bytes = [alerts(2), hello.clone()].concat();
        let (start, read) = start_read(bytes.iter().map(|byte| vec![*byte]).collect()).await;
        assert!(matches!(&start, Start::Hello(groups) if *groups == ours) && read == hello);

        // A fifth warning, a fatal alert: refused by rustls, with its own words.
        for (bytes, words) in [
            ([alerts(5), hello.clone()].concat(), "TooManyWarningAlertsReceived"),
            ([vec![21, 3, 3, 0, 2, 2, 40], hello.clone()].concat(), "received fatal alert"),
        ] {
            let (start, _) = start_read(vec![bytes]).await;
            assert!(matches!(&start, Start::Refused(error) if error.to_string().contains(words)), "{words}");
        }
        // Bytes that are not TLS, an alert record of the wrong length, a peer that leaves before its
        // ClientHello is whole: for rustls, from the first byte not given to rustls already.
        for bytes in [
            [vec![0; 24], hello.clone()].concat(),
            [vec![21, 3, 3, 0, 3, 1, 90, 0], hello.clone()].concat(),
            hello[..hello.len() - 1].to_vec(),
        ] {
            let (start, read) = start_read(vec![bytes.clone()]).await;
            assert!(matches!(start, Start::Other(None)), "{bytes:?}");
            assert!(bytes.starts_with(&read) && !read.is_empty(), "{read:?}");
        }
    }

    /// The ClientHello in records of `size` bytes of it at most.
    fn in_records(hello: &[u8], size: usize) -> Vec<u8> {
        let mut records = Vec::new();
        for piece in hello[5..].chunks(size) {
            records.extend_from_slice(&[22, 3, 1]);
            records.extend_from_slice(&u16::try_from(piece.len()).unwrap().to_be_bytes());
            records.extend_from_slice(piece);
        }
        records
    }

    /// A ClientHello is held back from the parser of rustls, which would copy it, until its last byte,
    /// whatever its records; and nothing else is held back.
    #[tokio::test]
    async fn the_client_hello_goes_to_rustls_once_whole() {
        let hello = client_hello();
        for size in [1, 2, 3, 5, 100, 1 << 14] {
            let records = in_records(&hello, size);
            // Counted once per byte received, as it goes, and in one look at any prefix.
            let mut counted = HelloRecords::default();
            for end in 1..=records.len() {
                let partial = end < records.len();
                assert_eq!(counted.is_partial(&records[..end]), partial, "{size}: {end} bytes");
                assert_eq!(HelloRecords::default().is_partial(&records[..end]), partial, "{size}: {end}");
            }
            let (start, read) = start_read(vec![records.clone()]).await;
            assert!(matches!(start, Start::Hello(_)) && read == records, "records of {size} bytes");
        }
        let long = [&[22, 3, 1, 0x40, 0, 1, 0, 0xff, 0xf0][..], &[0; (1 << 14) - 4]].concat();
        assert!(HelloRecords::default().is_partial(&long));
        for (bytes, what) in [
            (&b"GET / HTTP/1.1"[..], "no TLS"),
            (&[22, 2], "a version of SSL"),
            (&[22, 3, 1, 0, 0], "an empty record"),
            (&[22, 3, 1, 0x40, 1], "a record too long"),
            (&[22, 3, 1, 0, 4, 2, 0, 0, 9], "another handshake message"),
            (&[22, 3, 1, 0, 4, 1, 1, 0, 0], "a message too long"),
            (&[22, 3, 1, 0, 4, 1, 0, 0, 9, 23], "another record inside"),
        ] {
            assert!(!HelloRecords::default().is_partial(bytes), "{what}");
        }
        let mut endless = in_records(&long[..1 << 14], 1);
        endless.truncate(1 << 16);
        assert!(!HelloRecords::default().is_partial(&endless), "more bytes than rustls holds");
    }

    #[test]
    fn the_configuration_is_the_one_of_the_first_group_the_client_lists() {
        use rustls::NamedGroup::{X448, X25519, secp256r1, secp384r1, secp521r1};
        let (certificate, key) = self_signed();
        let acceptor = server_tls(&ServerTls::from_pem(certificate, key)).unwrap();
        let groups = |listed: &[rustls::NamedGroup]| -> Vec<rustls::NamedGroup> {
            acceptor.config_for(listed).crypto_provider().kx_groups.iter().map(|group| group.name()).collect()
        };
        assert_eq!(groups(&[X25519, secp256r1, secp384r1]), [X25519]);
        assert_eq!(groups(&[secp256r1, X25519, secp384r1]), [secp256r1]);
        assert_eq!(groups(&[X448, secp384r1, X25519]), [secp384r1]);
        assert_eq!(groups(&[secp256r1]), [secp256r1]);
        // None of ours: every group, and rustls refuses the client.
        assert_eq!(groups(&[]), [X25519, secp256r1, secp384r1]);
        assert_eq!(groups(&[X448, secp521r1]), [X25519, secp256r1, secp384r1]);
        // One store of sessions: a session resumes whatever the group of its connection.
        let store = |listed: &[rustls::NamedGroup]| Arc::clone(&acceptor.config_for(listed).session_storage);
        for listed in [&[secp256r1][..], &[secp384r1], &[]] {
            assert!(Arc::ptr_eq(&store(&[X25519]), &store(listed)), "{listed:?}");
        }
    }

    #[test]
    fn der_elements_are_read_without_trusting_their_lengths() {
        assert_eq!(
            der_element(&[0x30, 0x02, 0x05, 0x00, 0xff]),
            Some((0x30, &[0x05, 0x00][..], &[0xff][..]))
        );
        assert_eq!(der_element(&[0x04, 0x81, 0x01, 0x07]), Some((0x04, &[0x07][..], &[][..])));
        // Empty, cut short, a length longer than the input, a length of five bytes, an empty long form.
        for bytes in [&[][..], &[0x30], &[0x30, 0x05, 0x00], &[0x30, 0x85, 0, 0, 0, 0, 1, 0], &[0x30, 0x80]] {
            assert_eq!(der_element(bytes), None, "{bytes:?}");
        }
        assert_eq!(der_element(&[0x30, 0x84, 0xff, 0xff, 0xff, 0xff]), None);
    }

    #[test]
    fn version_1_certificates_and_explicit_curves_are_recognised() {
        // Certificate { TBSCertificate { [0] { version 2 }, serial } } and the same without the version.
        let v3 = [0x30, 0x0a, 0x30, 0x08, 0xa0, 0x03, 0x02, 0x01, 0x02, 0x02, 0x01, 0x01];
        let v1 = [0x30, 0x05, 0x30, 0x03, 0x02, 0x01, 0x01];
        assert!(!is_x509_v1(&v3));
        assert!(is_x509_v1(&v1));
        for garbage in [&[][..], &[0x30], &[0x04, 0x00], &[0x30, 0x02, 0x04, 0x00], &[0x30, 0x02, 0x30, 0x00]]
        {
            assert!(!is_x509_v1(garbage), "{garbage:?}");
        }
        let mut explicit = vec![0x30, 0x0b];
        explicit.extend_from_slice(&EXPLICIT_CURVE_FIELDS[0]);
        assert!(has_explicit_curve(&explicit));
        // The OID of prime256v1, which names a curve.
        assert!(!has_explicit_curve(&[0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07]));
        assert!(!has_explicit_curve(&[]));
    }

    /// Walks every element of `der` that `der_element` finds, descending into constructed ones; returns
    /// how many it read. Each element lies inside its input.
    fn walk(der: &[u8], depth: usize) -> usize {
        let mut rest = der;
        let mut count = 0;
        while let Some((tag, content, after)) = der_element(rest) {
            assert!(content.len() + after.len() < rest.len(), "an element takes at least two octets");
            assert_eq!(&rest[rest.len() - after.len()..], after);
            count += 1;
            if tag & 0x20 != 0 && depth < 64 {
                count += walk(content, depth + 1);
            }
            rest = after;
        }
        count
    }

    #[test]
    fn hostile_der_is_read_without_panicking() {
        // Seeds: real certificates and keys, as DER.
        let key = rcgen::KeyPair::generate().unwrap();
        let params = rcgen::CertificateParams::new(vec!["localhost".to_owned()]).unwrap();
        let certificate = params.self_signed(&key).unwrap();
        let seeds = [certificate.der().to_vec(), key.serialize_der()];
        assert!(seeds.iter().all(|seed| walk(seed, 0) > 5 && !is_x509_v1(seed)));
        // xorshift64, a fixed seed: the same inputs every time.
        let mut state = 0x1516_2025_0005_0001u64;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        for round in 0..20_000 {
            let mut der = seeds[round % 2].clone();
            for _ in 0..next() % 4 + 1 {
                let at = (next() as usize) % der.len().max(1);
                match next() % 5 {
                    0 if !der.is_empty() => der[at] = next() as u8,
                    1 if !der.is_empty() => der[at] = [0x80, 0x81, 0x84, 0x85, 0xff, 0x00][at % 6],
                    2 => der.truncate(at),
                    3 => der.insert(at.min(der.len()), next() as u8),
                    _ => der.extend_from_slice(&EXPLICIT_CURVE_FIELDS[at % 2]),
                }
            }
            walk(&der, 0);
            let _ = (is_x509_v1(&der), has_explicit_curve(&der));
            // Pure noise of the same length.
            let noise: Vec<u8> = (0..der.len() % 64).map(|_| next() as u8).collect();
            walk(&noise, 0);
            let _ = (is_x509_v1(&noise), has_explicit_curve(&noise));
        }
    }

    const V6: SocketAddr = SocketAddr::new(std::net::IpAddr::V6(std::net::Ipv6Addr::LOCALHOST), 15164);
    const V4: SocketAddr = SocketAddr::new(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), 15164);
    /// `WSAECONNREFUSED`.
    const REFUSED: i32 = 10061;

    /// What [`connect_first`] gives for `addrs` when its attempts end as `outcomes` says, one after the
    /// other (an error by its number), and the address of each attempt.
    async fn scripted(
        addrs: &[SocketAddr],
        outcomes: &[Result<(), i32>],
    ) -> (Result<(), Option<i32>>, Vec<SocketAddr>) {
        let mut tried = Vec::new();
        let result = connect_first(addrs.iter().copied(), |addr| {
            let outcome = outcomes.get(tried.len()).copied().expect("no attempt past the script");
            tried.push(addr);
            std::future::ready(outcome.map_err(std::io::Error::from_raw_os_error))
        })
        .await;
        (result.map_err(|error| error.raw_os_error()), tried)
    }

    #[tokio::test]
    async fn a_connection_without_a_local_port_is_tried_again_three_times() {
        const NONE: Result<(), i32> = Err(NO_LOCAL_PORT);
        for refusals in 1..=3 {
            let mut outcomes = vec![NONE; refusals];
            outcomes.push(Ok(()));
            assert_eq!(scripted(&[V4], &outcomes).await, (Ok(()), vec![V4; refusals + 1]));
        }
        // The fourth refusal is the answer, although a fifth attempt would have succeeded.
        let used_up = [NONE, NONE, NONE, NONE, Ok(())];
        assert_eq!(scripted(&[V4], &used_up).await, (Err(Some(NO_LOCAL_PORT)), vec![V4; 4]));
        // Another error ends it at once, on a new attempt too.
        let then_refused = [NONE, Err(REFUSED), Ok(())];
        assert_eq!(scripted(&[V4], &then_refused).await, (Err(Some(REFUSED)), vec![V4; 2]));
    }

    #[tokio::test]
    async fn any_other_error_of_a_connection_is_reported_at_once() {
        // Address in use, timed out and refused on Windows; ENOBUFS of macOS and of Linux; refused there.
        for error in [10048, 10060, REFUSED, 55, 105, 61, 111] {
            assert_eq!(scripted(&[V4], &[Err(error), Ok(())]).await, (Err(Some(error)), vec![V4]));
        }
        // An error that is not one of the system.
        let mut attempts = 0;
        let result: std::io::Result<()> = connect_first([V4].into_iter(), |_| {
            attempts += 1;
            std::future::ready(Err(std::io::Error::other("not from the system")))
        })
        .await;
        assert_eq!((result.unwrap_err().to_string().as_str(), attempts), ("not from the system", 1));
    }

    #[tokio::test]
    async fn each_address_of_a_host_is_tried_and_the_last_error_reported() {
        const NONE: Result<(), i32> = Err(NO_LOCAL_PORT);
        let both = [V6, V4];
        assert_eq!(scripted(&both, &[Err(REFUSED), Ok(())]).await, (Ok(()), vec![V6, V4]));
        assert_eq!(scripted(&both, &[Err(10060), Err(REFUSED)]).await, (Err(Some(REFUSED)), vec![V6, V4]));
        // The address that found no local port is tried again before the next one, which would refuse.
        assert_eq!(scripted(&both, &[NONE, Ok(())]).await, (Ok(()), vec![V6, V6]));
        assert_eq!(scripted(&both, &[Err(REFUSED), NONE, Ok(())]).await, (Ok(()), vec![V6, V4, V4]));
        // Three new attempts for the host, not for each address.
        let used_up = [NONE; 5];
        let expected = (Err(Some(NO_LOCAL_PORT)), vec![V6, V6, V6, V6, V4]);
        assert_eq!(scripted(&both, &used_up).await, expected);
        // No address at all: an error, as with tokio.
        assert_eq!(scripted(&[], &[]).await, (Err(None), vec![]));
    }

    #[tokio::test]
    async fn the_wait_for_a_local_port_ends_with_the_bound_of_the_connection() {
        let mut attempts = 0;
        let endless = connect_first([V4].into_iter(), |_| {
            attempts += 1;
            std::future::ready(Err::<(), _>(std::io::Error::from_raw_os_error(NO_LOCAL_PORT)))
        });
        // The first wait is longer than the bound: the caller gets its hand back during a wait.
        let bounded = tokio::time::timeout(Duration::from_millis(1), endless).await;
        assert!(bounded.is_err(), "the bound did not end the attempts: {bounded:?}");
        assert!((1..4).contains(&attempts), "{attempts} attempts");
    }

    #[tokio::test]
    async fn a_host_name_is_resolved_and_a_refused_connection_named() {
        let listener = Listener::bind(&ListenerConfig::tcp(([127, 0, 0, 1], 0).into())).await.unwrap();
        let endpoint = Endpoint::tcp("localhost", listener.local_addr().port());
        let peer = async { drop(MessageStream::connect(&endpoint, MAX).await.unwrap()) };
        assert!(accepted(&listener, peer).await.is_none());
        // A socket that holds its port and does not listen: nobody else can answer there.
        let silent = tokio::net::TcpSocket::new_v4().unwrap();
        silent.bind(([127, 0, 0, 1], 0).into()).unwrap();
        let endpoint = Endpoint::tcp("127.0.0.1", silent.local_addr().unwrap().port());
        let error = MessageStream::connect(&endpoint, MAX).await.unwrap_err().to_string();
        assert!(error.contains(&format!("cannot connect to {endpoint}: ")), "{error}");
    }
}

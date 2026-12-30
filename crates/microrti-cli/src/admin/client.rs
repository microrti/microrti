//! The HTTP client of the administration API: URL, token, TLS, timeouts, and the reading of the
//! envelope, of lists and of errors.

use std::io::{BufRead, BufReader};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc;
use std::time::Duration;

use ureq::config::Config;
use ureq::http;
use ureq::tls::{Certificate, RootCerts, TlsConfig, TlsProvider};
use ureq::unversioned::resolver::{DefaultResolver, ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::{ConnectionDetails, Connector, DefaultConnector, NextTimeout};
use ureq::{Agent, Body};

use super::failure::{Exit, Failure};
use super::json::Node;
use super::stream::{Record, Stream, StreamFormat, StreamParser};
use super::token::{self, Token};

/// The address of the administration API when neither `--rti` nor `MICRORTI_RTI` gives one: the
/// default `[admin] listen` of the server.
pub const DEFAULT_URL: &str = "http://127.0.0.1:15170";

/// The largest answer read into memory (the dump of a big federation, a large FDD).
const BODY_LIMIT: u64 = 1 << 30;

/// The page size asked for when every page of a list is wanted: the largest the API serves.
const PAGE: u32 = 1000;

/// `WSAENOBUFS`, what `connect` gives on Windows when the system finds no local port. It also gives it now and
/// then with thousands of ports free, and the same `connect` then succeeds. No other system has an error of
/// this number. The Federate Protocol client of this workspace tries again in the same way.
const NO_LOCAL_PORT: i32 = 10055;

/// The wait before each new attempt after [`NO_LOCAL_PORT`]; when they are used up the error is reported.
const NO_LOCAL_PORT_WAITS: [Duration; 3] =
    [Duration::from_millis(10), Duration::from_millis(50), Duration::from_millis(100)];

/// The media types the client asks for.
pub mod accept {
    /// Every resource but documents and streams.
    pub const JSON: &str = "application/json";
    /// The FDD and the FOM modules as XML.
    pub const XML: &str = "application/xml";
    /// Streams, one JSON object per line.
    pub const NDJSON: &str = "application/x-ndjson";
}

/// How to reach the API.
#[derive(Clone, Debug)]
pub struct ClientOptions {
    /// The base URL: `http://HOST:PORT` or `https://HOST:PORT`, maybe with a path prefix.
    pub url: String,
    /// The bearer token, reader or admin. With the one of a server on this host ([`Token::Local`]), the
    /// client connects to the address of that server only, whatever the URL.
    pub token: Token,
    /// How long a request may take, answer included (streams: until the answer starts).
    pub timeout: Duration,
    /// PEM file with the certificates the certificate of an `https` server must chain to.
    pub trust_anchors: Option<PathBuf>,
    /// Accept any certificate (test benches with self-signed certificates).
    pub insecure: bool,
}

/// The parameters of a query string, in order; repeated keys are allowed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Query(Vec<(String, String)>);

impl Query {
    /// An empty query.
    pub fn new() -> Query {
        Query::default()
    }

    /// Adds `key=value`.
    pub fn push(&mut self, key: &str, value: impl ToString) -> &mut Query {
        self.0.push((key.to_owned(), value.to_string()));
        self
    }

    /// Adds `key=value` when there is a value.
    pub fn push_opt(&mut self, key: &str, value: Option<impl ToString>) -> &mut Query {
        if let Some(value) = value {
            self.push(key, value);
        }
        self
    }

    /// Whether `key` is present.
    pub fn has(&self, key: &str) -> bool {
        self.0.iter().any(|(name, _)| name == key)
    }

    /// The query string, `?` included, or nothing when there are no parameters.
    pub fn to_query_string(&self) -> String {
        if self.0.is_empty() {
            return String::new();
        }
        let pairs: Vec<String> =
            self.0.iter().map(|(key, value)| format!("{}={}", encode(key), encode(value))).collect();
        format!("?{}", pairs.join("&"))
    }
}

/// Percent-encodes text for a path segment or a query value: everything but the unreserved characters
/// of RFC 3986.
pub fn encode(text: &str) -> String {
    let mut encoded = String::with_capacity(text.len());
    for octet in text.bytes() {
        if octet.is_ascii_alphanumeric() || matches!(octet, b'-' | b'.' | b'_' | b'~') {
            encoded.push(char::from(octet));
        } else {
            encoded.push_str(&format!("%{octet:02X}"));
        }
    }
    encoded
}

/// An answer of the server, read whole.
#[derive(Clone, Debug)]
pub struct Reply {
    /// The HTTP status.
    pub status: u16,
    /// The media type, without parameters.
    pub content_type: Option<String>,
    /// The body.
    pub body: Vec<u8>,
}

impl Reply {
    /// Whether the status is 2xx.
    pub fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }

    /// Whether the body is JSON, by its media type.
    pub fn is_json(&self) -> bool {
        self.content_type.as_deref().is_some_and(|kind| kind == "application/json" || kind.ends_with("+json"))
    }
}

/// A JSON answer: the envelope of the API and the resource.
#[derive(Clone, Debug)]
pub struct Envelope {
    /// When the snapshot was taken (RFC 3339), as the server says.
    pub as_of: Node,
    /// The revision of the engine the snapshot is of.
    pub revision: Node,
    /// The resource.
    pub data: Node,
}

impl Envelope {
    /// The items of a list resource: `data.items`.
    pub fn items(&self) -> &[Node] {
        self.data.field("items").as_array().unwrap_or_default()
    }
}

/// A client of the administration API.
pub struct AdminClient {
    base: String,
    token: Token,
    timeout: Duration,
    agent: Agent,
    stream_agent: Agent,
}

impl AdminClient {
    /// A client for the API at `options.url`. Fails on a URL that is not `http` or `https` and on trust
    /// anchors that cannot be read.
    pub fn new(options: &ClientOptions) -> Result<AdminClient, Failure> {
        let base = options.url.trim_end_matches('/').to_owned();
        let scheme = base.split_once("://").map(|(scheme, _)| scheme.to_ascii_lowercase());
        let https = match scheme.as_deref() {
            Some("http") => false,
            Some("https") => true,
            _ => {
                return Err(Failure::usage(format!(
                    "--rti {} is not the URL of an administration API (http:// or https://)",
                    options.url
                ))
                .with_hint(
                    "--rti is the [admin] listener of the server, for example http://127.0.0.1:15170; a \
                     Federate Protocol address (tcp://, tls://, ws://, wss://) goes to `ping --fedpro`",
                ));
            }
        };
        if options.trust_anchors.is_some() && !https {
            return Err(Failure::usage("--tls-trust-anchors needs an https:// URL in --rti"));
        }
        let tls = tls_config(options)?;
        let address = options.token.address();
        let direct = address.is_some() || token::is_loopback(&base);
        let common = || {
            let builder = Agent::config_builder()
                .tls_config(tls.clone())
                .http_status_as_error(false)
                // The API never redirects; a redirect would carry the token elsewhere.
                .max_redirects(0)
                .max_redirects_will_error(false)
                .user_agent(concat!("microrti-cli/", env!("CARGO_PKG_VERSION")));
            // A proxy of the environment is another host: it would read what is sent to this one, the
            // token first.
            if direct { builder.proxy(None) } else { builder }
        };
        let agent = connecting_to(address, common().timeout_global(Some(options.timeout)).build());
        // A stream lasts as long as it is read: only the wait for its start is bounded.
        let stream_agent = connecting_to(
            address,
            common()
                .timeout_connect(Some(options.timeout))
                .timeout_send_request(Some(options.timeout))
                .timeout_recv_response(Some(options.timeout))
                .build(),
        );
        Ok(AdminClient { base, token: options.token.clone(), timeout: options.timeout, agent, stream_agent })
    }

    /// The base URL, without a final `/`.
    pub fn base(&self) -> &str {
        &self.base
    }

    /// The URL of `path` (which starts with `/`) with `query`.
    pub fn url(&self, path: &str, query: &Query) -> String {
        format!("{}{path}{}", self.base, query.to_query_string())
    }

    /// The address of the administration page of the server, which signs in with `ticket`. With the token of
    /// a server on this host, an `http` address names that server by its IP address: a browser could find
    /// another one, of another user, at the other address of `localhost`.
    pub fn page_url(&self, ticket: &str) -> String {
        let parts = self.base.split_once("://");
        let base = match (self.token.address(), parts) {
            (Some(address), Some((scheme, rest))) if scheme.eq_ignore_ascii_case("http") => {
                let path = rest.find('/').map_or("", |start| &rest[start..]);
                format!("http://{address}{path}")
            }
            _ => self.base.clone(),
        };
        format!("{base}/#ticket={}", encode(ticket))
    }

    /// Sends a request and reads the whole answer, whatever its status. `target` is a path with its
    /// query string.
    pub fn call(
        &self,
        method: &str,
        target: &str,
        accept: &str,
        body: Option<&[u8]>,
    ) -> Result<Reply, Failure> {
        let url = format!("{}{target}", self.base);
        let mut response = self.send(&self.agent, method, &url, accept, body)?;
        let status = response.status().as_u16();
        let content_type = media_type(response.headers());
        let body = response.body_mut().with_config().limit(BODY_LIMIT).read_to_vec().map_err(|error| {
            self.transport_failure(error, method, &url)
                .with_hint("the connection broke while the answer was read; try again, or raise --timeout")
        })?;
        Ok(Reply { status, content_type, body })
    }

    /// A JSON operation: sends `body` (JSON), checks the status and reads the envelope.
    pub fn json(
        &self,
        method: &str,
        path: &str,
        query: &Query,
        body: Option<&Node>,
    ) -> Result<Envelope, Failure> {
        let target = format!("{path}{}", query.to_query_string());
        let body = body.map(|body| body.to_json().into_bytes());
        let reply = self.call(method, &target, accept::JSON, body.as_deref())?;
        self.envelope(method, &target, reply)
    }

    /// `GET path` as JSON.
    pub fn get(&self, path: &str, query: &Query) -> Result<Envelope, Failure> {
        self.json("GET", path, query, None)
    }

    /// Every page of a list: follows `next_cursor` and answers with one envelope whose `data` holds all
    /// the items and the `total` of the last page, without `next_cursor`: in ProtoJSON a field with
    /// presence is absent, never `null`, as on the last page of the API.
    pub fn get_all(&self, path: &str, query: &Query) -> Result<Envelope, Failure> {
        let mut items = Vec::new();
        let mut cursor: Option<String> = None;
        let mut seen = std::collections::BTreeSet::new();
        loop {
            let mut page_query = query.clone();
            if !page_query.has("limit") {
                page_query.push("limit", PAGE);
            }
            page_query.push_opt("cursor", cursor.as_deref());
            let page = self.get(path, &page_query)?;
            let Some(page_items) = page.data.field("items").as_array() else {
                return Err(self.not_a_list(path));
            };
            items.extend(page_items.iter().cloned());
            let next = match page.data.field("next_cursor") {
                Node::Null => None,
                Node::String(next) => Some(next.clone()),
                _ => return Err(self.not_a_list(path)),
            };
            match next {
                Some(next) if seen.insert(next.clone()) => cursor = Some(next),
                Some(_) => {
                    return Err(Failure::invalid_response(format!(
                        "GET {}{path}: the server gave the same next_cursor twice",
                        self.base
                    )));
                }
                None => {
                    let total = page.data.field("total").clone();
                    let total = if total.is_null() { Node::from(items.len() as u64) } else { total };
                    let data =
                        Node::Object(vec![("items".into(), Node::Array(items)), ("total".into(), total)]);
                    return Ok(Envelope { as_of: page.as_of, revision: page.revision, data });
                }
            }
        }
    }

    /// `GET path` of a list, one page: fails when `data.items` is not an array.
    pub fn get_page(&self, path: &str, query: &Query) -> Result<Envelope, Failure> {
        let page = self.get(path, query)?;
        if page.data.field("items").as_array().is_none() {
            return Err(self.not_a_list(path));
        }
        Ok(page)
    }

    /// A document that is not JSON (an XML FDD or module): the body of a successful answer.
    pub fn document(&self, path: &str, query: &Query, accept: &str) -> Result<Vec<u8>, Failure> {
        let target = format!("{path}{}", query.to_query_string());
        let reply = self.call("GET", &target, accept, None)?;
        if !reply.is_success() {
            return Err(self.error_reply("GET", &target, &reply));
        }
        Ok(reply.body)
    }

    /// `GET /healthz`: the body, when the status is 2xx and the body is JSON.
    pub fn health(&self) -> Result<Node, Failure> {
        let reply = self.call("GET", "/healthz", accept::JSON, None)?;
        if !reply.is_success() {
            let failure = self.error_reply("GET", "/healthz", &reply);
            return Err(Failure { exit: Exit::Unreachable, ..failure });
        }
        Node::parse_slice(&reply.body).map_err(|error| {
            Failure::invalid_response(format!("GET {}/healthz: the answer is not JSON ({error})", self.base))
        })
    }

    /// Opens a stream: the server sends records until it ends the stream or the reader goes away.
    /// The records are read on a thread of their own and handed over by [`Stream::next`].
    pub fn stream(&self, path: &str, query: &Query) -> Result<Stream, Failure> {
        let target = format!("{path}{}", query.to_query_string());
        let url = format!("{}{target}", self.base);
        let accept = format!("{}, text/event-stream;q=0.5", accept::NDJSON);
        let mut response = self.send(&self.stream_agent, "GET", &url, &accept, None)?;
        let status = response.status().as_u16();
        let content_type = media_type(response.headers());
        if !(200..300).contains(&status) {
            let body = response.body_mut().with_config().limit(BODY_LIMIT).read_to_vec().unwrap_or_default();
            return Err(self.error_reply("GET", &target, &Reply { status, content_type, body }));
        }
        let format = match content_type.as_deref() {
            Some("text/event-stream") => StreamFormat::ServerSentEvents,
            _ => StreamFormat::JsonLines,
        };
        Ok(spawn_reader(response.into_body(), format, url))
    }

    /// The failure of an error answer, with the hint of the API or one of the tool.
    pub fn error_reply(&self, method: &str, target: &str, reply: &Reply) -> Failure {
        let body = Node::parse_slice(&reply.body).ok();
        let error = body.as_ref().and_then(|body| body.get("error"));
        let mut failure = Failure::from_api(reply.status, error);
        if error.is_none() {
            failure.message = format!("{method} {}{target}: {}", self.base, failure.message);
            if failure.hint.is_none() && matches!(reply.status, 404 | 405) {
                failure.hint = Some(
                    "is --rti the administration API of a MicroRTI server ([admin] listen in its RID)?"
                        .into(),
                );
            }
        }
        if failure.code == "unauthenticated" {
            // The hint of the API is about the HTTP header, which is the business of this client.
            failure.hint = Some(self.token.hint());
        }
        if failure.hint.is_none() {
            failure.hint = match failure.exit {
                Exit::Refused if failure.code == "forbidden" => {
                    Some("this needs the admin token; the reader token only reads".into())
                }
                _ => None,
            };
        }
        failure
    }

    fn envelope(&self, method: &str, target: &str, reply: Reply) -> Result<Envelope, Failure> {
        if !reply.is_success() {
            return Err(self.error_reply(method, target, &reply));
        }
        let url = format!("{}{target}", self.base);
        let body = Node::parse_slice(&reply.body).map_err(|error| {
            Failure::invalid_response(format!("{method} {url}: the answer is not JSON ({error})"))
        })?;
        match body.get("data") {
            Some(data) => Ok(Envelope {
                as_of: body.field("as_of").clone(),
                revision: body.field("revision").clone(),
                data: data.clone(),
            }),
            None => Err(Failure::invalid_response(format!(
                "{method} {url}: the answer has no `data`, so it is not an answer of the administration API"
            ))),
        }
    }

    fn not_a_list(&self, path: &str) -> Failure {
        Failure::invalid_response(format!(
            "GET {}{path}: the answer is not a list (`data.items` and `data.next_cursor`)",
            self.base
        ))
    }

    fn send(
        &self,
        agent: &Agent,
        method: &str,
        url: &str,
        accept: &str,
        body: Option<&[u8]>,
    ) -> Result<http::Response<Body>, Failure> {
        let mut builder = http::Request::builder().method(method).uri(url).header("Accept", accept);
        if let Some(token) = self.token.secret() {
            builder = builder.header("Authorization", format!("Bearer {token}"));
        }
        let invalid =
            |error: http::Error| Failure::usage(format!("cannot make the request {method} {url}: {error}"));
        let sent = match body {
            Some(body) => {
                let request = builder
                    .header("Content-Type", "application/json")
                    .body(body.to_vec())
                    .map_err(invalid)?;
                agent.run(request)
            }
            // An empty body, said to be: without one, the HTTP library announces chunks and sends none but
            // the last.
            None if ["POST", "PUT"].contains(&method) => {
                agent.run(builder.body(Vec::new()).map_err(invalid)?)
            }
            None => agent.run(builder.body(()).map_err(invalid)?),
        };
        sent.map_err(|error| self.transport_failure(error, method, url))
    }

    fn transport_failure(&self, error: ureq::Error, method: &str, url: &str) -> Failure {
        let https = url.starts_with("https:");
        let tls_hint = "the certificate of the server is not trusted: give its trust anchor with \
                        --tls-trust-anchors FILE, or, on a test bench, --tls-insecure";
        let listener_hint = "is the server running, with an administration listener at that address ([admin] \
                             listen in its RID, or --admin-listen)?";
        let seconds = self.timeout.as_secs_f64();
        match error {
            ureq::Error::Timeout(_) => {
                Failure::unreachable(format!("{method} {url}: no answer within {seconds} s"))
                    .with_hint("raise --timeout, or check that the server is up")
            }
            ureq::Error::HostNotFound => {
                Failure::unreachable(format!("{method} {url}: the host name cannot be resolved"))
            }
            ureq::Error::Io(io) if io.kind() == std::io::ErrorKind::ConnectionRefused => {
                Failure::unreachable(format!("{method} {url}: connection refused")).with_hint(listener_hint)
            }
            ureq::Error::Io(io) if https && io.kind() == std::io::ErrorKind::InvalidData => {
                Failure::unreachable(format!("{method} {url}: TLS: {io}")).with_hint(tls_hint)
            }
            ureq::Error::Io(io) => Failure::unreachable(format!("{method} {url}: {io}")),
            ureq::Error::Rustls(error) => {
                Failure::unreachable(format!("{method} {url}: TLS: {error}")).with_hint(tls_hint)
            }
            ureq::Error::Tls(error) => {
                Failure::unreachable(format!("{method} {url}: TLS: {error}")).with_hint(tls_hint)
            }
            ureq::Error::Protocol(error) => {
                Failure::unreachable(format!("{method} {url}: the server does not answer in HTTP ({error})"))
                    .with_hint(
                        "--rti is the administration API (http:// or https://), not a Federate Protocol \
                         listener; for https, check that the listener is admin-tls",
                    )
            }
            ureq::Error::BadUri(uri) => Failure::usage(format!("{uri} is not a usable URL")),
            ureq::Error::ConnectionFailed => {
                Failure::unreachable(format!("{method} {url}: the connection failed"))
                    .with_hint(listener_hint)
            }
            ureq::Error::BodyExceedsLimit(limit) => {
                Failure::invalid_response(format!("{method} {url}: the answer is larger than {limit} bytes"))
            }
            other => Failure::unreachable(format!("{method} {url}: {other}")),
        }
    }
}

/// An HTTP client that connects to `address` only, or, without one, wherever its requests go.
fn connecting_to(address: Option<SocketAddr>, config: Config) -> Agent {
    let connector = TryingAgain(DefaultConnector::default());
    match address {
        Some(address) => Agent::with_parts(config, connector, Only(address)),
        None => Agent::with_parts(config, connector, DefaultResolver::default()),
    }
}

/// A connector that tries again after [`NO_LOCAL_PORT`]: nothing of a request is sent before there is a
/// connection, so that no action is asked for twice.
#[derive(Debug)]
struct TryingAgain<C>(C);

impl<C: Connector> Connector for TryingAgain<C> {
    type Out = C::Out;

    fn connect(
        &self,
        details: &ConnectionDetails,
        chained: Option<()>,
    ) -> Result<Option<Self::Out>, ureq::Error> {
        let mut waits = NO_LOCAL_PORT_WAITS.into_iter();
        loop {
            let result = self.0.connect(details, chained);
            let no_local_port = matches!(
                &result,
                Err(ureq::Error::Io(error)) if error.raw_os_error() == Some(NO_LOCAL_PORT)
            );
            match waits.next() {
                Some(wait) if no_local_port => std::thread::sleep(wait),
                _ => return result,
            }
        }
    }
}

/// The resolver of a client that holds the token of a server on this host: every URL leads to that
/// server. `localhost`, above all, is what the system makes of it: an address the token is not for, or
/// even one that is not of this host.
#[derive(Debug)]
struct Only(SocketAddr);

impl Resolver for Only {
    fn resolve(
        &self,
        _uri: &http::Uri,
        _config: &Config,
        _timeout: NextTimeout,
    ) -> Result<ResolvedSocketAddrs, ureq::Error> {
        let mut addresses = self.empty();
        addresses.push(self.0);
        Ok(addresses)
    }
}

/// The *ring* provider of rustls, whose constructor rustls 0.23.48 deprecates (*ring* has no post-quantum
/// key exchange), with the key exchange groups X25519, P-256 and P-384 in that order: the tool sends a key
/// share for X25519 and lists the other two, to the administration API and for the update check. That is
/// the order of *ring* up to rustls 0.23.47; from 0.23.48 *ring* puts P-384 first, hence the groups set
/// here, so that the TLS of the tool does not depend on the rustls that is built.
#[allow(deprecated)]
pub(crate) fn ring_provider() -> rustls::crypto::CryptoProvider {
    use rustls::crypto::ring::kx_group::{SECP256R1, SECP384R1, X25519};
    rustls::crypto::CryptoProvider {
        kx_groups: vec![X25519, SECP256R1, SECP384R1],
        ..rustls::crypto::ring::default_provider()
    }
}

/// The TLS configuration of `https` URLs.
fn tls_config(options: &ClientOptions) -> Result<TlsConfig, Failure> {
    let builder = TlsConfig::builder()
        .provider(TlsProvider::Rustls)
        .unversioned_rustls_crypto_provider(Arc::new(ring_provider()));
    if options.insecure {
        return Ok(builder.disable_verification(true).build());
    }
    let Some(file) = &options.trust_anchors else {
        return Ok(builder.root_certs(RootCerts::PlatformVerifier).build());
    };
    let pem = std::fs::read(file).map_err(|error| {
        Failure::usage(format!("cannot read the trust anchors {}: {error}", file.display()))
    })?;
    let mut certificates = Vec::new();
    for item in ureq::tls::parse_pem(&pem) {
        match item {
            Ok(ureq::tls::PemItem::Certificate(certificate)) => certificates.push(certificate),
            Ok(_) => {}
            Err(error) => {
                return Err(Failure::usage(format!(
                    "the trust anchors {} are not PEM certificates: {error}",
                    file.display()
                )));
            }
        }
    }
    if certificates.is_empty() {
        return Err(Failure::usage(format!("the trust anchors {} hold no certificate", file.display())));
    }
    let certificates: Vec<Certificate<'static>> = certificates;
    Ok(builder.root_certs(RootCerts::new_with_certs(&certificates)).build())
}

/// The media type of an answer, lowercase, without parameters.
fn media_type(headers: &http::HeaderMap) -> Option<String> {
    let value = headers.get(http::header::CONTENT_TYPE)?.to_str().ok()?;
    Some(value.split(';').next().unwrap_or_default().trim().to_ascii_lowercase())
}

/// Reads the records of a stream on a thread of its own.
fn spawn_reader(body: Body, format: StreamFormat, url: String) -> Stream {
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let mut reader = BufReader::new(body.into_reader());
        let mut parser = StreamParser::new(format);
        let mut line = String::new();
        loop {
            line.clear();
            let record = match reader.read_line(&mut line) {
                Ok(0) => {
                    let _ = sender.send(Record::End);
                    return;
                }
                Ok(_) => match parser.line(line.trim_end_matches(['\r', '\n'])) {
                    Ok(Some(record)) => Record::Item(record),
                    Ok(None) => continue,
                    Err(error) => Record::Failed(Failure::invalid_response(format!("{url}: {error}"))),
                },
                Err(error) => Record::Failed(
                    Failure::unreachable(format!("{url}: the stream broke: {error}")).with_hint(
                        "start it again; `--since SEQ` resumes where it stopped while records are buffered",
                    ),
                ),
            };
            let last = matches!(record, Record::Failed(_));
            // The receiver is gone when the command has ended the stream itself.
            if sender.send(record).is_err() || last {
                return;
            }
        }
    });
    Stream::new(receiver)
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    #[test]
    fn names_and_values_are_percent_encoded() {
        assert_eq!(encode("Restaurant"), "Restaurant");
        assert_eq!(encode("my fed/1?x=y&z"), "my%20fed%2F1%3Fx%3Dy%26z");
        assert_eq!(encode("Café"), "Caf%C3%A9");
        let mut query = Query::new();
        query.push("class", "Food.Drink").push("class", "A B").push_opt("limit", None::<u32>);
        assert_eq!(query.to_query_string(), "?class=Food.Drink&class=A%20B");
        assert_eq!(Query::new().to_query_string(), "");
    }

    /// Fails with these errors of the system, one for each attempt, then connects.
    #[derive(Debug)]
    struct Failing {
        errors: Mutex<Vec<i32>>,
        attempts: Arc<AtomicUsize>,
        connector: DefaultConnector,
    }

    impl Connector for Failing {
        type Out = <DefaultConnector as Connector>::Out;

        fn connect(
            &self,
            details: &ConnectionDetails,
            chained: Option<()>,
        ) -> Result<Option<Self::Out>, ureq::Error> {
            self.attempts.fetch_add(1, Ordering::SeqCst);
            match self.errors.lock().expect("no panic").pop() {
                Some(error) => Err(ureq::Error::Io(std::io::Error::from_raw_os_error(error))),
                None => self.connector.connect(details, chained),
            }
        }
    }

    /// The status of a request to a server that answers once, or the error of the system, and the number of
    /// attempts to connect.
    fn request_after(errors: &[i32]) -> (Result<u16, Option<i32>>, usize) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a port");
        let url = format!("http://{}/", listener.local_addr().expect("an address"));
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("a connection");
            let _ = stream.read(&mut [0; 1024]);
            let _ = stream.write_all(b"HTTP/1.1 204 No Content\r\n\r\n");
        });
        let attempts = Arc::new(AtomicUsize::new(0));
        let connector = Failing {
            errors: Mutex::new(errors.to_vec()),
            attempts: attempts.clone(),
            connector: DefaultConnector::default(),
        };
        let config = Agent::config_builder().proxy(None).build();
        let agent = Agent::with_parts(config, TryingAgain(connector), DefaultResolver::default());
        let status = match agent.get(&url).call() {
            Ok(response) => Ok(response.status().as_u16()),
            Err(ureq::Error::Io(error)) => Err(error.raw_os_error()),
            Err(error) => panic!("{error}"),
        };
        (status, attempts.load(Ordering::SeqCst))
    }

    #[test]
    fn a_connection_without_a_local_port_is_tried_again() {
        assert_eq!(request_after(&[]), (Ok(204), 1));
        assert_eq!(request_after(&[NO_LOCAL_PORT]), (Ok(204), 2));
        assert_eq!(request_after(&[NO_LOCAL_PORT; 3]), (Ok(204), 4));
        assert_eq!(request_after(&[NO_LOCAL_PORT; 4]), (Err(Some(NO_LOCAL_PORT)), 4));
        // Address in use, reset and refused on Windows; ENOBUFS of macOS and of Linux.
        for error in [10048, 10054, 10061, 55, 105] {
            assert_eq!(request_after(&[error]), (Err(Some(error)), 1));
        }
    }

    #[test]
    fn only_http_and_https_urls_are_taken() {
        let options = |url: &str| ClientOptions {
            url: url.into(),
            token: Token::None(String::new()),
            timeout: Duration::from_secs(1),
            trust_anchors: None,
            insecure: false,
        };
        for url in ["tcp://localhost:15164", "localhost:15170", "ws://x"] {
            let failure = AdminClient::new(&options(url)).err().expect(url);
            assert_eq!(failure.exit, Exit::Usage, "{url}");
            assert!(failure.hint.unwrap_or_default().contains("ping --fedpro"), "{url}");
        }
        let client = AdminClient::new(&options("HTTP://127.0.0.1:15170/")).expect("http");
        assert_eq!(client.url("/v1/server", &Query::new()), "HTTP://127.0.0.1:15170/v1/server");
        AdminClient::new(&options("https://rti.example/admin")).expect("https with a path prefix");
    }

    #[test]
    fn the_page_of_a_server_is_where_its_token_goes() {
        let page = |url: &str, token: &Token| {
            let options = ClientOptions {
                url: url.into(),
                token: token.clone(),
                timeout: Duration::from_secs(1),
                trust_anchors: None,
                insecure: false,
            };
            AdminClient::new(&options).expect(url).page_url("5f0c")
        };
        let given = Token::Given { secret: "s".into(), source: "a test".into() };
        for url in ["http://localhost:15170", "https://rti.example/admin"] {
            assert_eq!(page(url, &given), format!("{url}/#ticket=5f0c"));
            assert_eq!(page(&format!("{url}/"), &given), format!("{url}/#ticket=5f0c"));
        }
        // The server that left its token on this host listens on that address, whatever `localhost` is for
        // a browser.
        let local = |address: &str| Token::Local {
            secret: "s".into(),
            file: PathBuf::new(),
            address: address.parse().expect(address),
        };
        let four = local("127.0.0.1:15170");
        assert_eq!(page("http://localhost:15170", &four), "http://127.0.0.1:15170/#ticket=5f0c");
        assert_eq!(page("HTTP://localhost:15170/a/", &four), "http://127.0.0.1:15170/a/#ticket=5f0c");
        assert_eq!(page("http://localhost", &local("[::1]:80")), "http://[::1]:80/#ticket=5f0c");
        // The name is what a certificate is for, and only that server has it.
        assert_eq!(page("https://localhost:15170", &four), "https://localhost:15170/#ticket=5f0c");
        // What a server gives for a ticket stays one.
        let client = AdminClient::new(&ClientOptions {
            url: "http://rti.example".into(),
            token: given,
            timeout: Duration::from_secs(1),
            trust_anchors: None,
            insecure: false,
        });
        assert_eq!(client.unwrap().page_url("a b\"&c"), "http://rti.example/#ticket=a%20b%22%26c");
    }
}

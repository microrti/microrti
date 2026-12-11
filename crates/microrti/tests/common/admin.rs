//! A client of the administration API for the end-to-end tests: an HTTP client (ureq) that returns every
//! status as a value, and a server with the API on.

use std::io::{BufRead, BufReader, Read, Write};
use std::sync::Arc;
use std::time::Duration;

use microrti::{AdminListen, AdminToken, ServerSettings};
use microrti_fedpro::{ClientConfig, Endpoint, blocking};
use microrti_proto::call_request::CallRequest as Request;
use microrti_proto::{CallRequest, ConnectRequest};
use serde_json::Value;
use ureq::tls::{Certificate, PemItem, RootCerts, TlsConfig, TlsProvider};

use super::{TestRti, WAIT};

/// The admin token of the servers of the tests: a server whose settings give none would generate one and
/// write it in the home directory of whoever runs the tests.
pub const TOKEN: &str = "the-admin-token-of-the-tests";

/// A response.
pub struct Reply {
    pub status: u16,
    pub headers: ureq::http::HeaderMap,
    pub text: String,
}

impl Reply {
    /// The body as JSON; panics when it is not.
    pub fn json(&self) -> Value {
        serde_json::from_str(&self.text).unwrap_or_else(|error| panic!("not JSON ({error}): {}", self.text))
    }

    /// `data` of the envelope, after checking the envelope.
    pub fn data(&self) -> Value {
        assert_eq!(self.status, 200, "{}", self.text);
        let json = self.json();
        assert!(
            json["as_of"].as_str().is_some_and(|time| time.ends_with('Z') && time.contains('T')),
            "{json}"
        );
        assert!(uint64(&json["revision"]).is_some(), "the revision is a string of decimal digits: {json}");
        json["data"].clone()
    }

    /// The code of an error, after checking the shape of the error.
    pub fn error(&self) -> String {
        let json = self.json();
        let error = &json["error"];
        assert!(error["message"].as_str().is_some_and(|message| !message.is_empty()), "{json}");
        assert!(error.get("hint").is_none_or(Value::is_string), "a hint is a string or absent: {json}");
        error["code"].as_str().unwrap_or_else(|| panic!("no error code: {json}")).to_owned()
    }

    pub fn header(&self, name: &str) -> Option<String> {
        self.headers.get(name).and_then(|value| value.to_str().ok()).map(str::to_owned)
    }
}

/// An integer of 64 bits as ProtoJSON writes it: a JSON string of decimal digits. `None` for anything
/// else, a JSON number included.
pub fn uint64(value: &Value) -> Option<u64> {
    value.as_str().filter(|text| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()))?.parse().ok()
}

/// A client of one server.
#[derive(Clone)]
pub struct Api {
    base: String,
    agent: ureq::Agent,
    token: Option<String>,
}

fn agent(roots: Option<&str>) -> ureq::Agent {
    let mut config = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(WAIT))
        .proxy(None)
        .max_idle_connections(0);
    if let Some(pem) = roots {
        let certificates: Vec<Certificate<'static>> = ureq::tls::parse_pem(pem.as_bytes())
            .filter_map(|item| match item {
                Ok(PemItem::Certificate(certificate)) => Some(certificate.to_owned()),
                _ => None,
            })
            .collect();
        let tls = TlsConfig::builder()
            .provider(TlsProvider::Rustls)
            .root_certs(RootCerts::Specific(Arc::new(certificates)))
            .unversioned_rustls_crypto_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .build();
        config = config.tls_config(tls);
    }
    ureq::Agent::new_with_config(config.build())
}

impl Api {
    /// A client of `base`, for example `http://127.0.0.1:15170`.
    pub fn new(base: &str) -> Api {
        Api { base: base.trim_end_matches('/').to_owned(), agent: agent(None), token: None }
    }

    /// A client of an HTTPS server whose certificate is `root_pem`.
    pub fn https(base: &str, root_pem: &str) -> Api {
        Api { base: base.trim_end_matches('/').to_owned(), agent: agent(Some(root_pem)), token: None }
    }

    /// The same client, sending this bearer token.
    pub fn token(&self, token: &str) -> Api {
        Api { token: Some(token.to_owned()), ..self.clone() }
    }

    /// The same client, sending no token.
    pub fn without_token(&self) -> Api {
        Api { token: None, ..self.clone() }
    }

    pub fn get(&self, path: &str) -> Reply {
        self.send("GET", path, &[], None)
    }

    pub fn send(&self, method: &str, path: &str, headers: &[(&str, &str)], body: Option<&str>) -> Reply {
        let response = self.run(method, path, headers, body);
        let status = response.status().as_u16();
        let headers = response.headers().clone();
        let text =
            response.into_body().read_to_string().unwrap_or_else(|error| panic!("{method} {path}: {error}"));
        Reply { status, headers, text }
    }

    /// Opens a stream: its status and a reader of its body.
    pub fn stream(
        &self,
        path: &str,
        headers: &[(&str, &str)],
    ) -> (u16, String, BufReader<ureq::BodyReader<'static>>) {
        let response = self.run("GET", path, headers, None);
        let status = response.status().as_u16();
        let content_type = response
            .headers()
            .get("content-type")
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_owned();
        (status, content_type, BufReader::new(response.into_body().into_reader()))
    }

    fn run(
        &self,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: Option<&str>,
    ) -> ureq::http::Response<ureq::Body> {
        let mut request = ureq::http::Request::builder().method(method).uri(format!("{}{path}", self.base));
        if let Some(token) = &self.token {
            request = request.header("authorization", format!("Bearer {token}"));
        }
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let outcome = match body {
            Some(body) => self
                .agent
                .run(request.header("content-type", "application/json").body(body.to_owned()).unwrap()),
            None => self.agent.run(request.body(()).unwrap()),
        };
        outcome.unwrap_or_else(|error| panic!("{method} {path}: {error}"))
    }
}

/// Reads the records of a stream until it ends: JSON lines, or the `data:` of Server-Sent Events (with
/// the `id:` and `event:` of each, checked against the record).
pub fn read_records(reader: &mut impl BufRead, sse: bool) -> Vec<Value> {
    let mut records = Vec::new();
    let mut id = None;
    let mut event = None;
    for line in reader.lines() {
        let line = line.expect("read the stream");
        if !sse {
            if !line.is_empty() {
                records.push(serde_json::from_str(&line).unwrap_or_else(|error| panic!("{error}: {line}")));
            }
            continue;
        }
        if let Some(value) = line.strip_prefix("id: ") {
            id = Some(value.to_owned());
        } else if let Some(value) = line.strip_prefix("event: ") {
            event = Some(value.to_owned());
        } else if let Some(value) = line.strip_prefix("data: ") {
            let record: Value = serde_json::from_str(value).unwrap();
            assert_eq!(event.take().as_deref(), record["kind"].as_str(), "event: matches the kind");
            match id.take() {
                Some(id) => assert_eq!(Some(id.parse::<u64>().unwrap()), uint64(&record["seq"])),
                None => assert_eq!(record["kind"], "dropped", "only a drop has no id"),
            }
            records.push(record);
        }
    }
    records
}

/// Sends a request as it is written, over plain HTTP, and reads the status and the rest of the answer:
/// for what an HTTP client does not send.
pub fn raw(api: &Api, request: &str) -> (u16, String) {
    let address = api.base.strip_prefix("http://").expect("plain HTTP");
    let mut stream = std::net::TcpStream::connect(address).expect("connect");
    stream.set_read_timeout(Some(WAIT)).unwrap();
    stream.write_all(request.as_bytes()).expect("send the request");
    let mut answer = String::new();
    stream.read_to_string(&mut answer).expect("read the answer");
    let status = answer.split(' ').nth(1).and_then(|status| status.parse().ok());
    (status.unwrap_or_else(|| panic!("not an HTTP answer: {answer}")), answer)
}

/// A server with the administration API on the loopback interface; `customize` may change the settings.
/// The client sends [`TOKEN`], unless `customize` gives the server tokens: it then sends none.
pub fn start(customize: impl FnOnce(&mut ServerSettings)) -> (TestRti, Api) {
    let mut own_tokens = false;
    let rti = TestRti::with(|settings| {
        settings.admin.listen = Some(AdminListen::loopback());
        customize(settings);
        own_tokens = settings.admin.has_tokens();
        if !own_tokens {
            settings.admin.admin_token = Some(AdminToken::new(TOKEN).unwrap());
        }
    });
    let endpoint = rti.server().admin_endpoint().expect("the administration API is on");
    let api = if endpoint.starts_with("https") {
        Api::https(&endpoint, &rti.certificate.certificate_pem)
    } else {
        Api::new(&endpoint)
    };
    let api = if own_tokens { api } else { api.token(TOKEN) };
    (rti, api)
}

/// Waits until the event log holds an event that satisfies `condition`, and returns it.
pub fn wait_for_event(api: &Api, query: &str, condition: impl Fn(&Value) -> bool) -> Value {
    let deadline = std::time::Instant::now() + WAIT;
    loop {
        let page = api.get(&format!("/v1/events?{query}")).data();
        if let Some(found) = page["items"].as_array().unwrap().iter().find(|event| condition(event)) {
            return found.clone();
        }
        assert!(std::time::Instant::now() < deadline, "no such event for {query}: {page}");
        // Well below the rate limit of the API.
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// A raw Federate Protocol session to a TCP listener that has called Connect, with its protocol session
/// identifier in 16 hexadecimal digits.
pub fn raw_session(address: std::net::SocketAddr) -> (blocking::ClientSession, String) {
    let config = ClientConfig::new(Endpoint::tcp(address.ip().to_string(), address.port()));
    let session = blocking::ClientSession::connect(config).expect("open a session");
    let connect = CallRequest { call_request: Some(Request::ConnectRequest(ConnectRequest {})) };
    session.call(connect).expect("Connect");
    let protocol = format!("{:016x}", session.session_id());
    (session, protocol)
}

/// A federation execution `Lunch` (Restaurant FOM, `HLAinteger64Time`) with two federates: `Waiter`,
/// time-regulating, publishes `Food.Drink.Soda` (`Flavor`, `NumberCups`), registers `Soda1`, updates its
/// flavor to Cola (101) and advances to 5; `Cook`, time-constrained, subscribes the same attributes. A
/// synchronization point `Ready` is registered.
pub struct Lunch {
    pub waiter: super::Federate,
    pub cook: super::Federate,
    pub soda: microrti_client::ObjectInstanceHandle,
    pub flavor: microrti_client::AttributeHandle,
    pub cups: microrti_client::AttributeHandle,
    pub soda_class: microrti_client::ObjectClassHandle,
}

impl Lunch {
    pub fn start(rti: &super::TestRti) -> Lunch {
        use microrti_client::{
            AttributeHandleSet, AttributeHandleValueMap, Bytes, Callback, FomModule, LogicalTime,
            LogicalTimeInterval,
        };
        let fom =
            FomModule::file(concat!(env!("CARGO_MANIFEST_DIR"), "/../../fom/RestaurantFOMmodule-2025.xml"));
        let address = rti.address(microrti::TransportKind::Tcp);
        let waiter = super::Federate::connect(&address);
        let cook = super::Federate::connect(&rti.address(microrti::TransportKind::WebSocket));
        waiter.rti.create_federation_execution_with_time("Lunch", &fom, "HLAinteger64Time").unwrap();
        waiter.rti.join_federation_execution_with_name("Waiter", "Waiter", "Lunch").unwrap();
        cook.rti.join_federation_execution_with_name("Cook", "Cook", "Lunch").unwrap();
        let soda_class = waiter.rti.get_object_class_handle("HLAobjectRoot.Food.Drink.Soda").unwrap();
        let flavor = waiter.rti.get_attribute_handle(&soda_class, "Flavor").unwrap();
        let cups = waiter.rti.get_attribute_handle(&soda_class, "NumberCups").unwrap();
        let attributes: AttributeHandleSet = [flavor.clone(), cups.clone()].into_iter().collect();
        waiter.rti.publish_object_class_attributes(&soda_class, &attributes).unwrap();
        cook.rti.subscribe_object_class_attributes(&soda_class, &attributes).unwrap();
        waiter.rti.enable_time_regulation(LogicalTimeInterval::Integer64(1)).unwrap();
        waiter.wait_for("time regulation", |c| matches!(c, Callback::TimeRegulationEnabled { .. }));
        cook.rti.enable_time_constrained().unwrap();
        cook.wait_for("time constrained", |c| matches!(c, Callback::TimeConstrainedEnabled { .. }));
        waiter.rti.reserve_object_instance_name("Soda1").unwrap();
        waiter.wait_for("the name", |c| matches!(c, Callback::ObjectInstanceNameReservationSucceeded { .. }));
        let soda = waiter.rti.register_object_instance_with_name(&soda_class, "Soda1").unwrap();
        let values = AttributeHandleValueMap::from([(flavor.clone(), Bytes::from_static(&[0, 0, 0, 101]))]);
        waiter.rti.update_attribute_values(&soda, &values, b"pour").unwrap();
        // A time-constrained federate receives the update when it advances (8.1); the discovery comes now.
        cook.wait_for("the soda", |c| matches!(c, Callback::DiscoverObjectInstance { .. }));
        waiter.rti.register_federation_synchronization_point("Ready", b"go").unwrap();
        waiter.wait_for("the announcement", |c| matches!(c, Callback::AnnounceSynchronizationPoint { .. }));
        waiter.rti.time_advance_request(LogicalTime::Integer64(5)).unwrap();
        waiter.wait_for("the grant", |c| matches!(c, Callback::TimeAdvanceGrant { .. }));
        Lunch { waiter, cook, soda, flavor, cups, soda_class }
    }

    /// Resigns both federates, destroys the federation execution and disconnects.
    pub fn end(self) {
        use microrti_client::ResignAction;
        self.cook.rti.resign_federation_execution(ResignAction::NoAction).unwrap();
        self.waiter.rti.resign_federation_execution(ResignAction::DeleteObjects).unwrap();
        self.waiter.rti.destroy_federation_execution("Lunch").unwrap();
        self.cook.disconnect();
        self.waiter.disconnect();
    }
}

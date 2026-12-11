//! What the service hands to the traces, the traffic stream and the last-value cache (docs/ADMIN-API.md,
//! 3.4 and 3.5). Everything here runs under the engine lock, so it only copies: a few protobuf messages
//! into a bounded channel, a record into a broadcast that only exists while someone streams, bytes into a
//! bounded map. Names, decoding and JSON come later, on other threads.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::SyncSender;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock};
use std::time::{Duration, SystemTime};

use axum::body::Bytes;
use microrti_engine::handles::ObjectInstanceHandle;
use microrti_engine::meta::ServiceGroup;
use microrti_engine::{ConnId, Rti};
use microrti_proto::call_request::CallRequest as Request;
use microrti_proto::call_response::CallResponse as Response;
use microrti_proto::callback_request::CallbackRequest as Callback;
use microrti_proto::{CallRequest, CallResponse, CallbackRequest, Message};
use tokio::sync::broadcast;

use super::digest::Digests;
use super::stream::StreamRecord;
use super::trace::{Destination, FilesOf, TraceConfig};
use super::trace_rules::Rules;

/// Records a traffic stream may fall behind before it loses some.
const TRAFFIC_BUFFER: usize = 4096;

/// Captures waiting for the trace thread before new ones are dropped, and the octets of their messages.
pub(crate) const TRACE_QUEUE: usize = 8192;
const TRACE_OCTETS: usize = 64 * 1024 * 1024;

/// What a traced federate has traced: every service, or these.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct TraceFilter {
    /// The names of services and callbacks (`UpdateAttributeValues`, `ReflectAttributeValues`); empty with no
    /// group: every one.
    pub(crate) services: BTreeSet<String>,
    /// Service groups, for the calls.
    pub(crate) groups: BTreeSet<ServiceGroup>,
    /// Callbacks are traced too.
    pub(crate) callbacks: bool,
}

impl TraceFilter {
    fn everything(&self) -> bool {
        self.services.is_empty() && self.groups.is_empty()
    }

    fn call(&self, name: &str, group: ServiceGroup) -> bool {
        self.everything() || self.groups.contains(&group) || self.services.contains(name)
    }

    fn callback(&self, name: &str) -> bool {
        self.callbacks && (self.everything() || self.services.contains(name))
    }
}

/// A traced call or callback, as captured.
#[derive(Debug)]
pub(crate) enum TraceCapture {
    Call {
        /// The membership of the federate ([`Traced::join`]).
        join: u64,
        time: SystemTime,
        federation: String,
        federate: u32,
        service: String,
        request: CallRequest,
        response: CallResponse,
        duration: Duration,
        /// The class of the object instance the call names, looked up before it ran.
        object_class: Option<u32>,
    },
    Callback {
        join: u64,
        time: SystemTime,
        federation: String,
        federate: u32,
        callback: CallbackRequest,
        object_class: Option<u32>,
    },
}

impl TraceCapture {
    /// The size of its messages.
    fn octets(&self) -> usize {
        match self {
            TraceCapture::Call { request, response, .. } => request.encoded_len() + response.encoded_len(),
            TraceCapture::Callback { callback, .. } => callback.encoded_len(),
        }
    }
}

/// One record of the traffic of a federation execution, before rendering.
#[derive(Clone, Debug)]
pub(crate) struct TrafficRecord {
    pub(crate) seq: u64,
    pub(crate) kind: &'static str,
    pub(crate) time: SystemTime,
    pub(crate) federation: String,
    pub(crate) federate: u32,
    pub(crate) federate_name: Option<String>,
    pub(crate) object: Option<u64>,
    /// The name of that object instance.
    pub(crate) object_name: Option<String>,
    /// The handle of the class (object or interaction).
    pub(crate) class: Option<u32>,
    pub(crate) name: Option<String>,
    pub(crate) timestamp: Option<Bytes>,
    pub(crate) tag: Option<Bytes>,
    /// Attribute or parameter handles and their values.
    pub(crate) values: Vec<(u32, Bytes)>,
}

impl StreamRecord for TrafficRecord {
    fn seq(&self) -> u64 {
        self.seq
    }

    fn kind(&self) -> &str {
        self.kind
    }
}

/// The last value of one attribute of one instance.
#[derive(Clone, Debug)]
pub(crate) struct LastValue {
    pub(crate) value: Bytes,
    pub(crate) updated_at: SystemTime,
    pub(crate) producer: u32,
    pub(crate) timestamp: Option<Bytes>,
    /// Order of the update among all the cached ones, for the eviction.
    order: u64,
}

/// Federation execution, object instance, attribute.
type ValueKey = (String, u64, u32);

/// The last values of the attributes: at most `capacity` entries; when it is full, the entry updated longest
/// ago goes. The values of an instance go when it is deleted through the RTI, those of a federation
/// execution when it is destroyed.
struct LastValues {
    capacity: usize,
    entries: BTreeMap<ValueKey, LastValue>,
    by_order: BTreeMap<u64, ValueKey>,
    next: u64,
}

impl LastValues {
    fn put(&mut self, key: ValueKey, mut value: LastValue) {
        if self.capacity == 0 {
            return;
        }
        value.order = self.next;
        self.next += 1;
        if let Some(old) = self.entries.insert(key.clone(), value) {
            self.by_order.remove(&old.order);
        }
        self.by_order.insert(self.next - 1, key);
        while self.entries.len() > self.capacity {
            let Some((_, oldest)) = self.by_order.pop_first() else { break };
            self.entries.remove(&oldest);
        }
    }

    fn remove_range(&mut self, first: ValueKey, last: ValueKey) {
        let removed: Vec<ValueKey> = self.entries.range(first..=last).map(|(key, _)| key.clone()).collect();
        for key in removed {
            if let Some(value) = self.entries.remove(&key) {
                self.by_order.remove(&value.order);
            }
        }
    }
}

/// A federate that is traced.
#[derive(Clone, Debug)]
pub(crate) struct Traced {
    /// The number of its membership ([`crate::service::SessionBook::join`]), under which its trace is
    /// kept.
    pub(crate) join: u64,
    pub(crate) federation: String,
    /// Its handle, which a federation restore may change.
    pub(crate) federate: u32,
    pub(crate) filter: TraceFilter,
}

/// How a federate is traced.
#[derive(Clone, Debug)]
pub(crate) struct Configured {
    pub(crate) config: TraceConfig,
    /// The files it is written to, when it is.
    pub(crate) files: Option<FilesOf>,
}

/// A federate that has just joined.
pub(crate) struct Joined<'a> {
    /// The number of its membership.
    pub(crate) join: u64,
    pub(crate) federation: &'a str,
    /// Its handle.
    pub(crate) federate: u32,
    pub(crate) name: &'a str,
    pub(crate) federate_type: &'a str,
}

/// The taps of one server.
pub(crate) struct Taps {
    traced: RwLock<BTreeMap<ConnId, Traced>>,
    any_traced: AtomicBool,
    /// How federates are traced, by their memberships.
    configs: Mutex<BTreeMap<u64, Configured>>,
    /// The memberships that ended and have a trace, for the trace thread to close their files.
    ended: Mutex<Vec<u64>>,
    /// The federates to trace from their join on.
    pub(crate) rules: Rules,
    trace: Mutex<Option<SyncSender<TraceCapture>>>,
    /// The octets of the captures that wait.
    trace_octets: AtomicUsize,
    /// Captures dropped because the trace thread was behind.
    pub(crate) trace_dropped: AtomicU64,
    traffic: broadcast::Sender<Arc<TrafficRecord>>,
    traffic_seq: AtomicU64,
    last_values: Mutex<LastValues>,
    /// The digests of the FOMs, forgotten with their federation executions.
    pub(crate) digests: Digests,
}

/// What a call needs of the taps, decided before it runs.
pub(crate) struct Interest {
    federation: String,
    federate: u32,
    /// The call is traced: the membership of the federate.
    trace: Option<u64>,
    traffic: bool,
    last_values: bool,
    object_class: Option<u32>,
    /// For the traffic: the names of the federate, and of the object instance the call is about.
    federate_name: Option<String>,
    object_name: Option<String>,
    request: CallRequest,
    started: std::time::Instant,
}

/// The kinds of calls the traffic stream and the last values see.
fn traffic_kind(request: &Request) -> Option<&'static str> {
    match request {
        Request::UpdateAttributeValuesRequest(_) | Request::UpdateAttributeValuesWithTimeRequest(_) => {
            Some("update")
        }
        Request::SendInteractionRequest(_) | Request::SendInteractionWithTimeRequest(_) => {
            Some("interaction")
        }
        Request::SendDirectedInteractionRequest(_) | Request::SendDirectedInteractionWithTimeRequest(_) => {
            Some("directed_interaction")
        }
        Request::RegisterObjectInstanceRequest(_) | Request::RegisterObjectInstanceWithNameRequest(_) => {
            Some("register")
        }
        Request::DeleteObjectInstanceRequest(_) | Request::DeleteObjectInstanceWithTimeRequest(_) => {
            Some("delete")
        }
        _ => None,
    }
}

/// The object instance a call names.
fn object_of(request: &Request) -> Option<u64> {
    let handle = match request {
        Request::UpdateAttributeValuesRequest(r) => r.object_instance.as_ref(),
        Request::UpdateAttributeValuesWithTimeRequest(r) => r.object_instance.as_ref(),
        Request::DeleteObjectInstanceRequest(r) => r.object_instance.as_ref(),
        Request::DeleteObjectInstanceWithTimeRequest(r) => r.object_instance.as_ref(),
        Request::SendDirectedInteractionRequest(r) => r.object_instance.as_ref(),
        Request::SendDirectedInteractionWithTimeRequest(r) => r.object_instance.as_ref(),
        _ => None,
    }?;
    Some(u64::from_be_bytes(handle.data.as_ref().try_into().ok()?))
}

/// The object instance a callback names.
pub(crate) fn callback_object(callback: &Callback) -> Option<u64> {
    let handle = match callback {
        Callback::ReflectAttributeValues(c) => c.object_instance.as_ref(),
        Callback::ReflectAttributeValuesWithTime(c) => c.object_instance.as_ref(),
        Callback::RemoveObjectInstance(c) => c.object_instance.as_ref(),
        Callback::RemoveObjectInstanceWithTime(c) => c.object_instance.as_ref(),
        Callback::DiscoverObjectInstance(c) => c.object_instance.as_ref(),
        Callback::ReceiveDirectedInteraction(c) => c.object_instance.as_ref(),
        Callback::ReceiveDirectedInteractionWithTime(c) => c.object_instance.as_ref(),
        _ => None,
    }?;
    Some(u64::from_be_bytes(handle.data.as_ref().try_into().ok()?))
}

fn handle4(data: Option<&Bytes>) -> Option<u32> {
    Some(u32::from_be_bytes(data?.as_ref().try_into().ok()?))
}

fn handle8(data: Option<&Bytes>) -> Option<u64> {
    Some(u64::from_be_bytes(data?.as_ref().try_into().ok()?))
}

/// The name of a callback: its protobuf alternative.
pub(crate) fn callback_name(callback: &Callback) -> String {
    let debug = format!("{callback:?}");
    debug.split(['(', ' ', '{']).next().unwrap_or("Callback").to_owned()
}

impl Taps {
    pub(crate) fn new(last_values: usize, trace: Option<SyncSender<TraceCapture>>) -> Taps {
        let (traffic, _) = broadcast::channel(TRAFFIC_BUFFER);
        Taps {
            traced: RwLock::new(BTreeMap::new()),
            any_traced: AtomicBool::new(false),
            configs: Mutex::new(BTreeMap::new()),
            ended: Mutex::new(Vec::new()),
            rules: Rules::default(),
            trace: Mutex::new(trace),
            trace_octets: AtomicUsize::new(0),
            trace_dropped: AtomicU64::new(0),
            traffic,
            traffic_seq: AtomicU64::new(1),
            last_values: Mutex::new(LastValues {
                capacity: last_values,
                entries: BTreeMap::new(),
                by_order: BTreeMap::new(),
                next: 0,
            }),
            digests: Digests::default(),
        }
    }

    /// Traces the calls (and callbacks) of the federate of a connection, or stops.
    pub(crate) fn set_trace(&self, conn: ConnId, federate: Option<Traced>) {
        let mut traced = self.traced.write().unwrap_or_else(PoisonError::into_inner);
        match federate {
            Some(federate) => {
                traced.insert(conn, federate);
            }
            None => {
                traced.remove(&conn);
            }
        }
        self.any_traced.store(!traced.is_empty(), Ordering::Release);
    }

    /// Stops the trace of a federate that left its federation execution, on this connection; another one may
    /// have joined on it since. All the federate did is captured by then.
    pub(crate) fn forget_federate(&self, conn: ConnId, join: u64) {
        {
            let mut traced = self.traced.write().unwrap_or_else(PoisonError::into_inner);
            if traced.get(&conn).is_some_and(|traced| traced.join == join) {
                traced.remove(&conn);
                self.any_traced.store(!traced.is_empty(), Ordering::Release);
            }
        }
        if self.configs().contains_key(&join) {
            self.ended.lock().unwrap_or_else(PoisonError::into_inner).push(join);
        }
    }

    /// How the federates are traced, by their memberships.
    pub(crate) fn configs(&self) -> MutexGuard<'_, BTreeMap<u64, Configured>> {
        self.configs.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A federate joined, with this call: when a rule is for it, it is traced from now on, and the call is
    /// the first of its trace. Under the engine lock, before the federate is told anything.
    pub(crate) fn joined(
        &self,
        conn: ConnId,
        joined: &Joined<'_>,
        request: CallRequest,
        response: &CallResponse,
        duration: Duration,
    ) {
        const SERVICE: &str = "JoinFederationExecution";
        let rule = self.rules.of(joined.federation, joined.name, joined.federate_type);
        let Some((rule, config, filter)) = rule else { return };
        let files = (config.destination != Destination::Stream).then_some(FilesOf::Rule(rule));
        self.configs().insert(joined.join, Configured { config, files });
        if filter.call(SERVICE, ServiceGroup::FederationManagement) {
            self.push_trace(TraceCapture::Call {
                join: joined.join,
                time: SystemTime::now(),
                federation: joined.federation.to_owned(),
                federate: joined.federate,
                service: SERVICE.to_owned(),
                request,
                response: response.clone(),
                duration,
                object_class: None,
            });
        }
        let traced = Traced {
            join: joined.join,
            federation: joined.federation.to_owned(),
            federate: joined.federate,
            filter,
        };
        self.set_trace(conn, Some(traced));
    }

    /// The memberships that ended since the last time this was asked, and were traced at some time. Every
    /// capture of theirs was queued before.
    pub(crate) fn take_ended(&self) -> Vec<u64> {
        std::mem::take(&mut *self.ended.lock().unwrap_or_else(PoisonError::into_inner))
    }

    pub(crate) fn subscribe_traffic(&self) -> broadcast::Receiver<Arc<TrafficRecord>> {
        self.traffic.subscribe()
    }

    /// Stops the trace thread once what it has is written.
    pub(crate) fn close_trace(&self) {
        self.trace.lock().unwrap_or_else(PoisonError::into_inner).take();
    }

    /// The traced federate of a connection, with the handle the engine knows it by now.
    fn traced(&self, rti: &Rti, conn: ConnId) -> Option<Traced> {
        if !self.any_traced.load(Ordering::Acquire) {
            return None;
        }
        let mut traced = self.traced.read().unwrap_or_else(PoisonError::into_inner).get(&conn).cloned()?;
        if let Some(joined) = rti.federate_of(conn)
            && joined.handle.0 != traced.federate
        {
            // A restore changed it. Kept: a federate that just left has only the one that was kept.
            traced.federate = joined.handle.0;
            let mut all = self.traced.write().unwrap_or_else(PoisonError::into_inner);
            if let Some(kept) = all.get_mut(&conn) {
                kept.federate = joined.handle.0;
            }
        }
        Some(traced)
    }

    fn push_trace(&self, capture: TraceCapture) {
        if let Some(sender) = self.trace.lock().unwrap_or_else(PoisonError::into_inner).as_ref() {
            let octets = capture.octets();
            // One alone is taken whatever its size.
            let waiting = self.trace_octets.fetch_add(octets, Ordering::Relaxed);
            let room = waiting == 0 || waiting + octets <= TRACE_OCTETS;
            if room && sender.try_send(capture).is_ok() {
                return;
            }
            self.trace_octets.fetch_sub(octets, Ordering::Relaxed);
            self.trace_dropped.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// The trace thread is done with a capture.
    pub(crate) fn captured(&self, capture: &TraceCapture) {
        self.trace_octets.fetch_sub(capture.octets(), Ordering::Relaxed);
    }

    /// Before a call runs, under the engine lock: what it needs of the taps. `None`, the common case,
    /// costs a few atomic reads.
    pub(crate) fn before_call(
        &self,
        rti: &Rti,
        conn: ConnId,
        request: &CallRequest,
        service: &str,
        group: ServiceGroup,
    ) -> Option<Interest> {
        let alternative = request.call_request.as_ref()?;
        let kind = traffic_kind(alternative);
        let traffic = kind.is_some() && self.traffic.receiver_count() > 0;
        let last_values = matches!(kind, Some("update" | "delete")) && self.last_values_on();
        let traced = self.traced(rti, conn);
        let trace = traced
            .as_ref()
            .filter(|traced| traced.filter.call(&crate::service::api_service_name(service), group))
            .map(|traced| traced.join);
        if !(trace.is_some() || traffic || last_values) {
            return None;
        }
        let joined = if traffic || traced.is_none() { rti.federate_of(conn) } else { None };
        let federate_name = joined.as_ref().filter(|_| traffic).map(|joined| joined.name.clone());
        let (federation, federate) = match traced {
            Some(traced) => (traced.federation, traced.federate),
            None => joined.map(|joined| (joined.federation, joined.handle.0))?,
        };
        let object = object_of(alternative).map(ObjectInstanceHandle);
        let object_class =
            object.and_then(|object| rti.object_class_of(&federation, object)).map(|(class, _)| class.0);
        // Now: a deletion leaves none.
        let object_name = object
            .filter(|_| traffic)
            .and_then(|object| rti.object_name_of(&federation, object).map(str::to_owned));
        Some(Interest {
            federation,
            federate,
            trace,
            traffic,
            last_values,
            object_class,
            federate_name,
            object_name,
            request: request.clone(),
            started: std::time::Instant::now(),
        })
    }

    fn last_values_on(&self) -> bool {
        self.last_values.lock().unwrap_or_else(PoisonError::into_inner).capacity > 0
    }

    /// After the call, still under the engine lock: the trace, the traffic, the last values.
    pub(crate) fn after_call(
        &self,
        rti: &Rti,
        mut interest: Interest,
        response: &CallResponse,
        service: String,
    ) {
        let names = (interest.federate_name.take(), interest.object_name.take());
        let Interest {
            federation,
            federate,
            trace,
            traffic,
            last_values,
            object_class,
            request,
            started,
            ..
        } = interest;
        let accepted = !matches!(response.call_response, Some(Response::ExceptionData(_)) | None);
        let now = SystemTime::now();
        if accepted && (traffic || last_values) {
            self.traffic_and_values(
                rti,
                &federation,
                federate,
                names,
                object_class,
                &request,
                response,
                now,
                traffic,
                last_values,
            );
        }
        if let Some(join) = trace {
            self.push_trace(TraceCapture::Call {
                join,
                time: now,
                federation,
                federate,
                service,
                request,
                response: response.clone(),
                duration: started.elapsed(),
                object_class,
            });
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn traffic_and_values(
        &self,
        rti: &Rti,
        federation: &str,
        federate: u32,
        (federate_name, object_name): (Option<String>, Option<String>),
        object_class: Option<u32>,
        request: &CallRequest,
        response: &CallResponse,
        time: SystemTime,
        traffic: bool,
        last_values: bool,
    ) {
        let Some(alternative) = &request.call_request else { return };
        let mut record = TrafficRecord {
            seq: 0,
            kind: "",
            time,
            federation: federation.to_owned(),
            federate,
            federate_name,
            object: object_of(alternative),
            object_name,
            class: object_class,
            name: None,
            timestamp: None,
            tag: None,
            values: Vec::new(),
        };
        let attribute_values = |map: Option<&microrti_proto::AttributeHandleValueMap>| -> Vec<(u32, Bytes)> {
            map.map(|map| {
                map.attribute_handle_value
                    .iter()
                    .filter_map(|pair| {
                        Some((handle4(pair.attribute_handle.as_ref().map(|h| &h.data))?, pair.value.clone()))
                    })
                    .collect()
            })
            .unwrap_or_default()
        };
        let parameter_values = |map: Option<&microrti_proto::ParameterHandleValueMap>| -> Vec<(u32, Bytes)> {
            map.map(|map| {
                map.parameter_handle_value
                    .iter()
                    .filter_map(|pair| {
                        Some((handle4(pair.parameter_handle.as_ref().map(|h| &h.data))?, pair.value.clone()))
                    })
                    .collect()
            })
            .unwrap_or_default()
        };
        match alternative {
            Request::UpdateAttributeValuesRequest(r) => {
                record.kind = "update";
                record.tag = Some(r.user_supplied_tag.clone());
                record.values = attribute_values(r.attribute_values.as_ref());
            }
            Request::UpdateAttributeValuesWithTimeRequest(r) => {
                record.kind = "update";
                record.tag = Some(r.user_supplied_tag.clone());
                record.timestamp = r.time.as_ref().map(|time| time.data.clone());
                record.values = attribute_values(r.attribute_values.as_ref());
            }
            Request::SendInteractionRequest(r) => {
                record.kind = "interaction";
                record.class = handle4(r.interaction_class.as_ref().map(|h| &h.data));
                record.tag = Some(r.user_supplied_tag.clone());
                record.values = parameter_values(r.parameter_values.as_ref());
            }
            Request::SendInteractionWithTimeRequest(r) => {
                record.kind = "interaction";
                record.class = handle4(r.interaction_class.as_ref().map(|h| &h.data));
                record.tag = Some(r.user_supplied_tag.clone());
                record.timestamp = r.time.as_ref().map(|time| time.data.clone());
                record.values = parameter_values(r.parameter_values.as_ref());
            }
            Request::SendDirectedInteractionRequest(r) => {
                record.kind = "directed_interaction";
                record.class = handle4(r.interaction_class.as_ref().map(|h| &h.data));
                record.tag = Some(r.user_supplied_tag.clone());
                record.values = parameter_values(r.parameter_values.as_ref());
            }
            Request::SendDirectedInteractionWithTimeRequest(r) => {
                record.kind = "directed_interaction";
                record.class = handle4(r.interaction_class.as_ref().map(|h| &h.data));
                record.tag = Some(r.user_supplied_tag.clone());
                record.timestamp = r.time.as_ref().map(|time| time.data.clone());
                record.values = parameter_values(r.parameter_values.as_ref());
            }
            Request::RegisterObjectInstanceRequest(r) => {
                record.kind = "register";
                record.class = handle4(r.object_class.as_ref().map(|h| &h.data));
                record.object = match &response.call_response {
                    Some(Response::RegisterObjectInstanceResponse(r)) => {
                        handle8(r.result.as_ref().map(|h| &h.data))
                    }
                    _ => None,
                };
            }
            Request::RegisterObjectInstanceWithNameRequest(r) => {
                record.kind = "register";
                record.class = handle4(r.object_class.as_ref().map(|h| &h.data));
                record.name = Some(r.object_instance_name.clone());
                record.object = match &response.call_response {
                    Some(Response::RegisterObjectInstanceWithNameResponse(r)) => {
                        handle8(r.result.as_ref().map(|h| &h.data))
                    }
                    _ => None,
                };
            }
            Request::DeleteObjectInstanceRequest(r) => {
                record.kind = "delete";
                record.tag = Some(r.user_supplied_tag.clone());
            }
            Request::DeleteObjectInstanceWithTimeRequest(r) => {
                record.kind = "delete";
                record.tag = Some(r.user_supplied_tag.clone());
                record.timestamp = r.time.as_ref().map(|time| time.data.clone());
            }
            _ => return,
        }
        if last_values && let Some(object) = record.object {
            let mut cache = self.last_values.lock().unwrap_or_else(PoisonError::into_inner);
            match record.kind {
                "update" => {
                    for (attribute, value) in &record.values {
                        let entry = LastValue {
                            value: value.clone(),
                            updated_at: time,
                            producer: federate,
                            timestamp: record.timestamp.clone(),
                            order: 0,
                        };
                        cache.put((federation.to_owned(), object, *attribute), entry);
                    }
                }
                "delete" => cache.remove_range(
                    (federation.to_owned(), object, 0),
                    (federation.to_owned(), object, u32::MAX),
                ),
                _ => {}
            }
        }
        if traffic {
            if record.kind == "register" {
                let object = record.object.map(ObjectInstanceHandle);
                let name = object.and_then(|object| rti.object_name_of(federation, object));
                record.object_name = name.map(str::to_owned);
            }
            record.seq = self.traffic_seq.fetch_add(1, Ordering::Relaxed);
            let _ = self.traffic.send(Arc::new(record));
        }
    }

    /// The callbacks handed to a connection, under the engine lock: traced when its federate is.
    pub(crate) fn callbacks(&self, rti: &Rti, conn: ConnId, callbacks: &[CallbackRequest]) {
        let Some(Traced { join, federation, federate, filter }) = self.traced(rti, conn) else { return };
        for callback in callbacks {
            let Some(alternative) = &callback.callback_request else { continue };
            if !filter.callback(&callback_name(alternative)) {
                continue;
            }
            let object_class = callback_object(alternative)
                .and_then(|object| rti.object_class_of(&federation, ObjectInstanceHandle(object)))
                .map(|(class, _)| class.0);
            self.push_trace(TraceCapture::Callback {
                join,
                time: SystemTime::now(),
                federation: federation.clone(),
                federate,
                callback: callback.clone(),
                object_class,
            });
        }
    }

    /// The last values of an object instance, by attribute handle.
    pub(crate) fn last_values(&self, federation: &str, object: u64) -> Vec<(u32, LastValue)> {
        let cache = self.last_values.lock().unwrap_or_else(PoisonError::into_inner);
        cache
            .entries
            .range((federation.to_owned(), object, 0)..=(federation.to_owned(), object, u32::MAX))
            .map(|((_, _, attribute), value)| (*attribute, value.clone()))
            .collect()
    }

    /// A federation execution is gone: its last values and the digest of its FOM go.
    pub(crate) fn federation_gone(&self, federation: &str) {
        self.digests.forget(federation);
        self.forget_values(federation);
    }

    /// The last values of a federation execution go: it is gone, or restored to a state in which they were
    /// not sent yet, and in which a handle may be the one of another object instance.
    pub(crate) fn forget_values(&self, federation: &str) {
        let mut cache = self.last_values.lock().unwrap_or_else(PoisonError::into_inner);
        cache.remove_range((federation.to_owned(), 0, 0), (federation.to_owned(), u64::MAX, u32::MAX));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn value(byte: u8) -> LastValue {
        LastValue {
            value: Bytes::from(vec![byte]),
            updated_at: SystemTime::UNIX_EPOCH,
            producer: 1,
            timestamp: None,
            order: 0,
        }
    }

    #[test]
    fn the_cache_evicts_the_entry_updated_longest_ago() {
        let taps = Taps::new(2, None);
        let mut cache = taps.last_values.lock().unwrap();
        cache.put(("F".to_owned(), 1, 1), value(1));
        cache.put(("F".to_owned(), 1, 2), value(2));
        cache.put(("F".to_owned(), 1, 1), value(3));
        cache.put(("F".to_owned(), 2, 1), value(4));
        let keys: Vec<_> = cache.entries.keys().cloned().collect();
        assert_eq!(keys, [("F".to_owned(), 1, 1), ("F".to_owned(), 2, 1)], "(1, 2) was updated longest ago");
        assert_eq!(cache.entries[&("F".to_owned(), 1, 1)].value.as_ref(), [3]);
        assert_eq!(cache.by_order.len(), 2);
        cache.remove_range(("F".to_owned(), 1, 0), ("F".to_owned(), 1, u32::MAX));
        assert_eq!(cache.entries.len(), 1);
        drop(cache);
        taps.federation_gone("F");
        assert!(taps.last_values("F", 2).is_empty());
        let off = Taps::new(0, None);
        off.last_values.lock().unwrap().put(("F".to_owned(), 1, 1), value(1));
        assert!(off.last_values("F", 1).is_empty(), "0: no cache");
    }

    #[test]
    fn trace_filters() {
        let all = TraceFilter { callbacks: true, ..TraceFilter::default() };
        assert!(
            all.call("Anything", ServiceGroup::SupportServices) && all.callback("ReflectAttributeValues")
        );
        let time = TraceFilter {
            groups: [ServiceGroup::TimeManagement].into_iter().collect(),
            services: ["UpdateAttributeValues".to_owned()].into_iter().collect(),
            callbacks: false,
        };
        assert!(time.call("TimeAdvanceRequest", ServiceGroup::TimeManagement));
        assert!(time.call("UpdateAttributeValues", ServiceGroup::ObjectManagement));
        assert!(!time.call("SendInteraction", ServiceGroup::ObjectManagement));
        assert!(!time.callback("TimeAdvanceGrant"), "callbacks off");
    }
}

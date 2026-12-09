//! The trace of a federate (`GET`/`PUT …/trace`, `…/trace/stream`) and the traffic of a federation
//! execution (`…/traffic/stream`), docs/ADMIN-API.md 3.4 and 3.5.
//!
//! The service captures under the engine lock ([`super::taps`]); a thread of the server renders each traced
//! call or callback with the FOM, keeps the last ones for `since`, offers them to the streams and writes them
//! to the files of the federate. The traffic is rendered by each stream.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::PathBuf;
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::SystemTime;

use axum::body::Bytes;
use axum::extract::{Extension, RawQuery, State};
use axum::http::HeaderMap;
use axum::response::Response;
use microrti_engine::meta::ServiceGroup;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::broadcast;

use super::access::Role;
use super::api::{self, ApiError, Params, envelope};
use super::digest::Digests;
use super::engine::{Args, federate_not_found, federation_not_found, read};
use super::events::FileSink;
use super::stream::{self, Format, Limits, StreamRecord, Subscription};
use super::taps::{TraceCapture, TraceFilter};
use super::{ActionSubject, AdminState, render};
use crate::service::{EngineService, SessionBook};

/// Trace records kept for `since`.
const KEPT: usize = 1024;

/// Trace records a stream may fall behind before it loses some.
const LIVE: usize = 1024;

/// A rendered record of a trace.
#[derive(Debug)]
pub(crate) struct TraceRecord {
    seq: u64,
    federation: String,
    federate: u32,
    direction: &'static str,
    json: Value,
}

impl Serialize for TraceRecord {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.json.serialize(serializer)
    }
}

impl StreamRecord for TraceRecord {
    fn seq(&self) -> u64 {
        self.seq
    }

    fn kind(&self) -> &str {
        self.direction
    }
}

/// Where a trace goes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Destination {
    #[default]
    Stream,
    File,
    Both,
}

/// The files of a trace.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TraceFiles {
    #[serde(default)]
    pub(crate) directory: Option<PathBuf>,
    #[serde(default)]
    pub(crate) files_to_keep: Option<usize>,
    #[serde(default)]
    pub(crate) max_file_size_mb: Option<u64>,
}

/// The trace configuration of a federate, as `PUT` takes it and `GET` gives it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub(crate) struct TraceConfig {
    pub(crate) enabled: bool,
    pub(crate) services: Vec<String>,
    pub(crate) callbacks: bool,
    pub(crate) destination: Destination,
    pub(crate) file: Option<TraceFiles>,
}

impl Default for TraceConfig {
    fn default() -> Self {
        TraceConfig {
            enabled: false,
            services: Vec::new(),
            callbacks: true,
            destination: Destination::Stream,
            file: None,
        }
    }
}

/// The groups of services a trace may name as `group:<name>`.
fn group(name: &str) -> Option<ServiceGroup> {
    Some(match name {
        "federation_management" => ServiceGroup::FederationManagement,
        "declaration_management" => ServiceGroup::DeclarationManagement,
        "object_management" => ServiceGroup::ObjectManagement,
        "ownership_management" => ServiceGroup::OwnershipManagement,
        "time_management" => ServiceGroup::TimeManagement,
        "ddm" => ServiceGroup::DataDistributionManagement,
        "support_services" => ServiceGroup::SupportServices,
        _ => return None,
    })
}

impl TraceConfig {
    /// The filter of the service, after checking the names.
    fn filter(&self) -> Result<TraceFilter, ApiError> {
        let mut filter = TraceFilter { callbacks: self.callbacks, ..TraceFilter::default() };
        for name in &self.services {
            if let Some(group_name) = name.strip_prefix("group:") {
                let group = group(group_name).ok_or_else(|| {
                    ApiError::invalid_parameter(
                        "services",
                        format!(
                            "`{}` is not a group (federation_management, declaration_management, object_management, \
                             ownership_management, time_management, ddm, support_services)",
                            api::printable(group_name)
                        ),
                    )
                })?;
                filter.groups.insert(group);
            } else if !name.is_empty()
                && name.chars().next().is_some_and(|first| first.is_ascii_uppercase())
                && name.chars().all(|c| c.is_ascii_alphanumeric())
            {
                filter.services.insert(name.clone());
            } else {
                return Err(ApiError::invalid_parameter(
                    "services",
                    format!("`{}` is not a service name such as UpdateAttributeValues", api::printable(name)),
                ));
            }
        }
        Ok(filter)
    }

    /// The configuration with its file block completed by the defaults of the RID.
    fn resolved(mut self, default_directory: &std::path::Path) -> TraceConfig {
        let file = self.file.take().unwrap_or(TraceFiles {
            directory: None,
            files_to_keep: None,
            max_file_size_mb: None,
        });
        self.file = Some(TraceFiles {
            directory: Some(file.directory.unwrap_or_else(|| default_directory.to_owned())),
            files_to_keep: Some(file.files_to_keep.unwrap_or(10)),
            max_file_size_mb: Some(file.max_file_size_mb.unwrap_or(100)),
        });
        self
    }
}

type FederateKey = (String, u32);

/// The traces of one server.
pub(crate) struct Traces {
    configs: Mutex<BTreeMap<FederateKey, TraceConfig>>,
    files: Mutex<BTreeMap<FederateKey, FileSink<TraceRecord>>>,
    kept: Mutex<(VecDeque<Arc<TraceRecord>>, u64)>,
    live: broadcast::Sender<Arc<TraceRecord>>,
    default_directory: PathBuf,
    started: SystemTime,
}

impl Traces {
    pub(crate) fn new(default_directory: PathBuf, started: SystemTime) -> Traces {
        let (live, _) = broadcast::channel(LIVE);
        Traces {
            configs: Mutex::new(BTreeMap::new()),
            files: Mutex::new(BTreeMap::new()),
            kept: Mutex::new((VecDeque::new(), 1)),
            live,
            default_directory,
            started,
        }
    }

    fn config(&self, key: &FederateKey) -> TraceConfig {
        let configs = self.configs.lock().unwrap_or_else(PoisonError::into_inner);
        configs.get(key).cloned().unwrap_or_default().resolved(&self.default_directory)
    }

    /// Renders and hands out one capture.
    fn publish(&self, capture: &TraceCapture, digests: &Digests, service: &EngineService) {
        let (federation, federate) = match capture {
            TraceCapture::Call { federation, federate, .. }
            | TraceCapture::Callback { federation, federate, .. } => (federation.clone(), *federate),
        };
        let key = (federation.clone(), federate);
        let destination = {
            let configs = self.configs.lock().unwrap_or_else(PoisonError::into_inner);
            configs.get(&key).map(|config| config.destination)
        };
        let Some(destination) = destination else { return };
        let (attributes, parameters) = render::handles_of(capture);
        let digest = digests.get(service, &federation, &attributes, &parameters);
        let record = {
            let mut kept = self.kept.lock().unwrap_or_else(PoisonError::into_inner);
            let seq = kept.1;
            kept.1 += 1;
            let direction = if matches!(capture, TraceCapture::Call { .. }) { "call" } else { "callback" };
            let record = Arc::new(TraceRecord {
                seq,
                federation,
                federate,
                direction,
                json: render::trace(seq, capture, digest.as_deref()),
            });
            if kept.0.len() == KEPT {
                kept.0.pop_front();
            }
            kept.0.push_back(Arc::clone(&record));
            if destination != Destination::File {
                let _ = self.live.send(Arc::clone(&record));
            }
            record
        };
        if destination != Destination::Stream
            && let Some(sink) = self.files.lock().unwrap_or_else(PoisonError::into_inner).get(&key)
        {
            sink.write(record);
        }
    }

    fn subscribe(&self, since: Option<u64>) -> Subscription<TraceRecord> {
        let kept = self.kept.lock().unwrap_or_else(PoisonError::into_inner);
        let live = self.live.subscribe();
        let Some(since) = since else { return Subscription::new(VecDeque::new(), 0, live) };
        let backlog: VecDeque<_> = kept.0.iter().filter(|record| record.seq > since).cloned().collect();
        let first = backlog.front().map_or(kept.1, |record| record.seq);
        Subscription::new(backlog, first.saturating_sub(since.saturating_add(1)), live)
    }

    /// Writes what the trace files have waiting and closes them.
    pub(crate) fn close(&self) {
        let files = std::mem::take(&mut *self.files.lock().unwrap_or_else(PoisonError::into_inner));
        for sink in files.into_values() {
            sink.close();
        }
    }
}

/// The trace thread: renders the captures until the taps close the channel.
pub(crate) fn start_writer(
    traces: Arc<Traces>,
    taps: Arc<super::Taps>,
    service: Arc<EngineService>,
    captures: Receiver<TraceCapture>,
) -> Result<JoinHandle<()>, String> {
    std::thread::Builder::new()
        .name("microrti-trace".to_owned())
        .spawn(move || {
            while let Ok(capture) = captures.recv() {
                traces.publish(&capture, &taps.digests, &service);
            }
        })
        .map_err(|error| format!("cannot start the trace thread: {error}"))
}

/// Reads which session carries a joined federate.
async fn connection_of(state: &Arc<AdminState>, args: &Args) -> Result<(FederateKey, SessionBook), ApiError> {
    let name = args.federation();
    let handle = args.federate()?;
    let lookup = name.clone();
    let (found, _) = read(state, move |rti, books| {
        let joined = rti.inspect_federate(&lookup, handle).is_some();
        (rti.federation_fdd(&lookup).is_some(), joined, books.of_federate(&lookup, handle.0))
    })
    .await?;
    match found {
        (false, ..) => Err(federation_not_found(&name)),
        (true, true, Some(book)) => Ok(((name, handle.0), book)),
        _ => Err(federate_not_found(&name, handle)),
    }
}

pub(crate) async fn get_trace(
    State(state): State<Arc<AdminState>>,
    args: Args,
    RawQuery(query): RawQuery,
) -> Result<Response, ApiError> {
    Params::parse(query.as_deref())?.allow(&[])?;
    let (key, _) = connection_of(&state, &args).await?;
    Ok(envelope(state.stamp(), state.traces.config(&key)))
}

/// A name that fits in a file name.
fn file_name_part(text: &str) -> String {
    text.chars().take(40).map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect()
}

pub(crate) async fn put_trace(
    State(state): State<Arc<AdminState>>,
    Extension(role): Extension<Role>,
    args: Args,
    RawQuery(query): RawQuery,
    body: Bytes,
) -> Result<Response, ApiError> {
    Params::parse(query.as_deref())?.allow(&[])?;
    let config: TraceConfig = serde_json::from_slice(&body)
        .map_err(|error| ApiError::bad_request(format!("the body is not a trace configuration: {error}")))?;
    let filter = config.filter()?;
    let config = config.resolved(&state.traces.default_directory);
    let files = config.file.clone().unwrap_or(TraceFiles {
        directory: None,
        files_to_keep: None,
        max_file_size_mb: None,
    });
    if files.files_to_keep == Some(0) || files.max_file_size_mb == Some(0) {
        return Err(ApiError::invalid_parameter("file", "keep at least one file of at least 1 MiB"));
    }
    let ((federation, handle), book) = connection_of(&state, &args).await?;
    let conn = book.conn;
    let key = (federation.clone(), handle);
    let sink = if config.enabled && config.destination != Destination::Stream {
        let directory = files.directory.clone().unwrap_or_else(|| state.traces.default_directory.clone());
        let family = format!("trace-{}-{handle}-", file_name_part(&federation));
        let started = state.traces.started;
        let keep = files.files_to_keep.unwrap_or(10);
        let bytes = files.max_file_size_mb.unwrap_or(100).saturating_mul(1024 * 1024);
        let opened = tokio::task::spawn_blocking(move || {
            FileSink::start_family(&directory, &family, started, bytes, keep)
        })
        .await
        .map_err(|_| ApiError::internal("the trace files could not be opened"))?;
        Some(opened.map_err(|error| ApiError::invalid_parameter("file.directory", error))?)
    } else {
        None
    };
    {
        state
            .traces
            .configs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(key.clone(), config.clone());
    }
    let old = {
        let mut files = state.traces.files.lock().unwrap_or_else(PoisonError::into_inner);
        match sink {
            Some(sink) => files.insert(key.clone(), sink),
            None => files.remove(&key),
        }
    };
    if let Some(old) = old {
        let _ = tokio::task::spawn_blocking(move || old.close()).await;
    }
    state.taps.set_trace(conn, &federation, handle, config.enabled.then_some(filter));
    let target = format!("{federation}/{handle}");
    let subject = ActionSubject::session(&book);
    state.record_action("set_trace", &target, role, subject, Some(json!({ "enabled": config.enabled })));
    Ok(envelope(state.stamp(), config))
}

pub(crate) async fn trace_stream(
    State(state): State<Arc<AdminState>>,
    args: Args,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Result<Response, ApiError> {
    let params = Params::parse(query.as_deref())?;
    params.allow(&["since", "max_seconds", "max_records"])?;
    let limits = Limits::from_params(&params)?;
    let since = stream::since(&params, &headers)?;
    let (key, _) = connection_of(&state, &args).await?;
    let subscription = state.traces.subscribe(since);
    let select = move |record: &TraceRecord| {
        (record.federation == key.0 && record.federate == key.1).then(|| record.json.to_string())
    };
    Ok(stream::respond(subscription, select, Format::of(&headers), limits, state.shutdown.clone()))
}

/// Whether a class name matches a filter: the class or one of its subclasses, with or without the root.
fn class_matches(name: &str, filters: &[String]) -> bool {
    filters.is_empty()
        || filters.iter().any(|filter| {
            ["", "HLAobjectRoot.", "HLAinteractionRoot."].iter().any(|root| {
                let full = format!("{root}{filter}");
                name == full || name.strip_prefix(full.as_str()).is_some_and(|rest| rest.starts_with('.'))
            })
        })
}

pub(crate) async fn traffic_stream(
    State(state): State<Arc<AdminState>>,
    args: Args,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Result<Response, ApiError> {
    let params = Params::parse(query.as_deref())?;
    params.allow(&["class", "kind", "max_seconds", "max_records"])?;
    let limits = Limits::from_params(&params)?;
    let kinds: BTreeSet<String> = params.all("kind").into_iter().map(str::to_owned).collect();
    for kind in &kinds {
        if !["update", "interaction", "register", "delete"].contains(&kind.as_str()) {
            return Err(ApiError::invalid_parameter("kind", "update, interaction, register or delete"));
        }
    }
    let classes: Vec<String> = params.all("class").into_iter().map(str::to_owned).collect();
    let federation = args.federation();
    let lookup = federation.clone();
    let (exists, _) = read(&state, move |rti, _| rti.federation_fdd(&lookup).is_some()).await?;
    if !exists {
        return Err(federation_not_found(&federation));
    }
    let subscription = Subscription::new(VecDeque::new(), 0, state.taps.subscribe_traffic());
    let (taps, service) = (Arc::clone(&state.taps), Arc::clone(&state.service));
    let select = move |record: &super::taps::TrafficRecord| {
        if record.federation != federation || !(kinds.is_empty() || kinds.contains(record.kind)) {
            return None;
        }
        let attributes: Vec<u32> =
            if record.kind == "update" { record.values.iter().map(|(id, _)| *id).collect() } else { vec![] };
        let parameters: Vec<u32> = if record.kind == "interaction" {
            record.values.iter().map(|(id, _)| *id).collect()
        } else {
            vec![]
        };
        let digest = taps.digests.get(&service, &record.federation, &attributes, &parameters);
        let json = render::traffic(record, digest.as_deref());
        class_matches(json["class"].as_str().unwrap_or_default(), &classes).then(|| json.to_string())
    };
    Ok(stream::respond(subscription, select, Format::of(&headers), limits, state.shutdown.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn class_filters_take_subclasses_with_or_without_the_root() {
        let soda = "HLAobjectRoot.Food.Drink.Soda";
        assert!(class_matches(soda, &[]));
        assert!(class_matches(soda, &["Food.Drink".to_owned()]));
        assert!(class_matches(soda, &["HLAobjectRoot.Food".to_owned()]));
        assert!(class_matches(soda, &["Food.Drink.Soda".to_owned()]));
        assert!(!class_matches(soda, &["Food.Dri".to_owned()]), "a whole name only");
        assert!(!class_matches(soda, &["Employee".to_owned()]));
    }

    #[test]
    fn trace_configurations_are_checked() {
        let config: TraceConfig = serde_json::from_str(
            r#"{"enabled": true, "services": ["UpdateAttributeValues", "group:time_management"]}"#,
        )
        .unwrap();
        let filter = config.filter().unwrap();
        assert!(filter.callbacks, "callbacks by default");
        assert!(filter.groups.contains(&ServiceGroup::TimeManagement));
        let resolved = config.resolved(std::path::Path::new("traces"));
        assert_eq!(resolved.file.unwrap().files_to_keep, Some(10));
        for wrong in [r#"{"services": ["group:nothing"]}"#, r#"{"services": ["update values"]}"#] {
            let config: TraceConfig = serde_json::from_str(wrong).unwrap();
            assert!(config.filter().is_err(), "{wrong}");
        }
        assert!(serde_json::from_str::<TraceConfig>(r#"{"destination": "printer"}"#).is_err());
        assert!(serde_json::from_str::<TraceConfig>(r#"{"enable": true}"#).is_err());
        assert_eq!(file_name_part("Lunch Room-2"), "Lunch_Room_2");
    }
}

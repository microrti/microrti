//! The trace of a federate (`GET`/`PUT …/trace`, `…/trace/stream`) and the traffic of a federation
//! execution (`…/traffic/stream`), docs/ADMIN-API.md 3.4 and 3.5.
//!
//! The service captures under the engine lock ([`super::taps`]); a thread of the server renders each traced
//! call or callback with the FOM, keeps the last ones for `since`, offers them to the streams and writes them
//! to the files of the federate. The traffic is rendered by each stream.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime};

use axum::body::Bytes;
use axum::extract::{Extension, RawQuery, State};
use axum::http::HeaderMap;
use axum::response::Response;
use microrti_admin_proto::v1;
use microrti_engine::handles::FederateHandle;
use microrti_engine::meta::ServiceGroup;
use serde::Serialize;
use serde_json::json;
use tokio::sync::broadcast;
use tracing::warn;

use super::access::Caller;
use super::actions::another_federate;
use super::api::{self, ApiError, Params, envelope};
use super::engine::{Args, federate_not_found, federation_not_found, read};
use super::events::FileSink;
use super::stream::{self, Format, Limits, StreamRecord, Subscription};
use super::taps::{Configured, TraceCapture, TraceFilter, Traced};
use super::{ActionSubject, AdminState, render};
use crate::service::{EngineService, SessionBook};

/// Trace records kept for `since`.
const KEPT: usize = 1024;

/// Trace records a stream may fall behind before it loses some.
const LIVE: usize = 1024;

/// How often the trace thread looks for the federates that left, when nothing is traced.
const CLOSING: Duration = Duration::from_millis(500);

/// A rendered record of a trace.
#[derive(Debug)]
pub(crate) struct TraceRecord {
    seq: u64,
    /// The membership of the federate.
    join: u64,
    direction: &'static str,
    json: v1::TraceRecord,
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
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Destination {
    #[default]
    Stream,
    File,
    Both,
}

/// The files of a trace.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TraceFiles {
    pub(crate) directory: Option<PathBuf>,
    pub(crate) files_to_keep: Option<usize>,
    pub(crate) max_file_size_mb: Option<u64>,
}

/// The trace configuration of a federate, as `PUT` takes it (`TraceConfigRequest`) and `GET` gives it
/// (`TraceConfig`).
#[derive(Clone, Debug, PartialEq, Eq)]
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

impl From<v1::TraceConfigRequest> for TraceConfig {
    fn from(request: v1::TraceConfigRequest) -> Self {
        let destination =
            match request.destination.and_then(|value| v1::TraceDestination::try_from(value).ok()) {
                Some(v1::TraceDestination::File) => Destination::File,
                Some(v1::TraceDestination::Both) => Destination::Both,
                _ => Destination::Stream,
            };
        TraceConfig {
            enabled: request.enabled.unwrap_or(false),
            services: request.services,
            callbacks: request.callbacks.unwrap_or(true),
            destination,
            file: request.file.map(|file| TraceFiles {
                directory: file.directory.map(PathBuf::from),
                files_to_keep: file.files_to_keep.map(|count| count as usize),
                max_file_size_mb: file.max_file_size_mb,
            }),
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

    /// The configuration as the API gives it, every default filled in.
    pub(crate) fn message(&self, default_directory: &std::path::Path) -> v1::TraceConfig {
        let resolved = self.clone().resolved(default_directory);
        let file = resolved.file.unwrap_or(TraceFiles {
            directory: None,
            files_to_keep: None,
            max_file_size_mb: None,
        });
        v1::TraceConfig {
            enabled: resolved.enabled,
            services: resolved.services,
            callbacks: resolved.callbacks,
            destination: match resolved.destination {
                Destination::Stream => v1::TraceDestination::Stream,
                Destination::File => v1::TraceDestination::File,
                Destination::Both => v1::TraceDestination::Both,
            }
            .into(),
            file: Some(v1::TraceFile {
                directory: file.directory.unwrap_or_default().display().to_string(),
                files_to_keep: u32::try_from(file.files_to_keep.unwrap_or(10)).unwrap_or(u32::MAX),
                max_file_size_mb: file.max_file_size_mb.unwrap_or(100),
            }),
        }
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

/// The number of the membership of a federate ([`SessionBook::join`]). A trace goes on, under this number,
/// when a federation restore gives the federate another handle.
type Join = u64;

/// The traces of one server.
pub(crate) struct Traces {
    files: Mutex<BTreeMap<Join, FileSink<TraceRecord>>>,
    kept: Mutex<(VecDeque<Arc<TraceRecord>>, u64)>,
    live: broadcast::Sender<Arc<TraceRecord>>,
    /// The `trace_directory` of the settings, the only one traces are written in.
    default_directory: PathBuf,
    started: SystemTime,
}

impl Traces {
    pub(crate) fn new(default_directory: PathBuf, started: SystemTime) -> Traces {
        let (live, _) = broadcast::channel(LIVE);
        Traces {
            files: Mutex::new(BTreeMap::new()),
            kept: Mutex::new((VecDeque::new(), 1)),
            live,
            default_directory,
            started,
        }
    }

    /// The only directory traces are written in.
    pub(crate) fn default_directory(&self) -> &Path {
        &self.default_directory
    }

    /// Starts the files of the trace of a federate, in `directory`. Their name has the handle of the
    /// federate at this time.
    fn open(
        &self,
        config: &TraceConfig,
        directory: &Path,
        federation: &str,
        federate: u32,
    ) -> Result<FileSink<TraceRecord>, String> {
        let family = format!("trace-{}-{federate}-", file_name_part(federation));
        let files = config.file.as_ref();
        let keep = files.and_then(|files| files.files_to_keep).unwrap_or(10);
        let megabytes = files.and_then(|files| files.max_file_size_mb).unwrap_or(100);
        FileSink::start_family(directory, &family, self.started, megabytes.saturating_mul(1024 * 1024), keep)
    }

    /// Starts the files that a rule asked for, for a federate that has joined.
    fn open_for_rule(
        &self,
        taps: &super::Taps,
        join: Join,
        federation: &str,
        federate: u32,
        config: &TraceConfig,
    ) {
        let asked = config.file.as_ref().and_then(|file| file.directory.as_deref());
        // Checked again: the rule may be old, and what is in the directory another.
        let opened = inside(&self.default_directory, asked.unwrap_or(&self.default_directory))
            .ok_or_else(|| "not in the trace directory of the server any more".to_owned())
            .and_then(|directory| self.open(config, &directory, federation, federate));
        let mut files = self.files.lock().unwrap_or_else(PoisonError::into_inner);
        // What was asked for this federate alone meanwhile wins.
        let wanted =
            taps.configs().get_mut(&join).is_some_and(|configured| std::mem::take(&mut configured.unopened));
        match opened {
            Ok(sink) if wanted => {
                files.insert(join, sink);
            }
            Ok(sink) => sink.close(),
            Err(error) => {
                warn!(federation, federate, %error, "the files of the trace cannot be written");
            }
        }
    }

    /// Renders and hands out one capture.
    fn publish(&self, capture: &TraceCapture, taps: &super::Taps, service: &EngineService) {
        let (join, federation, federate) = match capture {
            TraceCapture::Call { join, federation, federate, .. }
            | TraceCapture::Callback { join, federation, federate, .. } => (*join, federation, *federate),
        };
        let configured = {
            let configs = taps.configs();
            configs.get(&join).map(|configured| {
                // The whole of it only when it is needed.
                let unopened = configured.unopened.then(|| configured.config.clone());
                (configured.config.destination, unopened)
            })
        };
        let Some((destination, unopened)) = configured else { return };
        if let Some(config) = unopened {
            self.open_for_rule(taps, join, federation, federate, &config);
        }
        let (attributes, parameters) = render::handles_of(capture);
        let digest = taps.digests.get(service, federation, &attributes, &parameters);
        let record = {
            let mut kept = self.kept.lock().unwrap_or_else(PoisonError::into_inner);
            let seq = kept.1;
            kept.1 += 1;
            let direction = if matches!(capture, TraceCapture::Call { .. }) { "call" } else { "callback" };
            let record = Arc::new(TraceRecord {
                seq,
                join,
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
            && let Some(sink) = self.files.lock().unwrap_or_else(PoisonError::into_inner).get(&join)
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

    /// Forgets the trace of a federate that left, its files written and closed.
    fn end(&self, taps: &super::Taps, join: Join) {
        taps.configs().remove(&join);
        let sink = self.files.lock().unwrap_or_else(PoisonError::into_inner).remove(&join);
        if let Some(sink) = sink {
            sink.close();
        }
    }

    /// Writes what the trace files have waiting and closes them.
    pub(crate) fn close(&self) {
        let files = std::mem::take(&mut *self.files.lock().unwrap_or_else(PoisonError::into_inner));
        for sink in files.into_values() {
            sink.close();
        }
    }
}

/// Where the traces a caller wants in `asked` really go, when it is `root` (the `trace_directory` of the
/// settings) or inside it: the path with every symbolic link of what exists resolved, to write there and
/// nowhere a link would lead. Creates nothing. Relative paths are relative to the working directory.
fn inside(root: &Path, asked: &Path) -> Option<PathBuf> {
    // What the settings give may lead anywhere, `..` included; what the caller adds to it may not.
    if asked == root {
        return Some(root.to_owned());
    }
    let added = asked.strip_prefix(root).unwrap_or(asked);
    if added.components().any(|component| component == Component::ParentDir) {
        return None;
    }
    let asked = resolved(asked)?;
    asked.starts_with(resolved(root)?).then_some(asked)
}

/// A path made absolute, its symbolic links resolved; what does not exist yet is left as it is written.
/// `None` when that cannot be told: a link that leads nowhere, a directory that cannot be read, `..` under
/// a directory that does not exist.
fn resolved(path: &Path) -> Option<PathBuf> {
    let path = std::env::current_dir().ok()?.join(path);
    let mut missing: Vec<OsString> = Vec::new();
    let mut existing = path.as_path();
    while let Err(error) = existing.symlink_metadata() {
        if error.kind() != std::io::ErrorKind::NotFound {
            return None;
        }
        missing.push(existing.file_name()?.to_owned());
        existing = existing.parent()?;
    }
    let mut resolved = existing.canonicalize().ok()?;
    resolved.extend(missing.iter().rev());
    Some(resolved)
}

/// The trace thread: renders the captures until the taps close the channel, and closes the files of the
/// federates that left.
pub(crate) fn start_writer(
    traces: Arc<Traces>,
    taps: Arc<super::Taps>,
    service: Arc<EngineService>,
    captures: Receiver<TraceCapture>,
) -> Result<JoinHandle<()>, String> {
    std::thread::Builder::new()
        .name("microrti-trace".to_owned())
        .spawn(move || {
            loop {
                // Asked for first: what those federates did is among the captures that wait by then.
                let ended = taps.take_ended();
                if !ended.is_empty() {
                    for capture in captures.try_iter().take(super::taps::TRACE_QUEUE) {
                        traces.publish(&capture, &taps, &service);
                    }
                    ended.into_iter().for_each(|join| traces.end(&taps, join));
                }
                match captures.recv_timeout(CLOSING) {
                    Ok(capture) => traces.publish(&capture, &taps, &service),
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => return,
                }
            }
        })
        .map_err(|error| format!("cannot start the trace thread: {error}"))
}

/// Reads which session carries a joined federate: its federation execution and handle, and its session.
async fn connection_of(state: &Arc<AdminState>, args: &Args) -> Result<(String, u32, SessionBook), ApiError> {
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
        (true, true, Some(book)) => Ok((name, handle.0, book)),
        _ => Err(federate_not_found(&name, handle)),
    }
}

pub(crate) async fn get_trace(
    State(state): State<Arc<AdminState>>,
    args: Args,
    RawQuery(query): RawQuery,
) -> Result<Response, ApiError> {
    Params::parse(query.as_deref())?.allow(&[])?;
    let (_, _, book) = connection_of(&state, &args).await?;
    let config = state.taps.configs().get(&book.join).map(|configured| configured.config.clone());
    let config = config.unwrap_or_default().resolved(state.traces.default_directory());
    Ok(envelope(state.stamp(), config.message(state.traces.default_directory())))
}

/// A name that fits in a file name.
fn file_name_part(text: &str) -> String {
    text.chars().take(40).map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect()
}

/// A trace configuration that was asked for, checked.
pub(crate) struct Checked {
    /// With every default filled in.
    pub(crate) config: TraceConfig,
    pub(crate) filter: TraceFilter,
    /// Where its files really go.
    directory: PathBuf,
}

/// Checks a trace configuration, whether or not there is something to write now, before anything is
/// created.
pub(crate) async fn check(state: &AdminState, request: v1::TraceConfigRequest) -> Result<Checked, ApiError> {
    let config = TraceConfig::from(request);
    let filter = config.filter()?;
    let config = config.resolved(&state.traces.default_directory);
    let files = config.file.as_ref();
    let asked = files.and_then(|files| files.directory.clone());
    let root = state.traces.default_directory.clone();
    let asked = asked.unwrap_or_else(|| root.clone());
    let directory = tokio::task::spawn_blocking(move || inside(&root, &asked))
        .await
        .map_err(|_| ApiError::internal("the directory of the traces could not be checked"))?
        .ok_or_else(|| {
            ApiError::invalid_parameter(
                "file.directory",
                "traces are only written in the trace directory of the server, or in a directory inside it",
            )
            .with_hint(format!(
                "leave it out, or name {} or a directory inside it, without `..` (trace_directory in the \
                 [admin] table of the RID)",
                state.traces.default_directory.display()
            ))
        })?;
    if files.is_some_and(|files| files.files_to_keep == Some(0) || files.max_file_size_mb == Some(0)) {
        return Err(ApiError::invalid_parameter("file", "keep at least one file of at least 1 MiB"));
    }
    Ok(Checked { config, filter, directory })
}

pub(crate) async fn put_trace(
    State(state): State<Arc<AdminState>>,
    Extension(caller): Extension<Caller>,
    args: Args,
    RawQuery(query): RawQuery,
    body: Bytes,
) -> Result<Response, ApiError> {
    Params::parse(query.as_deref())?.allow(&[])?;
    if body.iter().all(u8::is_ascii_whitespace) {
        return Err(ApiError::bad_request("the body is empty: give a trace configuration"));
    }
    let request: v1::TraceConfigRequest = api::read_body(&body)?;
    let meant = request.federate_name.clone();
    let Checked { config, filter, directory } = check(&state, request).await?;
    let (federation, handle, book) = connection_of(&state, &args).await?;
    if let (Some(meant), Some((_, _, name))) = (&meant, &book.federate)
        && meant != name
    {
        return Err(another_federate(handle, meant));
    }
    let sink = if config.enabled && config.destination != Destination::Stream {
        let (traces, config, federation) = (Arc::clone(&state.traces), config.clone(), federation.clone());
        let opened =
            tokio::task::spawn_blocking(move || traces.open(&config, &directory, &federation, handle))
                .await
                .map_err(|_| ApiError::internal("the trace files could not be opened"))?;
        Some(opened.map_err(|error| ApiError::invalid_parameter("file.directory", error))?)
    } else {
        None
    };
    let replaced = {
        let mut files = state.traces.files.lock().unwrap_or_else(PoisonError::into_inner);
        match sink {
            Some(sink) => files.insert(book.join, sink),
            None => files.remove(&book.join),
        }
    };
    let (taps, conn, join) = (Arc::clone(&state.taps), book.conn, book.join);
    let traced = Traced { join, federation: federation.clone(), federate: handle, filter };
    let configured = Configured { config: config.clone(), unopened: false };
    let (applied, _) = read(&state, move |_, books| {
        // Under the engine lock: the federate does not leave meanwhile, nor does another one join on its
        // connection.
        let joined = books.of_conn(conn).is_some_and(|now| now.join == join);
        if joined {
            let traced = configured.config.enabled.then_some(traced);
            taps.configs().insert(join, configured);
            taps.set_trace(conn, traced);
        }
        joined
    })
    .await?;
    let gone = (!applied)
        .then(|| state.traces.files.lock().unwrap_or_else(PoisonError::into_inner).remove(&join))
        .flatten();
    let closed: Vec<_> = replaced.into_iter().chain(gone).collect();
    if !closed.is_empty() {
        let close = move || closed.into_iter().for_each(FileSink::close);
        let _ = tokio::task::spawn_blocking(close).await;
    }
    if !applied {
        return Err(federate_not_found(&federation, FederateHandle(handle)));
    }
    let target = format!("{federation}/{handle}");
    let subject = ActionSubject::session(&book);
    state.record_action("set_trace", &target, caller, subject, Some(json!({ "enabled": config.enabled })));
    Ok(envelope(state.stamp(), config.message(&state.traces.default_directory)))
}

pub(crate) async fn trace_stream(
    State(state): State<Arc<AdminState>>,
    Extension(caller): Extension<Caller>,
    args: Args,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Result<Response, ApiError> {
    let params = Params::parse(query.as_deref())?;
    params.allow(&["since", "max_seconds", "max_records"])?;
    let limits = Limits::from_params(&params)?;
    let since = stream::since(&params, &headers)?;
    let (_, _, book) = connection_of(&state, &args).await?;
    let subscription = state.traces.subscribe(since);
    let select = move |record: &TraceRecord| {
        (record.join == book.join).then(|| serde_json::to_string(&record.json).ok()).flatten()
    };
    Ok(stream::respond(subscription, select, Format::of(&headers), limits, state.stream_end(caller)))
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
    Extension(caller): Extension<Caller>,
    args: Args,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Result<Response, ApiError> {
    let params = Params::parse(query.as_deref())?;
    params.allow(&["class", "kind", "values", "max_seconds", "max_records"])?;
    let limits = Limits::from_params(&params)?;
    let kinds: BTreeSet<String> = params.all("kind").into_iter().map(str::to_owned).collect();
    for kind in &kinds {
        if !["update", "interaction", "directed_interaction", "register", "delete"].contains(&kind.as_str()) {
            return Err(ApiError::invalid_parameter(
                "kind",
                "update, interaction, directed_interaction, register or delete",
            ));
        }
    }
    let values = match params.get("values")? {
        None | Some("true") => true,
        Some("false") => false,
        Some(_) => return Err(ApiError::invalid_parameter("values", "true or false")),
    };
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
        let handles = || if values { record.values.iter().map(|(id, _)| *id).collect() } else { vec![] };
        let (attributes, parameters): (Vec<u32>, Vec<u32>) = match record.kind {
            "update" => (handles(), vec![]),
            "interaction" | "directed_interaction" => (vec![], handles()),
            _ => (vec![], vec![]),
        };
        let digest = taps.digests.get(&service, &record.federation, &attributes, &parameters);
        let message = render::traffic(record, digest.as_deref(), values);
        class_matches(message.class.as_deref().unwrap_or_default(), &classes)
            .then(|| serde_json::to_string(&message).ok())
            .flatten()
    };
    Ok(stream::respond(subscription, select, Format::of(&headers), limits, state.stream_end(caller)))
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

    fn parse(json: &str) -> Result<TraceConfig, serde_json::Error> {
        serde_json::from_str::<v1::TraceConfigRequest>(json).map(TraceConfig::from)
    }

    /// A temporary directory, removed on drop.
    struct Directory(PathBuf);

    impl Directory {
        fn new() -> Directory {
            static COUNTER: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            let unique = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!("microrti-inside-{}-{unique}", std::process::id()));
            std::fs::create_dir_all(&path).unwrap();
            Directory(path)
        }
    }

    impl Drop for Directory {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Nobody else writes in the file of a federate that left: it is written to the end and closed, while
    /// the traces of the others go on.
    #[test]
    fn the_files_of_a_federate_that_left_are_closed() {
        use microrti_proto::callback_request::CallbackRequest as Callback;

        const CAPTURES: usize = 500;
        let directory = Directory::new();
        let (sender, captures) = std::sync::mpsc::sync_channel(super::super::taps::TRACE_QUEUE);
        let taps = Arc::new(super::super::Taps::new(0, Some(sender.clone())));
        let traces = Arc::new(Traces::new(directory.0.clone(), SystemTime::now()));
        let service = EngineService::start(
            microrti_engine::Rti::new(microrti_engine::RtiConfig::default()),
            microrti_fom::FomUrlReader::default(),
            None,
            Arc::new(crate::session_ids::SessionIds::new().unwrap()),
            None,
            None,
        );
        // Two federates, on the connections 1 and 2.
        for conn in [1, 2] {
            let join = conn * 10;
            let config =
                TraceConfig { enabled: true, destination: Destination::File, ..TraceConfig::default() };
            taps.configs().insert(join, Configured { config, unopened: false });
            let family = format!("trace-Lunch-{conn}-");
            let sink = FileSink::start_family(&directory.0, &family, SystemTime::now(), 1 << 20, 10).unwrap();
            traces.files.lock().unwrap().insert(join, sink);
            let filter = TraceFilter { callbacks: true, ..TraceFilter::default() };
            let federation = "Lunch".to_owned();
            taps.set_trace(conn, Some(Traced { join, federation, federate: conn as u32, filter }));
        }
        let capture = |conn: u64| {
            let callback = Callback::FederationSaved(microrti_proto::FederationSaved::default());
            sender
                .try_send(TraceCapture::Callback {
                    join: conn * 10,
                    time: SystemTime::now(),
                    federation: "Lunch".to_owned(),
                    federate: conn as u32,
                    callback: microrti_proto::CallbackRequest { callback_request: Some(callback) },
                    object_class: None,
                })
                .unwrap();
        };
        for _ in 0..CAPTURES {
            capture(1);
            capture(2);
        }
        // It leaves while most of what it did is still to be written.
        taps.forget_federate(1, 10);
        let writer =
            start_writer(Arc::clone(&traces), Arc::clone(&taps), Arc::clone(&service), captures).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        while traces.files.lock().unwrap().contains_key(&10) {
            assert!(std::time::Instant::now() < deadline, "its file stays open");
            std::thread::sleep(Duration::from_millis(5));
        }
        let lines = |conn: u32| {
            let prefix = format!("trace-Lunch-{conn}-");
            let entries = std::fs::read_dir(&directory.0).unwrap().map(|entry| entry.unwrap());
            let mine = entries.filter(|entry| entry.file_name().to_string_lossy().starts_with(&prefix));
            mine.map(|entry| std::fs::read_to_string(entry.path()).unwrap().lines().count()).sum::<usize>()
        };
        assert_eq!(lines(1), CAPTURES, "written to the end");
        assert!(!taps.configs().contains_key(&10));
        // The other goes on.
        assert!(traces.files.lock().unwrap().contains_key(&20));
        capture(2);
        drop(sender);
        taps.close_trace();
        writer.join().unwrap();
        traces.close();
        assert_eq!(lines(2), CAPTURES + 1);
    }

    #[test]
    fn traces_stay_in_their_directory() {
        let base = Directory::new();
        let real = base.0.canonicalize().unwrap();
        let root = base.0.join("traces");
        // Whether or not the directory of the traces exists yet.
        for created in [false, true] {
            if created {
                std::fs::create_dir_all(root.join("there")).unwrap();
            }
            assert_eq!(inside(&root, &root).as_ref(), Some(&root));
            for (asked, expected) in [
                (root.join("there"), real.join("traces").join("there")),
                (root.join("not").join("yet"), real.join("traces").join("not").join("yet")),
                (root.join(".").join("there"), real.join("traces").join("there")),
                // The same place under its real name (the temporary directory is a link on macOS).
                (real.join("traces").join("there"), real.join("traces").join("there")),
            ] {
                assert_eq!(inside(&root, &asked), Some(expected), "{}", asked.display());
            }
            for asked in [
                base.0.clone(),
                base.0.join("traces-2"),
                base.0.join("other"),
                root.join(".."),
                root.join("..").join("traces"),
                root.join("there").join("..").join("..").join("other"),
                root.join("there").join(".."),
                PathBuf::from("/"),
                PathBuf::from("/etc"),
                PathBuf::from(""),
                PathBuf::from("."),
                PathBuf::from("traces"),
            ] {
                assert_eq!(inside(&root, &asked), None, "{}", asked.display());
            }
            assert!(!base.0.join("traces-2").exists() && !base.0.join("other").exists());
            assert_eq!(root.exists(), created, "nothing is created");
        }
        // Relative to the working directory, which a test does not change: nothing here exists.
        let relative = Path::new("no-such-traces");
        let here = std::env::current_dir().unwrap().canonicalize().unwrap();
        assert_eq!(inside(relative, relative), Some(relative.to_owned()));
        assert_eq!(inside(relative, Path::new("no-such-traces/a")), Some(here.join("no-such-traces/a")));
        assert_eq!(inside(relative, Path::new("./no-such-traces/a")), Some(here.join("no-such-traces/a")));
        assert_eq!(inside(relative, &here.join("no-such-traces/a")), Some(here.join("no-such-traces/a")));
        assert_eq!(inside(relative, Path::new("no-such-traces/../no-such-traces")), None);
        assert_eq!(inside(relative, Path::new("a")), None);
        // The settings may say `..`: what they give still comes back.
        let up = Path::new("../no-such-traces");
        assert_eq!(inside(up, up), Some(up.to_owned()));
        assert_eq!(
            inside(up, Path::new("../no-such-traces/a")).as_deref().and_then(Path::file_name).unwrap(),
            "a"
        );
        assert_eq!(inside(up, Path::new("../no-such-traces/../a")), None);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_does_not_lead_traces_out_of_their_directory() {
        use std::os::unix::fs::symlink;

        let base = Directory::new();
        let real = base.0.canonicalize().unwrap();
        let root = base.0.join("traces");
        std::fs::create_dir_all(root.join("there")).unwrap();
        std::fs::create_dir_all(base.0.join("out")).unwrap();
        symlink(base.0.join("out"), root.join("escape")).unwrap();
        symlink("..", root.join("up")).unwrap();
        symlink(base.0.join("nowhere"), root.join("dangling")).unwrap();
        symlink("there", root.join("within")).unwrap();
        for asked in ["escape", "escape/sub", "up", "up/out", "up/new", "dangling", "dangling/sub"] {
            assert_eq!(inside(&root, &root.join(asked)), None, "{asked}");
        }
        assert_eq!(inside(&root, &root.join("within/sub")), Some(real.join("traces/there/sub")));
        // The directory of the settings may itself be a link: the operator chose it.
        let link = base.0.join("link");
        symlink(&root, &link).unwrap();
        assert_eq!(inside(&link, &link.join("sub")), Some(real.join("traces/sub")));
        assert_eq!(inside(&link, &link.join("escape")), None);
        assert!(!base.0.join("nowhere").exists() && !base.0.join("out").join("sub").exists());
    }

    #[test]
    fn trace_configurations_are_checked() {
        let config =
            parse(r#"{"enabled": true, "services": ["UpdateAttributeValues", "group:time_management"]}"#)
                .unwrap();
        let filter = config.filter().unwrap();
        assert!(filter.callbacks, "callbacks by default");
        assert!(filter.groups.contains(&ServiceGroup::TimeManagement));
        let resolved = config.resolved(std::path::Path::new("traces"));
        assert_eq!(resolved.file.unwrap().files_to_keep, Some(10));
        for wrong in [r#"{"services": ["group:nothing"]}"#, r#"{"services": ["update values"]}"#] {
            assert!(parse(wrong).unwrap().filter().is_err(), "{wrong}");
        }
        assert!(parse(r#"{"destination": "printer"}"#).is_err());
        assert!(parse(r#"{"enable": true}"#).is_err());
        // ProtoJSON: the lowerCamelCase names and the numbers of 64 bits as strings are read too.
        let camel =
            parse(r#"{"file": {"filesToKeep": 3, "maxFileSizeMb": "7"}, "destination": "both"}"#).unwrap();
        let file = camel.file.clone().unwrap();
        assert_eq!(
            (file.files_to_keep, file.max_file_size_mb, camel.destination),
            (Some(3), Some(7), Destination::Both)
        );
        let shown = serde_json::to_value(camel.message(std::path::Path::new("traces"))).unwrap();
        assert_eq!(
            shown["file"],
            serde_json::json!({"directory": "traces", "files_to_keep": 3, "max_file_size_mb": "7"})
        );
        assert_eq!(shown["destination"], "both");
        assert_eq!(file_name_part("Lunch Room-2"), "Lunch_Room_2");
    }
}

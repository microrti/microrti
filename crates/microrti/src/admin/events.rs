//! The event log of the server (docs/ADMIN-API.md, 3.2): what happened, numbered, kept in a bounded ring in
//! memory, offered live to the streams, and written as JSON lines to files with rotation when the RID
//! names a directory.
//!
//! Recording never waits: the ring and the live feed take a short lock, and the file is written by a thread
//! of its own behind a bounded queue (a line that does not fit is counted and reported, never waited for).

use std::collections::VecDeque;
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::SystemTime;

use microrti_admin_proto::v1;
use serde::Serialize;
use serde_json::{Map, Value};
use tokio::sync::broadcast;
use tracing::warn;

use super::api::{compact_utc, rfc3339};
use super::stream::{StreamRecord, Subscription};
use crate::text;

/// Records a live stream may fall behind before it loses some.
pub(crate) const LIVE_BUFFER: usize = 1024;

/// Lines waiting for the event file before new ones are dropped.
const FILE_QUEUE: usize = 4096;

/// How serious an event is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Level {
    Info,
    Warn,
    Error,
}

impl Level {
    pub(crate) fn parse(text: &str) -> Option<Level> {
        match text {
            "info" => Some(Level::Info),
            "warn" => Some(Level::Warn),
            "error" => Some(Level::Error),
            _ => None,
        }
    }
}

/// The kinds of event of the contract, with their level.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum EventKind {
    ServerStarted,
    ServerStopping,
    SessionOpened,
    SessionClosed,
    SessionInactive,
    SessionResumed,
    SessionLost,
    ConnectRefused,
    TlsHandshakeFailed,
    ProtocolError,
    OriginRefused,
    FederationCreated,
    FederationDestroyed,
    FederateJoined,
    FederateResigned,
    FederateLost,
    FomUrlRead,
    FomUrlFailed,
    SaveRequested,
    SaveCompleted,
    SaveFailed,
    RestoreRequested,
    RestoreCompleted,
    RestoreFailed,
    ServiceException,
    DiagnosticReport,
    LogFilterChanged,
    AdminAction,
    AccessRefused,
    SyncPointRegistered,
    SyncPointSynchronized,
    TraceLimitReached,
}

impl EventKind {
    /// Every kind, for the filters and the documentation.
    pub(crate) const ALL: [EventKind; 32] = [
        EventKind::ServerStarted,
        EventKind::ServerStopping,
        EventKind::SessionOpened,
        EventKind::SessionClosed,
        EventKind::SessionInactive,
        EventKind::SessionResumed,
        EventKind::SessionLost,
        EventKind::ConnectRefused,
        EventKind::TlsHandshakeFailed,
        EventKind::ProtocolError,
        EventKind::OriginRefused,
        EventKind::FederationCreated,
        EventKind::FederationDestroyed,
        EventKind::FederateJoined,
        EventKind::FederateResigned,
        EventKind::FederateLost,
        EventKind::FomUrlRead,
        EventKind::FomUrlFailed,
        EventKind::SaveRequested,
        EventKind::SaveCompleted,
        EventKind::SaveFailed,
        EventKind::RestoreRequested,
        EventKind::RestoreCompleted,
        EventKind::RestoreFailed,
        EventKind::ServiceException,
        EventKind::DiagnosticReport,
        EventKind::LogFilterChanged,
        EventKind::AdminAction,
        EventKind::AccessRefused,
        EventKind::SyncPointRegistered,
        EventKind::SyncPointSynchronized,
        EventKind::TraceLimitReached,
    ];

    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            EventKind::ServerStarted => "server_started",
            EventKind::ServerStopping => "server_stopping",
            EventKind::SessionOpened => "session_opened",
            EventKind::SessionClosed => "session_closed",
            EventKind::SessionInactive => "session_inactive",
            EventKind::SessionResumed => "session_resumed",
            EventKind::SessionLost => "session_lost",
            EventKind::ConnectRefused => "connect_refused",
            EventKind::TlsHandshakeFailed => "tls_handshake_failed",
            EventKind::ProtocolError => "protocol_error",
            EventKind::OriginRefused => "origin_refused",
            EventKind::FederationCreated => "federation_created",
            EventKind::FederationDestroyed => "federation_destroyed",
            EventKind::FederateJoined => "federate_joined",
            EventKind::FederateResigned => "federate_resigned",
            EventKind::FederateLost => "federate_lost",
            EventKind::FomUrlRead => "fom_url_read",
            EventKind::FomUrlFailed => "fom_url_failed",
            EventKind::SaveRequested => "save_requested",
            EventKind::SaveCompleted => "save_completed",
            EventKind::SaveFailed => "save_failed",
            EventKind::RestoreRequested => "restore_requested",
            EventKind::RestoreCompleted => "restore_completed",
            EventKind::RestoreFailed => "restore_failed",
            EventKind::ServiceException => "service_exception",
            EventKind::DiagnosticReport => "diagnostic_report",
            EventKind::LogFilterChanged => "log_filter_changed",
            EventKind::AdminAction => "admin_action",
            EventKind::AccessRefused => "access_refused",
            EventKind::SyncPointRegistered => "sync_point_registered",
            EventKind::SyncPointSynchronized => "sync_point_synchronized",
            EventKind::TraceLimitReached => "trace_limit_reached",
        }
    }

    /// The level of the contract: warnings for what went wrong, information otherwise.
    pub(crate) const fn level(self) -> Level {
        match self {
            EventKind::SessionInactive
            | EventKind::SessionLost
            | EventKind::ConnectRefused
            | EventKind::TlsHandshakeFailed
            | EventKind::ProtocolError
            | EventKind::OriginRefused
            | EventKind::FederateLost
            | EventKind::FomUrlFailed
            | EventKind::SaveFailed
            | EventKind::RestoreFailed
            | EventKind::ServiceException
            | EventKind::AccessRefused
            | EventKind::TraceLimitReached => Level::Warn,
            _ => Level::Info,
        }
    }

    pub(crate) fn parse(text: &str) -> Option<EventKind> {
        EventKind::ALL.into_iter().find(|kind| kind.as_str() == text)
    }
}

/// A federate as an event names it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FederateRef {
    /// The handle the engine gave it; `None` only when the response of the join could not tell.
    pub(crate) handle: Option<u32>,
    pub(crate) name: String,
}

/// An event before it is numbered.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct EventDraft {
    pub(crate) kind: EventKind,
    pub(crate) message: String,
    pub(crate) host: Option<String>,
    /// The session id in the form of the API: 16 lowercase hexadecimal digits.
    pub(crate) session: Option<String>,
    pub(crate) federation: Option<String>,
    pub(crate) federate: Option<FederateRef>,
    pub(crate) details: Map<String, Value>,
    pub(crate) hint: Option<String>,
    /// The command of `microrti-cli` that helps.
    pub(crate) command: Option<String>,
}

impl EventDraft {
    pub(crate) fn new(kind: EventKind, message: impl Into<String>) -> EventDraft {
        EventDraft {
            kind,
            message: message.into(),
            host: None,
            session: None,
            federation: None,
            federate: None,
            details: Map::new(),
            hint: None,
            command: None,
        }
    }

    pub(crate) fn detail(mut self, name: &str, value: impl Into<Value>) -> EventDraft {
        self.details.insert(name.to_owned(), value.into());
        self
    }

    /// The event as the log keeps it: none of its texts is longer than [`text::LONGEST`], and its lists of
    /// texts have [`LIST`] of them at most. Federates choose names of any length: a long name of a
    /// federation execution or of a federate is cut by [`text::clipped_name`], which keeps it apart from the
    /// others.
    fn bounded(mut self) -> EventDraft {
        text::clip(&mut self.message);
        let texts = [&mut self.host, &mut self.session, &mut self.hint];
        texts.into_iter().flatten().for_each(text::clip);
        if let Some(federation) = &mut self.federation {
            text::clip_name(federation);
        }
        if let Some(federate) = &mut self.federate {
            text::clip_name(&mut federate.name);
        }
        self.details.values_mut().for_each(bound);
        self
    }
}

/// Texts kept of a list, in the details of an event.
const LIST: usize = 64;

fn bound(value: &mut Value) {
    match value {
        Value::String(text) => text::clip(text),
        Value::Array(items) => {
            let more = items.len().saturating_sub(LIST);
            if more > 0 && items.iter().all(Value::is_string) {
                items.truncate(LIST);
                items.push(format!("… and {more} more").into());
            }
            items.iter_mut().for_each(bound);
        }
        Value::Object(fields) => fields.values_mut().for_each(bound),
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
}

/// An event of the log.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct EventRecord {
    pub(crate) seq: u64,
    pub(crate) time: SystemTime,
    pub(crate) level: Level,
    pub(crate) draft: EventDraft,
    /// The details as the schema declares them for the kind, read once from `draft.details`.
    pub(crate) details: v1::EventDetails,
}

impl EventRecord {
    /// The event as the API shows it: the message `Event`.
    pub(crate) fn message(&self) -> v1::Event {
        let draft = &self.draft;
        let level = match self.level {
            Level::Info => v1::event::Level::Info,
            Level::Warn => v1::event::Level::Warn,
            Level::Error => v1::event::Level::Error,
        };
        v1::Event {
            seq: self.seq,
            time: rfc3339(self.time),
            level: level.into(),
            kind: v1::event::Kind::from_str_name(draft.kind.as_str()).map_or(0, Into::into),
            message: draft.message.clone(),
            host: draft.host.clone(),
            session: draft.session.clone(),
            federation: draft.federation.clone(),
            federate: draft
                .federate
                .as_ref()
                .map(|federate| v1::EventFederate { handle: federate.handle, name: federate.name.clone() }),
            details: Some(self.details.clone()),
            hint: draft.hint.clone(),
            command: draft.command.clone(),
        }
    }
}

impl Serialize for EventRecord {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.message().serialize(serializer)
    }
}

/// The details of an event as the message of its kind. The emitters write them as a map whose keys are
/// the fields of that message; a key or a value the message does not take is a bug of the server, caught
/// by the tests (debug builds stop on it) and, in a release build, logged and left out.
pub(crate) fn typed_details(kind: EventKind, details: &Map<String, Value>) -> v1::EventDetails {
    use v1::event_details::Details as D;
    fn read<T: serde::de::DeserializeOwned + Default>(kind: EventKind, details: &Map<String, Value>) -> T {
        match serde_json::from_value(Value::Object(details.clone())) {
            Ok(message) => message,
            Err(error) => {
                debug_assert!(false, "the details of {} do not fit the schema: {error}", kind.as_str());
                warn!(kind = kind.as_str(), %error, "event details that do not fit the schema are left out");
                T::default()
            }
        }
    }
    let details = match kind {
        EventKind::ServerStarted => D::ServerStarted(read(kind, details)),
        EventKind::ServerStopping => D::ServerStopping(read(kind, details)),
        EventKind::SessionOpened => D::SessionOpened(read(kind, details)),
        EventKind::SessionClosed => D::SessionClosed(read(kind, details)),
        EventKind::SessionInactive => D::SessionInactive(read(kind, details)),
        EventKind::SessionResumed => D::SessionResumed(read(kind, details)),
        EventKind::SessionLost => D::SessionLost(read(kind, details)),
        EventKind::ConnectRefused => D::ConnectRefused(read(kind, details)),
        EventKind::TlsHandshakeFailed => D::TlsHandshakeFailed(read(kind, details)),
        EventKind::ProtocolError => D::ProtocolError(read(kind, details)),
        EventKind::OriginRefused => D::OriginRefused(read(kind, details)),
        EventKind::FederationCreated => D::FederationCreated(read(kind, details)),
        EventKind::FederationDestroyed => D::FederationDestroyed(read(kind, details)),
        EventKind::FederateJoined => D::FederateJoined(read(kind, details)),
        EventKind::FederateResigned => D::FederateResigned(read(kind, details)),
        EventKind::FederateLost => D::FederateLost(read(kind, details)),
        EventKind::FomUrlRead => D::FomUrlRead(read(kind, details)),
        EventKind::FomUrlFailed => D::FomUrlFailed(read(kind, details)),
        EventKind::SaveRequested => D::SaveRequested(read(kind, details)),
        EventKind::SaveCompleted => D::SaveCompleted(read(kind, details)),
        EventKind::SaveFailed => D::SaveFailed(read(kind, details)),
        EventKind::RestoreRequested => D::RestoreRequested(read(kind, details)),
        EventKind::RestoreCompleted => D::RestoreCompleted(read(kind, details)),
        EventKind::RestoreFailed => D::RestoreFailed(read(kind, details)),
        EventKind::ServiceException => D::ServiceException(read(kind, details)),
        EventKind::DiagnosticReport => D::DiagnosticReport(read(kind, details)),
        EventKind::LogFilterChanged => D::LogFilterChanged(read(kind, details)),
        EventKind::AdminAction => D::AdminAction(read(kind, details)),
        EventKind::AccessRefused => D::AccessRefused(read(kind, details)),
        EventKind::SyncPointRegistered => D::SyncPointRegistered(read(kind, details)),
        EventKind::SyncPointSynchronized => D::SyncPointSynchronized(read(kind, details)),
        EventKind::TraceLimitReached => D::TraceLimitReached(read(kind, details)),
    };
    v1::EventDetails { details: Some(details) }
}

impl StreamRecord for EventRecord {
    fn seq(&self) -> u64 {
        self.seq
    }

    fn kind(&self) -> &str {
        self.draft.kind.as_str()
    }
}

/// What `GET /v1/events` and its stream may select.
#[derive(Clone, Debug, Default)]
pub(crate) struct EventFilter {
    pub(crate) since: Option<u64>,
    pub(crate) level: Option<Level>,
    pub(crate) kinds: Vec<EventKind>,
    /// The whole name asked for, as events name it: [`text::clipped_name`].
    pub(crate) federation: Option<String>,
    /// The name asked for itself, when events may show it for another one, longer ([`text::is_marked`]).
    pub(crate) federation_shown: Option<String>,
    pub(crate) federate: Option<u32>,
    pub(crate) session: Option<String>,
    pub(crate) host: Option<String>,
}

impl EventFilter {
    pub(crate) fn matches(&self, record: &EventRecord) -> bool {
        let draft = &record.draft;
        self.since.is_none_or(|since| record.seq > since)
            && self.level.is_none_or(|level| record.level >= level)
            && (self.kinds.is_empty() || self.kinds.contains(&draft.kind))
            && (self.federation.is_none()
                || draft.federation.is_some()
                    && (draft.federation == self.federation || draft.federation == self.federation_shown))
            && self
                .federate
                .is_none_or(|handle| draft.federate.as_ref().and_then(|f| f.handle) == Some(handle))
            && self.session.as_ref().is_none_or(|session| draft.session.as_ref() == Some(session))
            && self.host.as_ref().is_none_or(|host| draft.host.as_ref() == Some(host))
    }
}

struct Ring {
    /// In the order of their numbers, not always without gaps: see [`Ring::keep`].
    records: VecDeque<Arc<EventRecord>>,
    capacity: usize,
    next_seq: u64,
    /// How many of the records are `access_refused`.
    refusals: usize,
}

impl Ring {
    /// Keeps a record in place of the oldest one when the ring is full. The `access_refused` events, which
    /// anybody who reaches the API can cause, take a tenth of the ring at most: beyond it, the oldest of
    /// them goes, never another event.
    fn keep(&mut self, record: Arc<EventRecord>) {
        if self.capacity == 0 {
            return;
        }
        let refused = |record: &Arc<EventRecord>| record.draft.kind == EventKind::AccessRefused;
        if refused(&record)
            && self.refusals >= (self.capacity / 10).max(1)
            && let Some(oldest) = self.records.iter().position(refused)
        {
            self.records.remove(oldest);
            self.refusals -= 1;
        }
        if self.records.len() == self.capacity
            && let Some(oldest) = self.records.pop_front()
        {
            self.refusals -= usize::from(refused(&oldest));
        }
        self.refusals += usize::from(refused(&record));
        self.records.push_back(record);
    }
}

/// The event log of one server.
pub(crate) struct EventLog {
    ring: Mutex<Ring>,
    live: broadcast::Sender<Arc<EventRecord>>,
    file: Mutex<Option<FileSink<EventRecord>>>,
}

impl EventLog {
    /// A log that keeps `capacity` events in memory, and writes them to `files` when given.
    pub(crate) fn new(capacity: usize, files: Option<FileSink<EventRecord>>) -> EventLog {
        let (live, _) = broadcast::channel(LIVE_BUFFER);
        EventLog {
            ring: Mutex::new(Ring { records: VecDeque::new(), capacity, next_seq: 1, refusals: 0 }),
            live,
            file: Mutex::new(files),
        }
    }

    fn lock_ring(&self) -> MutexGuard<'_, Ring> {
        self.ring.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Numbers an event, keeps it, hands it to the live streams and to the file. Returns its number.
    pub(crate) fn record(&self, draft: EventDraft) -> u64 {
        let draft = draft.bounded();
        let record = {
            let mut ring = self.lock_ring();
            let seq = ring.next_seq;
            ring.next_seq += 1;
            let details = typed_details(draft.kind, &draft.details);
            let record = Arc::new(EventRecord {
                seq,
                time: SystemTime::now(),
                level: draft.kind.level(),
                draft,
                details,
            });
            ring.keep(Arc::clone(&record));
            // Under the lock: a subscription taken under it neither misses nor repeats a record.
            let _ = self.live.send(Arc::clone(&record));
            record
        };
        if let Some(file) = self.file.lock().unwrap_or_else(PoisonError::into_inner).as_ref() {
            file.write(Arc::clone(&record));
        }
        record.seq
    }

    /// One event, while it is still kept.
    pub(crate) fn get(&self, seq: u64) -> Option<Arc<EventRecord>> {
        let ring = self.lock_ring();
        let index = ring.records.binary_search_by_key(&seq, |record| record.seq).ok()?;
        ring.records.get(index).cloned()
    }

    /// Every event kept, oldest first: a copy taken under the lock, to filter without it.
    pub(crate) fn kept(&self) -> Vec<Arc<EventRecord>> {
        self.lock_ring().records.iter().cloned().collect()
    }

    /// The number the next event will have.
    #[cfg(test)]
    pub(crate) fn next_seq(&self) -> u64 {
        self.lock_ring().next_seq
    }

    /// A live subscription: the kept events after `since` first (and how many after it are no longer
    /// kept), then every new one.
    pub(crate) fn subscribe(&self, since: Option<u64>) -> Subscription<EventRecord> {
        let ring = self.lock_ring();
        let live = self.live.subscribe();
        let Some(since) = since else { return Subscription::new(VecDeque::new(), 0, live) };
        let backlog: VecDeque<Arc<EventRecord>> =
            ring.records.iter().filter(|record| record.seq > since).cloned().collect();
        let recorded = ring.next_seq.saturating_sub(1).saturating_sub(since);
        let missed = recorded.saturating_sub(backlog.len() as u64);
        Subscription::new(backlog, missed, live)
    }

    /// Writes what the file has waiting, then closes it. Later events stay in memory only.
    pub(crate) fn close_file(&self) {
        let file = self.file.lock().unwrap_or_else(PoisonError::into_inner).take();
        if let Some(file) = file {
            file.close();
        }
    }
}

/// Files of JSON lines with rotation ([`Rotation`]), written by a thread of its own behind a bounded queue.
pub(crate) struct FileSink<T> {
    queue: SyncSender<Arc<T>>,
    dropped: Arc<AtomicU64>,
    writer: JoinHandle<()>,
}

impl FileSink<EventRecord> {
    /// The event files: `events-<start time>-<n>.jsonl`.
    pub(crate) fn start(
        directory: &Path,
        started: SystemTime,
        max_file_bytes: u64,
        files_to_keep: usize,
    ) -> Result<FileSink<EventRecord>, String> {
        let writer = Rotation::start(directory, "events-", Some(started), max_file_bytes, files_to_keep)?;
        FileSink::spawn(writer)
    }
}

impl<T: Serialize + Send + Sync + 'static> FileSink<T> {
    fn spawn(mut writer: Rotation) -> Result<FileSink<T>, String> {
        let (queue, lines) = mpsc::sync_channel::<Arc<T>>(FILE_QUEUE);
        let dropped = Arc::new(AtomicU64::new(0));
        let counted = Arc::clone(&dropped);
        let writer = std::thread::Builder::new()
            .name("microrti-files".to_owned())
            .spawn(move || writer.run(&lines, &counted))
            .map_err(|error| format!("cannot start the writer of the files: {error}"))?;
        Ok(FileSink { queue, dropped, writer })
    }

    pub(crate) fn write(&self, record: Arc<T>) {
        match self.queue.try_send(record) {
            Ok(()) => {}
            Err(TrySendError::Full(_)) => {
                self.dropped.fetch_add(1, Ordering::Relaxed);
            }
            Err(TrySendError::Disconnected(_)) => {}
        }
    }

    pub(crate) fn close(self) {
        drop(self.queue);
        let _ = self.writer.join();
    }
}

/// Files of JSON lines, `<family><start time>-<n>.jsonl` or `<family><n>.jsonl` in a directory. A file is
/// closed and the next one started beyond a size; only the newest files of the family are kept.
#[derive(Debug)]
pub(crate) struct Rotation {
    directory: PathBuf,
    /// What every file of the family starts with, `events-` for example.
    family: String,
    /// The start time in the names, with its `-`; empty in a family without.
    start: String,
    max_file_bytes: u64,
    files_to_keep: usize,
    index: u64,
    current: Option<BufWriter<File>>,
    written: u64,
    /// A write failed: said once in the log.
    failed: bool,
    /// Old files went to make room for new ones.
    full: bool,
}

impl Rotation {
    /// Creates the directory when it is missing and the first file. A file that exists is never written
    /// over: the first one takes the next number. With the start time of the server in the names, the files
    /// of former starts are of the family too.
    pub(crate) fn start(
        directory: &Path,
        family: &str,
        started: Option<SystemTime>,
        max_file_bytes: u64,
        files_to_keep: usize,
    ) -> Result<Rotation, String> {
        fs::create_dir_all(directory)
            .map_err(|error| format!("cannot create {}: {error}", directory.display()))?;
        let mut files = Rotation {
            directory: directory.to_owned(),
            family: family.to_owned(),
            start: started.map(|started| format!("{}-", compact_utc(started))).unwrap_or_default(),
            max_file_bytes,
            files_to_keep: files_to_keep.max(1),
            index: 0,
            current: None,
            written: 0,
            failed: false,
            full: false,
        };
        files.index = files.last_index();
        files.open_next().map_err(|error| format!("cannot write in {}: {error}", directory.display()))?;
        Ok(files)
    }

    /// Whether there were as many files as are kept: the oldest ones have gone since.
    pub(crate) fn is_full(&self) -> bool {
        self.full
    }

    fn run<T: Serialize>(&mut self, lines: &Receiver<Arc<T>>, dropped: &AtomicU64) {
        let mut reported = 0;
        while let Ok(record) = lines.recv() {
            self.write(record.as_ref());
            // What else is waiting, then one flush.
            while let Ok(record) = lines.try_recv() {
                self.write(record.as_ref());
            }
            let lost = dropped.load(Ordering::Relaxed);
            if lost > reported {
                warn!(lost, family = %self.family, "lines were not written to the files: the disk was too slow");
                reported = lost;
            }
            self.flush();
        }
        self.flush();
    }

    fn write<T: Serialize>(&mut self, record: &T) {
        if let Ok(json) = serde_json::to_string(record) {
            self.write_line(&json);
        }
    }

    /// Writes a line, without waiting for the disk: [`Self::flush`] does.
    pub(crate) fn write_line(&mut self, json: &str) {
        let line = [json.as_bytes(), b"\n"].concat();
        if self.written > 0 && self.written + line.len() as u64 > self.max_file_bytes {
            self.flush();
            if let Err(error) = self.open_next() {
                self.fail(&error);
            }
        }
        if let Some(file) = &mut self.current {
            match file.write_all(&line) {
                Ok(()) => self.written += line.len() as u64,
                Err(error) => self.fail(&error),
            }
        }
    }

    pub(crate) fn flush(&mut self) {
        if let Some(file) = &mut self.current
            && let Err(error) = file.flush()
        {
            self.fail(&error);
        }
    }

    fn fail(&mut self, error: &std::io::Error) {
        if !self.failed {
            self.failed = true;
            warn!(directory = %self.directory.display(), family = %self.family, %error, "cannot write the files");
        }
    }

    /// Starts the next file and deletes the oldest beyond the number to keep. The file is always a new one:
    /// one that exists, from a server or a trace started in the same second, holds lines of its own, and a
    /// symbolic link leads to a file that is not ours.
    fn open_next(&mut self) -> std::io::Result<()> {
        let mut index = self.index;
        let file = loop {
            index = index.checked_add(1).ok_or_else(|| std::io::Error::other("no file number is left"))?;
            let path = self.directory.join(format!("{}{}{index}.jsonl", self.family, self.start));
            match File::create_new(path) {
                Ok(file) => break file,
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
        };
        self.index = index;
        self.current = Some(BufWriter::new(file));
        self.written = 0;
        self.prune();
        Ok(())
    }

    /// The highest number among the files of the directory that have this start time, 0 without any: the
    /// next file comes after all of them, even when the first ones are deleted already.
    fn last_index(&self) -> u64 {
        let files = self.files();
        files.iter().filter(|file| file.0 == self.start).map(|file| file.1).max().unwrap_or(0)
    }

    /// The files of the family in the directory, oldest first: by start time, then by number.
    fn files(&self) -> Vec<(String, u64, PathBuf)> {
        let Ok(entries) = fs::read_dir(&self.directory) else { return Vec::new() };
        let mut files: Vec<(String, u64, PathBuf)> = entries
            .filter_map(Result::ok)
            .filter_map(|entry| {
                let name = entry.file_name().into_string().ok()?;
                let stem = name.strip_prefix(self.family.as_str())?.strip_suffix(".jsonl")?;
                // What follows the family is a start time and a number, or a number alone: nothing else
                // is of the family, though its name may start the same.
                let start = if self.start.is_empty() { 0 } else { stem.rfind('-')? + 1 };
                let (start, number) = stem.split_at(start);
                Some((start.to_owned(), number.parse().ok()?, entry.path()))
            })
            .collect();
        files.sort();
        files
    }

    fn prune(&mut self) {
        let files = self.files();
        let excess = files.len().saturating_sub(self.files_to_keep);
        self.full |= excess > 0;
        for (_, _, path) in files.into_iter().take(excess) {
            let _ = fs::remove_file(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicU32;

    use super::*;

    fn draft(kind: EventKind, federation: Option<&str>) -> EventDraft {
        let mut draft = EventDraft::new(kind, format!("{} happened", kind.as_str()));
        draft.federation = federation.map(str::to_owned);
        draft
    }

    #[test]
    fn the_texts_of_an_event_and_its_lists_are_bounded() {
        let long = "é".repeat(3 * text::LONGEST);
        let mut draft = draft(EventKind::FomUrlRead, Some(&long))
            .detail("urls", (0..100).map(|n| n.to_string()).collect::<Vec<_>>())
            .detail("report", serde_json::json!({ "findings": [long.clone()], "count": 3 }));
        draft.message.clone_from(&long);
        draft.federate = Some(FederateRef { handle: Some(1), name: long.clone() });
        let bounded = draft.bounded();
        assert!(bounded.message.len() <= text::LONGEST && bounded.message.ends_with('…'));
        // A name cut goes on with the fingerprint of the whole name.
        let fingerprinted = text::clipped_name(&long);
        for name in [bounded.federation.as_ref().unwrap(), &bounded.federate.unwrap().name] {
            assert!(name.len() <= text::LONGEST && name.contains("…#"), "{}", name.len());
            assert_eq!(name, &fingerprinted);
        }
        let urls = bounded.details["urls"].as_array().unwrap();
        assert_eq!(
            (urls.len(), &urls[63], &urls[64]),
            (65, &Value::from("63"), &Value::from("… and 36 more"))
        );
        let finding = bounded.details["report"]["findings"][0].as_str().unwrap();
        assert!(finding.len() <= text::LONGEST, "{}", finding.len());
        assert_eq!(bounded.details["report"]["count"], 3);
        // Handles are no texts: all of them stay.
        let handles = draft_with_handles();
        assert_eq!(handles.bounded().details["unsuccessful"].as_array().unwrap().len(), 100);
    }

    fn draft_with_handles() -> EventDraft {
        draft(EventKind::SyncPointSynchronized, Some("Lunch"))
            .detail("unsuccessful", (0..100).collect::<Vec<u32>>())
    }

    #[test]
    fn events_are_numbered_kept_and_selected() {
        let log = EventLog::new(3, None);
        for index in 0..5 {
            let kind = if index % 2 == 0 { EventKind::FederateJoined } else { EventKind::FederateLost };
            log.record(draft(kind, Some(if index < 3 { "Lunch" } else { "Dinner" })));
        }
        assert_eq!(log.next_seq(), 6);
        assert!(log.get(2).is_none(), "beyond the capacity");
        assert_eq!(log.get(3).unwrap().seq, 3);
        assert!(log.get(6).is_none());
        let select = |filter: &EventFilter| -> Vec<u64> {
            log.kept().iter().filter(|record| filter.matches(record)).map(|record| record.seq).collect()
        };
        assert_eq!(select(&EventFilter::default()), [3, 4, 5]);
        let warnings = EventFilter { level: Some(Level::Warn), ..EventFilter::default() };
        assert_eq!(select(&warnings), [4]);
        let dinner =
            EventFilter { federation: Some("Dinner".to_owned()), since: Some(3), ..EventFilter::default() };
        assert_eq!(select(&dinner), [4, 5]);
        let lost = EventFilter { kinds: vec![EventKind::FederateLost], ..EventFilter::default() };
        assert_eq!(select(&lost), [4]);
        assert_eq!(EventKind::parse("federate_lost"), Some(EventKind::FederateLost));
        assert_eq!(EventKind::FederateLost.level(), Level::Warn);
        let json = serde_json::to_value(&*log.get(5).unwrap()).unwrap();
        assert_eq!(json["kind"], "federate_joined");
        assert_eq!(json["level"], "info");
        assert_eq!(json["seq"], "5", "an integer of 64 bits is a string");
        // Fields without presence are always written; those with presence only when they have a value.
        for field in ["time", "message", "federation", "details"] {
            assert!(json.get(field).is_some(), "{field} in {json}");
        }
        for field in ["host", "session", "federate", "hint", "command"] {
            assert!(json.get(field).is_none(), "no {field} in {json}");
        }
        assert!(json["details"]["federate_joined"].is_object(), "the details of the kind: {json}");
    }

    #[test]
    fn a_subscription_reports_what_is_no_longer_kept() {
        let log = EventLog::new(2, None);
        for _ in 0..5 {
            log.record(draft(EventKind::AdminAction, None));
        }
        let subscription = log.subscribe(Some(1));
        assert_eq!(subscription.missed(), 2, "2 and 3 are no longer kept");
        assert_eq!(subscription.backlog_seqs(), [4, 5]);
        let from_now = log.subscribe(None);
        assert_eq!((from_now.missed(), from_now.backlog_seqs().len()), (0, 0));
        let up_to_date = log.subscribe(Some(5));
        assert_eq!((up_to_date.missed(), up_to_date.backlog_seqs().len()), (0, 0));
        let nothing_kept = EventLog::new(0, None);
        nothing_kept.record(draft(EventKind::AdminAction, None));
        assert_eq!(nothing_kept.subscribe(Some(0)).missed(), 1);
    }

    #[test]
    fn refused_requests_do_not_drive_the_other_events_out() {
        let log = EventLog::new(20, None);
        let refused = |index: u64| {
            draft(EventKind::AccessRefused, None)
                .detail("reason", "unauthenticated")
                .detail("path", format!("/{index}"))
        };
        for _ in 0..10 {
            log.record(draft(EventKind::FederateJoined, Some("Lunch")));
        }
        for index in 0..1000 {
            log.record(refused(index));
        }
        let kept = |kind: EventKind| -> Vec<u64> {
            log.kept().iter().filter(|record| record.draft.kind == kind).map(|record| record.seq).collect()
        };
        assert_eq!(kept(EventKind::FederateJoined), (1..=10).collect::<Vec<_>>());
        assert_eq!(kept(EventKind::AccessRefused), [1009, 1010], "the last ones, a tenth of the log");
        // The numbers have no gap, the events kept do: each is still found under its number.
        assert_eq!(log.get(10).unwrap().seq, 10);
        assert!(log.get(11).is_none());
        assert_eq!(log.get(1010).unwrap().seq, 1010);
        assert_eq!(log.subscribe(Some(5)).missed(), 998, "of 1005 events after 5, 7 are kept");
        // The other events still drive the refusals out, and the count follows.
        for _ in 0..19 {
            log.record(draft(EventKind::FederateLost, Some("Lunch")));
        }
        assert_eq!(kept(EventKind::AccessRefused), [1010]);
        for index in 0..5 {
            log.record(refused(index));
        }
        assert_eq!(kept(EventKind::AccessRefused).len(), 2);
        assert_eq!(kept(EventKind::FederateLost).len(), 18);
        assert_eq!(log.kept().len(), 20);
    }

    /// A directory of the temporary directory, removed on drop.
    struct Directory(PathBuf);

    impl Directory {
        fn new() -> Directory {
            static COUNTER: AtomicU32 = AtomicU32::new(0);
            let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!("microrti-files-{}-{unique}", std::process::id()));
            fs::create_dir_all(&path).unwrap();
            Directory(path)
        }

        fn names(&self) -> Vec<String> {
            let mut names: Vec<String> = fs::read_dir(&self.0)
                .unwrap()
                .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                .collect();
            names.sort();
            names
        }
    }

    impl Drop for Directory {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// The start of the server in the tests of the files: 2026-12-08, 10:15:30.
    fn started() -> SystemTime {
        SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_796_724_930)
    }

    #[test]
    fn the_files_of_the_same_start_go_on_and_none_is_written_over() {
        let directory = Directory::new();
        let write = |files_to_keep: usize| {
            let sink = FileSink::start(&directory.0, started(), 1 << 20, files_to_keep).unwrap();
            let log = EventLog::new(1, Some(sink));
            log.record(draft(EventKind::AdminAction, Some("Lunch")));
            log.close_file();
        };
        let name = |index: u32| format!("events-20261208T101530Z-{index}.jsonl");
        // Each time what a server started in the same second does, or a trace that is set again.
        write(2);
        write(2);
        assert_eq!(directory.names(), [name(1), name(2)]);
        for name in directory.names() {
            assert_eq!(fs::read_to_string(directory.0.join(&name)).unwrap().lines().count(), 1, "{name}");
        }
        // The first files are deleted: their numbers are not taken again, which would make the newest file
        // the oldest, and the next one deleted.
        write(2);
        write(2);
        assert_eq!(directory.names(), [name(3), name(4)]);
        // A number nothing follows is an error.
        fs::write(directory.0.join(format!("events-20261208T101530Z-{}.jsonl", u64::MAX)), "").unwrap();
        assert!(FileSink::start(&directory.0, started(), 1 << 20, 2).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_link_in_the_directory_is_not_followed() {
        use std::os::unix::fs::symlink;

        let (directory, other) = (Directory::new(), Directory::new());
        let (target, dangling) = (other.0.join("precious"), other.0.join("not-there"));
        fs::write(&target, "precious").unwrap();
        // Where the first file would go, and the one it rotates to.
        symlink(&target, directory.0.join("events-20261208T101530Z-1.jsonl")).unwrap();
        let sink = FileSink::start(&directory.0, started(), 600, 10).unwrap();
        symlink(&target, directory.0.join("events-20261208T101530Z-3.jsonl")).unwrap();
        symlink(&dangling, directory.0.join("events-20261208T101530Z-4.jsonl")).unwrap();
        let log = EventLog::new(1, Some(sink));
        for _ in 0..6 {
            log.record(draft(EventKind::AdminAction, Some("Lunch")));
        }
        log.close_file();
        assert_eq!(fs::read_to_string(&target).unwrap(), "precious");
        assert!(!dangling.exists());
        let lines = |index: u32| {
            let path = directory.0.join(format!("events-20261208T101530Z-{index}.jsonl"));
            fs::read_to_string(path).unwrap().lines().count()
        };
        assert!(lines(2) > 0 && lines(5) > 0, "{:?}", directory.names());
    }

    #[test]
    fn event_files_rotate_and_only_the_newest_are_kept() {
        static COUNTER: AtomicU32 = AtomicU32::new(0);
        let directory = std::env::temp_dir().join(format!(
            "microrti-events-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        // An older file of another start, and something that is not an event file.
        fs::create_dir_all(&directory).unwrap();
        fs::write(directory.join("events-20000101T000000Z-1.jsonl"), "old\n").unwrap();
        fs::write(directory.join("notes.txt"), "kept").unwrap();
        let started = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_796_724_930);
        let sink = FileSink::start(&directory, started, 600, 2).unwrap();
        let log = EventLog::new(10, Some(sink));
        for _ in 0..12 {
            log.record(draft(EventKind::AdminAction, Some("Lunch")));
        }
        log.close_file();
        log.record(draft(EventKind::AdminAction, None));
        let mut names: Vec<String> = fs::read_dir(&directory)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        assert_eq!(names.len(), 3, "{names:?}");
        assert_eq!(names[2], "notes.txt");
        assert!(names[..2].iter().all(|name| name.starts_with("events-20261208T101530Z-")), "{names:?}");
        let mut seqs = Vec::new();
        for name in &names[..2] {
            let text = fs::read_to_string(directory.join(name)).unwrap();
            assert!(text.len() <= 600, "{name} holds {} bytes", text.len());
            for line in text.lines() {
                let event: Value = serde_json::from_str(line).unwrap();
                assert_eq!(event["federation"], "Lunch");
                seqs.push(event["seq"].as_str().unwrap().parse::<u64>().unwrap());
            }
        }
        seqs.sort_unstable();
        assert_eq!(seqs.last(), Some(&12), "the newest events are in the files kept");
        assert!(seqs.windows(2).all(|pair| pair[1] == pair[0] + 1), "{seqs:?}");
        let _ = fs::remove_dir_all(&directory);
    }
}

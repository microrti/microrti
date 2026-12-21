//! Streams of records over HTTP (docs/ADMIN-API.md, 2.3): Server-Sent Events by default, JSON lines with
//! `Accept: application/x-ndjson`; from now or from a sequence number still kept; ended by the server after
//! `max_seconds` or `max_records`.
//!
//! A stream never holds a producer back. Each one reads a bounded live feed (`tokio::sync::broadcast`):
//! when its reader is slower than the producers, the feed overwrites what the stream has not taken, and the
//! stream reports how many records it lost as `{"kind": "dropped", "count": "n"}` (the message `Dropped`). The events of the server,
//! and later the traces and the traffic, all go through here. A feed may carry records it does not keep
//! alive ([`Feed`] for `Weak`): those that their producer has let go before a stream takes them are lost to
//! it the same way, so that a reader that stops reading holds back no more octets than the producer keeps.

use std::collections::VecDeque;
use std::convert::Infallible;
use std::sync::{Arc, Weak};
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::http::{HeaderMap, HeaderValue, header};
use axum::response::Response;
use futures_util::FutureExt;
use futures_util::future::BoxFuture;
use serde::Serialize;
use tokio::sync::{broadcast, watch};

use super::api::{ApiError, Params};

/// How often a Server-Sent Events stream without records says it is alive (a comment line), so that
/// proxies keep it open and a reader that left is noticed.
pub(crate) const KEEP_ALIVE: Duration = Duration::from_secs(15);

/// Longest `max_seconds` accepted: a day.
const MAX_SECONDS: f64 = 86_400.0;

/// A record of a stream: it has a number and a kind.
pub(crate) trait StreamRecord: Send + Sync + 'static {
    fn seq(&self) -> u64;
    fn kind(&self) -> &str;
}

/// What a live feed carries for a record: the record itself (`Arc`), or a reference that does not keep it
/// alive (`Weak`), the record being gone when its producer let it go before the stream took it.
pub(crate) trait Feed<T>: Clone + Send + Sync + 'static {
    /// The record, when it is still there.
    fn record(self) -> Option<Arc<T>>;
}

impl<T: Send + Sync + 'static> Feed<T> for Arc<T> {
    fn record(self) -> Option<Arc<T>> {
        Some(self)
    }
}

impl<T: Send + Sync + 'static> Feed<T> for Weak<T> {
    fn record(self) -> Option<Arc<T>> {
        self.upgrade()
    }
}

/// Where a stream reads: the records still kept after its starting point, how many after that point are
/// no longer kept, then the live feed.
pub(crate) struct Subscription<T, L = Arc<T>> {
    backlog: VecDeque<Arc<T>>,
    missed: u64,
    live: broadcast::Receiver<L>,
}

impl<T, L> Subscription<T, L> {
    pub(crate) fn new(backlog: VecDeque<Arc<T>>, missed: u64, live: broadcast::Receiver<L>) -> Self {
        Subscription { backlog, missed, live }
    }

    #[cfg(test)]
    pub(crate) fn missed(&self) -> u64 {
        self.missed
    }
}

#[cfg(test)]
impl<T: StreamRecord, L> Subscription<T, L> {
    pub(crate) fn backlog_seqs(&self) -> Vec<u64> {
        self.backlog.iter().map(|record| record.seq()).collect()
    }
}

/// The two forms of a stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Format {
    /// `text/event-stream`: `id:`, `event:` and `data:` lines.
    Sse,
    /// `application/x-ndjson`: one JSON object per line.
    Ndjson,
}

impl Format {
    /// JSON lines when the request accepts them, Server-Sent Events otherwise.
    pub(crate) fn of(headers: &HeaderMap) -> Format {
        let ndjson = headers
            .get_all(header::ACCEPT)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .flat_map(|value| value.split(','))
            .any(|item| {
                item.split(';')
                    .next()
                    .is_some_and(|mime| mime.trim().eq_ignore_ascii_case("application/x-ndjson"))
            });
        if ndjson { Format::Ndjson } else { Format::Sse }
    }

    const fn content_type(self) -> &'static str {
        match self {
            Format::Sse => "text/event-stream",
            Format::Ndjson => "application/x-ndjson",
        }
    }
}

/// When the server ends a stream.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Limits {
    pub(crate) max_seconds: Option<Duration>,
    pub(crate) max_records: Option<u64>,
}

impl Limits {
    /// `?max_seconds=` (greater than zero, at most a day) and `?max_records=` (at least one).
    pub(crate) fn from_params(params: &Params) -> Result<Limits, ApiError> {
        let max_seconds = match params.seconds("max_seconds")? {
            Some(seconds) if seconds > MAX_SECONDS => {
                return Err(ApiError::invalid_parameter(
                    "max_seconds",
                    format!("at most {MAX_SECONDS} seconds"),
                ));
            }
            seconds => seconds.map(Duration::from_secs_f64),
        };
        let max_records = match params.u64("max_records")? {
            Some(0) => return Err(ApiError::invalid_parameter("max_records", "at least one record")),
            records => records,
        };
        Ok(Limits { max_seconds, max_records })
    }
}

/// The starting point a stream asks for: `?since=`, else the `Last-Event-ID` header of a reconnecting
/// Server-Sent Events client.
pub(crate) fn since(params: &Params, headers: &HeaderMap) -> Result<Option<u64>, ApiError> {
    if let Some(since) = params.u64("since")? {
        return Ok(Some(since));
    }
    match headers.get("last-event-id") {
        None => Ok(None),
        Some(value) => value
            .to_str()
            .ok()
            .and_then(|text| text.trim().parse::<u64>().ok())
            .map(Some)
            .ok_or_else(|| ApiError::invalid_parameter("Last-Event-ID", "not a sequence number")),
    }
}

/// What ends a stream, besides its limits and the departure of its reader.
pub(crate) struct End {
    /// The server stops: turns true, or goes away.
    shutdown: watch::Receiver<bool>,
    /// The reader has no right to it any more.
    other: BoxFuture<'static, ()>,
}

impl End {
    /// The end of the server.
    pub(crate) fn with(shutdown: watch::Receiver<bool>) -> End {
        End { shutdown, other: std::future::pending().boxed() }
    }

    /// Also the end of `other`, at once: what the stream still had to send is not sent.
    pub(crate) fn or_when(self, other: impl Future<Output = ()> + Send + 'static) -> End {
        End { other: other.boxed(), ..self }
    }
}

/// The response of a stream: the records of `subscription` that `select` keeps, as it renders them, in
/// `format`, until a limit, its `end` or the departure of the reader.
pub(crate) fn respond<T: StreamRecord, L: Feed<T>>(
    subscription: Subscription<T, L>,
    select: impl Fn(&T) -> Option<String> + Send + Sync + 'static,
    format: Format,
    limits: Limits,
    end: End,
) -> Response {
    let stream = frames(subscription, select, format, limits, end, KEEP_ALIVE);
    let mut response = Response::new(Body::from_stream(stream));
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(format.content_type()));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    // Proxies that buffer responses would hold the records back.
    headers.insert("x-accel-buffering", HeaderValue::from_static("no"));
    response
}

/// The selection of the records that serialize as they are: those `filter` keeps.
pub(crate) fn serialized<T: StreamRecord + Serialize>(
    filter: impl Fn(&T) -> bool + Send + Sync + 'static,
) -> impl Fn(&T) -> Option<String> + Send + Sync + 'static {
    move |record| filter(record).then(|| serde_json::to_string(record).unwrap_or_else(|_| "{}".to_owned()))
}

struct State<T, F, L> {
    subscription: Subscription<T, L>,
    select: F,
    format: Format,
    deadline: Option<tokio::time::Instant>,
    remaining: Option<u64>,
    end: End,
    keep_alive: Duration,
    finished: bool,
}

/// The frames of a stream, as bytes to send.
pub(crate) fn frames<T: StreamRecord, L: Feed<T>>(
    subscription: Subscription<T, L>,
    select: impl Fn(&T) -> Option<String> + Send + Sync + 'static,
    format: Format,
    limits: Limits,
    end: End,
    keep_alive: Duration,
) -> impl futures_util::Stream<Item = Result<Bytes, Infallible>> + Send + 'static {
    let state = State {
        subscription,
        select,
        format,
        deadline: limits.max_seconds.map(|limit| tokio::time::Instant::now() + limit),
        remaining: limits.max_records,
        end,
        keep_alive,
        finished: false,
    };
    futures_util::stream::unfold(state, |mut state| async move {
        let frame = next_frame(&mut state).await?;
        Some((Ok(Bytes::from(frame)), state))
    })
}

async fn next_frame<T: StreamRecord, F: Fn(&T) -> Option<String>, L: Feed<T>>(
    state: &mut State<T, F, L>,
) -> Option<String> {
    loop {
        if state.finished || (&mut state.end.other).now_or_never().is_some() {
            state.finished = true;
            return None;
        }
        if state.subscription.missed > 0 {
            let count = std::mem::take(&mut state.subscription.missed);
            return Some(dropped_frame(state.format, count));
        }
        if let Some(record) = state.subscription.backlog.pop_front() {
            if let Some(json) = (state.select)(&record) {
                return Some(record_frame(state, &record, &json));
            }
            continue;
        }
        if *state.end.shutdown.borrow() {
            state.finished = true;
            return None;
        }
        let keep_alive = state.format == Format::Sse;
        let deadline = state.deadline;
        let woke = {
            let State { subscription, end, keep_alive: period, .. } = &mut *state;
            tokio::select! {
                biased;
                // The server is stopping, or is gone.
                _ = end.shutdown.changed() => Woke::End,
                () = &mut end.other => Woke::End,
                () = sleep_until(deadline) => Woke::End,
                received = subscription.live.recv() => match received {
                    // Gone: its producer let it go before the stream took it.
                    Ok(record) => record.record().map_or(Woke::Lost(1), Woke::Record),
                    Err(broadcast::error::RecvError::Lagged(count)) => Woke::Lost(count),
                    Err(broadcast::error::RecvError::Closed) => Woke::End,
                },
                () = tokio::time::sleep(*period), if keep_alive => Woke::Quiet,
            }
        };
        match woke {
            Woke::End => {
                state.finished = true;
                return None;
            }
            Woke::Record(record) => {
                if let Some(json) = (state.select)(&record) {
                    return Some(record_frame(state, &record, &json));
                }
            }
            Woke::Lost(count) => {
                state.subscription.missed += count;
                // Count the losses that follow at once (records gone one after the other), so that one
                // `dropped` tells them all; the first record still there comes next.
                loop {
                    match state.subscription.live.try_recv() {
                        Ok(item) => match item.record() {
                            Some(record) => {
                                state.subscription.backlog.push_front(record);
                                break;
                            }
                            None => state.subscription.missed += 1,
                        },
                        Err(broadcast::error::TryRecvError::Lagged(count)) => {
                            state.subscription.missed += count
                        }
                        Err(_) => break,
                    }
                }
            }
            Woke::Quiet => return Some(": keep-alive\n\n".to_owned()),
        }
    }
}

/// What a stream waiting for its next record woke up for.
enum Woke<T> {
    End,
    Record(Arc<T>),
    Lost(u64),
    Quiet,
}

async fn sleep_until(deadline: Option<tokio::time::Instant>) {
    match deadline {
        Some(deadline) => tokio::time::sleep_until(deadline).await,
        None => std::future::pending().await,
    }
}

fn record_frame<T: StreamRecord, F, L>(state: &mut State<T, F, L>, record: &T, json: &str) -> String {
    if let Some(remaining) = &mut state.remaining {
        *remaining = remaining.saturating_sub(1);
        if *remaining == 0 {
            state.finished = true;
        }
    }
    match state.format {
        Format::Sse => format!("id: {}\nevent: {}\ndata: {json}\n\n", record.seq(), record.kind()),
        Format::Ndjson => format!("{json}\n"),
    }
}

/// The record of the records a slow reader lost: the message `Dropped`, its count of 64 bits a string.
fn dropped_frame(format: Format, count: u64) -> String {
    let json =
        serde_json::to_string(&microrti_admin_proto::v1::Dropped { kind: "dropped".to_owned(), count })
            .unwrap_or_default();
    match format {
        Format::Sse => format!("event: dropped\ndata: {json}\n\n"),
        Format::Ndjson => format!("{json}\n"),
    }
}

#[cfg(test)]
mod tests {
    use futures_util::StreamExt;

    use super::*;

    #[derive(Debug, Serialize)]
    struct Numbered {
        seq: u64,
        kind: &'static str,
    }

    impl StreamRecord for Numbered {
        fn seq(&self) -> u64 {
            self.seq
        }
        fn kind(&self) -> &str {
            self.kind
        }
    }

    fn record(seq: u64) -> Arc<Numbered> {
        Arc::new(Numbered { seq, kind: if seq.is_multiple_of(2) { "even" } else { "odd" } })
    }

    async fn collect(
        subscription: Subscription<Numbered>,
        filter: impl Fn(&Numbered) -> bool + Send + Sync + 'static,
        format: Format,
        limits: Limits,
        shutdown: watch::Receiver<bool>,
    ) -> String {
        let end = End::with(shutdown);
        let stream = frames(subscription, serialized(filter), format, limits, end, Duration::from_millis(20));
        let chunks: Vec<Result<Bytes, Infallible>> = stream.collect().await;
        chunks.into_iter().map(|chunk| String::from_utf8(chunk.unwrap().to_vec()).unwrap()).collect()
    }

    #[tokio::test]
    async fn a_slow_reader_loses_records_and_is_told_how_many() {
        let (sender, receiver) = broadcast::channel(4);
        let (_stop, shutdown) = watch::channel(false);
        // Ten records arrive before the reader takes any: six are overwritten.
        for seq in 1..=10 {
            sender.send(record(seq)).unwrap();
        }
        let subscription = Subscription::new(VecDeque::new(), 0, receiver);
        let limits = Limits { max_records: Some(4), ..Limits::default() };
        let text = collect(subscription, |_| true, Format::Ndjson, limits, shutdown).await;
        let lines: Vec<&str> = text.lines().collect();
        // The message `Dropped`: its count, 64 bits wide, is a string of decimal digits.
        assert_eq!(lines[0], r#"{"kind":"dropped","count":"6"}"#);
        let seqs: Vec<u64> = lines[1..]
            .iter()
            .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap()["seq"].as_u64().unwrap())
            .collect();
        assert_eq!(seqs, [7, 8, 9, 10], "every record is either delivered or counted");
    }

    #[tokio::test]
    async fn backlog_filter_and_server_sent_events() {
        let (sender, receiver) = broadcast::channel(8);
        let (_stop, shutdown) = watch::channel(false);
        let backlog: VecDeque<_> = [record(3), record(4)].into_iter().collect();
        let subscription = Subscription::new(backlog, 2, receiver);
        sender.send(record(5)).unwrap();
        sender.send(record(6)).unwrap();
        let limits = Limits { max_records: Some(2), ..Limits::default() };
        let text = collect(subscription, |record| record.kind == "even", Format::Sse, limits, shutdown).await;
        assert_eq!(
            text,
            "event: dropped\ndata: {\"kind\":\"dropped\",\"count\":\"2\"}\n\n\
             id: 4\nevent: even\ndata: {\"seq\":4,\"kind\":\"even\"}\n\n\
             id: 6\nevent: even\ndata: {\"seq\":6,\"kind\":\"even\"}\n\n"
        );
    }

    #[tokio::test]
    async fn streams_end_at_their_time_limit_or_with_the_server() {
        let (_sender, receiver) = broadcast::channel::<Arc<Numbered>>(8);
        let (_stop, shutdown) = watch::channel(false);
        let limits = Limits { max_seconds: Some(Duration::from_millis(70)), ..Limits::default() };
        let started = tokio::time::Instant::now();
        let text =
            collect(Subscription::new(VecDeque::new(), 0, receiver), |_| true, Format::Sse, limits, shutdown)
                .await;
        assert!(started.elapsed() >= Duration::from_millis(70));
        assert!(text.contains(": keep-alive\n\n"), "a quiet stream says it is alive: {text:?}");
        assert!(!text.contains("data:"));

        let (_sender, receiver) = broadcast::channel::<Arc<Numbered>>(8);
        let (stop, shutdown) = watch::channel(false);
        let reading = tokio::spawn(collect(
            Subscription::new(VecDeque::new(), 0, receiver),
            |_| true,
            Format::Ndjson,
            Limits::default(),
            shutdown,
        ));
        stop.send_replace(true);
        assert_eq!(reading.await.unwrap(), "", "the stream ends with the server");
    }

    #[tokio::test]
    async fn a_stream_ends_at_once_when_its_reader_has_no_right_to_it_any_more() {
        let (sender, receiver) = broadcast::channel(8);
        let (_stop, shutdown) = watch::channel(false);
        let (withdraw, withdrawn) = tokio::sync::oneshot::channel::<()>();
        let end = End::with(shutdown).or_when(async { _ = withdrawn.await });
        let backlog: VecDeque<_> = [record(1), record(2), record(3)].into_iter().collect();
        let subscription = Subscription::new(backlog, 0, receiver);
        let stream =
            frames(subscription, serialized(|_| true), Format::Ndjson, Limits::default(), end, KEEP_ALIVE);
        let mut stream = std::pin::pin!(stream);
        assert!(stream.next().await.is_some());
        // What it had still to send is not sent.
        sender.send(record(4)).unwrap();
        withdraw.send(()).unwrap();
        assert!(stream.next().await.is_none());
    }

    #[test]
    fn formats_and_limits_come_from_the_request() {
        let mut headers = HeaderMap::new();
        assert_eq!(Format::of(&headers), Format::Sse);
        headers.insert(header::ACCEPT, HeaderValue::from_static("text/plain, application/x-ndjson;q=0.9"));
        assert_eq!(Format::of(&headers), Format::Ndjson);
        let params = Params::parse(Some("max_seconds=1.5&max_records=3&since=9")).unwrap();
        let limits = Limits::from_params(&params).unwrap();
        assert_eq!(limits, Limits { max_seconds: Some(Duration::from_millis(1500)), max_records: Some(3) });
        assert_eq!(since(&params, &HeaderMap::new()).unwrap(), Some(9));
        let mut reconnect = HeaderMap::new();
        reconnect.insert("last-event-id", HeaderValue::from_static("12"));
        assert_eq!(since(&Params::default(), &reconnect).unwrap(), Some(12));
        reconnect.insert("last-event-id", HeaderValue::from_static("x"));
        assert!(since(&Params::default(), &reconnect).is_err());
        for wrong in ["max_records=0", "max_seconds=0", "max_seconds=100000", "max_records=x"] {
            assert!(Limits::from_params(&Params::parse(Some(wrong)).unwrap()).is_err(), "{wrong}");
        }
    }
}

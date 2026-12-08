//! Streams of the API (events, traffic, trace) and polled resources (time, performance), bounded by
//! time, by count, or by a signal.
//!
//! A stream is Server-Sent Events (`id: <seq>`, `event: <kind>`, `data: <json>`) or, when asked for,
//! one JSON object per line with `seq` and `kind`. Both are read into the same records: a JSON object
//! with `seq` and `kind`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use super::failure::Failure;
use super::json::Node;

/// How often a wait looks at the stop flag.
const TICK: Duration = Duration::from_millis(50);

/// The form of a stream on the wire.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StreamFormat {
    /// `text/event-stream`.
    ServerSentEvents,
    /// `application/x-ndjson`: one JSON object per line.
    JsonLines,
}

/// Turns the lines of a stream into records.
#[derive(Debug)]
pub struct StreamParser {
    format: StreamFormat,
    id: Option<String>,
    event: Option<String>,
    data: Vec<String>,
}

impl StreamParser {
    /// A parser for `format`.
    pub fn new(format: StreamFormat) -> StreamParser {
        StreamParser { format, id: None, event: None, data: Vec::new() }
    }

    /// Takes one line, without its end of line; answers with a record when the line completes one.
    pub fn line(&mut self, line: &str) -> Result<Option<Node>, String> {
        match self.format {
            StreamFormat::JsonLines => {
                if line.trim().is_empty() {
                    return Ok(None);
                }
                let record = Node::parse(line)
                    .map_err(|error| format!("a line of the stream is not JSON: {error}"))?;
                if record.as_object().is_none() {
                    return Err("a line of the stream is not a JSON object".into());
                }
                Ok(Some(record))
            }
            StreamFormat::ServerSentEvents => self.event_line(line),
        }
    }

    fn event_line(&mut self, line: &str) -> Result<Option<Node>, String> {
        if line.is_empty() {
            return self.dispatch();
        }
        if line.starts_with(':') {
            // A comment, often a keep-alive.
            return Ok(None);
        }
        let (field, value) = line.split_once(':').unwrap_or((line, ""));
        let value = value.strip_prefix(' ').unwrap_or(value);
        match field {
            "id" => self.id = Some(value.to_owned()),
            "event" => self.event = Some(value.to_owned()),
            "data" => self.data.push(value.to_owned()),
            _ => {}
        }
        Ok(None)
    }

    /// The record of the event read so far, at the blank line that ends it.
    fn dispatch(&mut self) -> Result<Option<Node>, String> {
        let (id, event, data) = (self.id.take(), self.event.take(), std::mem::take(&mut self.data));
        if data.is_empty() {
            return Ok(None);
        }
        let mut record = Node::parse(&data.join("\n"))
            .map_err(|error| format!("an event of the stream is not JSON: {error}"))?;
        if record.as_object().is_none() {
            return Err("an event of the stream is not a JSON object".into());
        }
        if let Some(event) = event
            && record.get("kind").is_none()
        {
            record.set_front("kind", Node::from(event.as_str()));
        }
        if let Some(id) = id
            && record.get("seq").is_none()
        {
            let seq = id.parse::<u64>().map(Node::from).unwrap_or_else(|_| Node::from(id.as_str()));
            record.set_front("seq", seq);
        }
        Ok(Some(record))
    }
}

/// What the reader of a stream hands over.
#[derive(Debug)]
pub enum Record {
    /// One record.
    Item(Node),
    /// The server ended the stream.
    End,
    /// The stream broke, or sent something that is not a record.
    Failed(Failure),
}

/// An open stream, read on a thread of its own.
pub struct Stream {
    records: Receiver<Record>,
}

impl Stream {
    /// A stream whose records come from `records`.
    pub fn new(records: Receiver<Record>) -> Stream {
        Stream { records }
    }

    /// The next record, waiting for at most `wait`; `None` when none came in that time.
    pub fn next(&self, wait: Duration) -> Option<Record> {
        match self.records.recv_timeout(wait) {
            Ok(record) => Some(record),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => Some(Record::End),
        }
    }
}

/// The bounds of a stream or of a polled resource.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Bounds {
    /// End after this long.
    pub seconds: Option<Duration>,
    /// End after this many records (or polls).
    pub count: Option<u64>,
}

/// Why a stream ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    /// `--count` records were printed.
    Count,
    /// `--seconds` passed.
    Time,
    /// The server ended the stream.
    Server,
    /// A signal (Ctrl-C, SIGTERM, SIGHUP) asked to stop.
    Signal,
    /// Nobody reads the output any more.
    OutputClosed,
}

/// What became of one record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flow {
    /// It was printed: it counts towards `--count`.
    Counted,
    /// It was not one of the records `--count` counts (a report of dropped records).
    Skipped,
    /// The output is closed: stop.
    OutputClosed,
}

/// Reads `stream` until a bound, the end of the stream or `stop`; gives every record to `each`.
pub fn follow(
    stream: &Stream,
    bounds: Bounds,
    stop: &AtomicBool,
    mut each: impl FnMut(&Node) -> Result<Flow, Failure>,
) -> Result<End, Failure> {
    // A bound too far away to be a point in time is no bound.
    let deadline = bounds.seconds.and_then(|seconds| Instant::now().checked_add(seconds));
    let mut counted = 0u64;
    loop {
        if bounds.count.is_some_and(|count| counted >= count) {
            return Ok(End::Count);
        }
        if stop.load(Ordering::SeqCst) {
            return Ok(End::Signal);
        }
        let mut wait = TICK;
        if let Some(deadline) = deadline {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(End::Time);
            }
            wait = wait.min(left);
        }
        match stream.next(wait) {
            None => {}
            Some(Record::End) => return Ok(End::Server),
            Some(Record::Failed(failure)) => return Err(failure),
            Some(Record::Item(record)) => match each(&record)? {
                Flow::Counted => counted += 1,
                Flow::Skipped => {}
                Flow::OutputClosed => return Ok(End::OutputClosed),
            },
        }
    }
}

/// Calls `each` at once, then every `interval`, until a bound or `stop`.
pub fn poll(
    interval: Duration,
    bounds: Bounds,
    stop: &AtomicBool,
    mut each: impl FnMut() -> Result<Flow, Failure>,
) -> Result<End, Failure> {
    let start = Instant::now();
    let deadline = bounds.seconds.and_then(|seconds| start.checked_add(seconds));
    let mut counted = 0u64;
    // `None` once the next poll is too far away to be a point in time.
    let mut next = Some(start);
    loop {
        if bounds.count.is_some_and(|count| counted >= count) {
            return Ok(End::Count);
        }
        if stop.load(Ordering::SeqCst) {
            return Ok(End::Signal);
        }
        let now = Instant::now();
        if deadline.is_some_and(|deadline| now >= deadline) {
            return Ok(End::Time);
        }
        if let Some(due) = next
            && now >= due
        {
            match each()? {
                Flow::Counted => counted += 1,
                Flow::Skipped => {}
                Flow::OutputClosed => return Ok(End::OutputClosed),
            }
            next = due.checked_add(interval);
            continue;
        }
        let mut wait = next.map_or(TICK, |due| TICK.min(due.saturating_duration_since(now)));
        if let Some(deadline) = deadline {
            wait = wait.min(deadline.saturating_duration_since(now));
        }
        std::thread::sleep(wait);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use super::*;

    #[test]
    fn json_lines_are_records() {
        let mut parser = StreamParser::new(StreamFormat::JsonLines);
        assert_eq!(parser.line(""), Ok(None));
        let record = parser.line(r#"{"seq":1,"kind":"update"}"#).unwrap().unwrap();
        assert_eq!(record.field("kind").as_str(), Some("update"));
        assert!(parser.line("not json").is_err());
        assert!(parser.line("[1]").is_err());
    }

    #[test]
    fn server_sent_events_become_records_with_seq_and_kind() {
        let mut parser = StreamParser::new(StreamFormat::ServerSentEvents);
        for line in
            [": keep-alive", "id: 7", "event: federate_joined", "data: {\"level\":", "data: \"info\"}"]
        {
            assert_eq!(parser.line(line), Ok(None), "{line}");
        }
        let record = parser.line("").unwrap().unwrap();
        assert_eq!(record.to_json(), r#"{"seq":7,"kind":"federate_joined","level":"info"}"#);
        // A record that names its own seq and kind keeps them.
        for line in ["id: 8", "event: dropped", r#"data:{"kind":"dropped","count":3}"#] {
            parser.line(line).unwrap();
        }
        assert_eq!(parser.line("").unwrap().unwrap().to_json(), r#"{"seq":8,"kind":"dropped","count":3}"#);
        // Blank lines without data are no events.
        assert_eq!(parser.line(""), Ok(None));
    }

    fn stream_of(records: Vec<Record>, keep_open: bool) -> (Stream, Option<mpsc::Sender<Record>>) {
        let (sender, receiver) = mpsc::channel();
        for record in records {
            sender.send(record).unwrap();
        }
        (Stream::new(receiver), keep_open.then_some(sender))
    }

    fn item(seq: u64) -> Record {
        Record::Item(Node::Object(vec![("seq".into(), Node::from(seq))]))
    }

    #[test]
    fn follow_stops_at_the_count_at_the_end_or_at_the_deadline() {
        let stop = AtomicBool::new(false);
        let (stream, _open) = stream_of(vec![item(1), item(2), item(3)], true);
        let mut seen = Vec::new();
        let bounds = Bounds { seconds: None, count: Some(2) };
        let end = follow(&stream, bounds, &stop, |record| {
            seen.push(record.field("seq").as_u64().unwrap());
            Ok(Flow::Counted)
        });
        assert_eq!((end, seen), (Ok(End::Count), vec![1, 2]));

        let (stream, _) = stream_of(vec![item(1), Record::End], false);
        assert_eq!(follow(&stream, Bounds::default(), &stop, |_| Ok(Flow::Counted)), Ok(End::Server));

        let (stream, _open) = stream_of(vec![], true);
        let started = Instant::now();
        let bounds = Bounds { seconds: Some(Duration::from_millis(100)), count: None };
        assert_eq!(follow(&stream, bounds, &stop, |_| Ok(Flow::Counted)), Ok(End::Time));
        assert!(started.elapsed() >= Duration::from_millis(100));
    }

    #[test]
    fn follow_does_not_count_skipped_records_and_stops_on_the_flag() {
        let stop = AtomicBool::new(false);
        let (stream, _open) = stream_of(vec![item(1), item(2), item(3)], true);
        let bounds = Bounds { seconds: None, count: Some(2) };
        let mut calls = 0;
        let end = follow(&stream, bounds, &stop, |record| {
            calls += 1;
            Ok(if record.field("seq").as_u64() == Some(1) { Flow::Skipped } else { Flow::Counted })
        });
        assert_eq!((end, calls), (Ok(End::Count), 3));

        stop.store(true, Ordering::SeqCst);
        let (stream, _open) = stream_of(vec![item(1)], true);
        assert_eq!(follow(&stream, Bounds::default(), &stop, |_| Ok(Flow::Counted)), Ok(End::Signal));
    }

    #[test]
    fn a_broken_stream_is_a_failure() {
        let stop = AtomicBool::new(false);
        let (stream, _) = stream_of(vec![Record::Failed(Failure::unreachable("broken"))], false);
        let failure = follow(&stream, Bounds::default(), &stop, |_| Ok(Flow::Counted)).unwrap_err();
        assert_eq!(failure.message, "broken");
    }

    #[test]
    fn poll_calls_at_once_and_then_every_interval() {
        let stop = AtomicBool::new(false);
        let started = Instant::now();
        let mut calls = 0;
        let bounds = Bounds { seconds: None, count: Some(3) };
        let end = poll(Duration::from_millis(30), bounds, &stop, || {
            calls += 1;
            Ok(Flow::Counted)
        });
        assert_eq!((end, calls), (Ok(End::Count), 3));
        assert!(started.elapsed() >= Duration::from_millis(60));
    }

    #[test]
    fn bounds_too_far_away_are_no_bounds_and_no_panic() {
        let stop = AtomicBool::new(true);
        let far = Bounds { seconds: Some(Duration::MAX), count: None };
        let (stream, _open) = stream_of(vec![], true);
        assert_eq!(follow(&stream, far, &stop, |_| Ok(Flow::Counted)), Ok(End::Signal));
        let mut calls = 0;
        let end = poll(
            Duration::MAX,
            Bounds { seconds: Some(Duration::MAX), count: Some(1) },
            &AtomicBool::new(false),
            || {
                calls += 1;
                Ok(Flow::Counted)
            },
        );
        assert_eq!((end, calls), (Ok(End::Count), 1));
        assert_eq!(poll(Duration::MAX, far, &stop, || Ok(Flow::Counted)), Ok(End::Signal));
    }
}

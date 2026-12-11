//! The requests the API refuses, in the event log (`access_refused`, docs/ADMIN-API.md, 3.2): no valid
//! token, too low a role, the origin of a browser page or a host that is not allowed, a ticket of the
//! administration page that has been used.
//!
//! The first refusal is an event at once; then the refusals of the same address for the same reason are
//! one event every [`INTERVAL`] at most, which counts them. Addresses beyond [`TRACKED`] share one entry
//! per reason. Neither the memory nor the events a flood of requests costs thus depend on the number of
//! its requests or of its addresses: at most one event per entry and [`INTERVAL`], twenty-one in all, which
//! is some 15 MB a day in the event files, so that the other events stay in them. The event log
//! also keeps a share of its own in memory for these events ([`EventLog`]). What the caller presented as
//! a token is never recorded.

use std::collections::BTreeMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use axum::extract::Request;
use axum::http::header;
use tokio::sync::watch;

use super::api::ApiError;
use super::events::{EventDraft, EventKind, EventLog};

/// One event per address and reason in this time; the other refusals are counted.
const INTERVAL: Duration = Duration::from_secs(60);

/// How often the refusals counted are looked at, for the events that are due.
const SWEEP: Duration = Duration::from_secs(1);

/// A ticket of the administration page presented again: a reason that is no error code, since the caller gets
/// the same as for any ticket that is not valid.
pub(crate) const TICKET_REUSED: &str = "ticket_reused";

/// Addresses and reasons followed on their own. With an entry for the other addresses for each of the five
/// reasons, this bounds the events of one [`INTERVAL`].
const TRACKED: usize = 16;

/// Characters kept of a text the caller gave.
const MAX_TEXT: usize = 128;

/// A refused request.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Refusal {
    /// The name of the reason in the schema: [`TICKET_REUSED`], or the code of the error.
    reason: &'static str,
    method: String,
    path: String,
    origin: Option<String>,
    asked_host: Option<String>,
}

impl Refusal {
    /// What to record of a request refused with `error`, which asked for `asked_host`.
    pub(crate) fn new(error: &ApiError, request: &Request, asked_host: Option<&str>) -> Refusal {
        let origin = request.headers().get(header::ORIGIN);
        Refusal {
            reason: error.code,
            method: clipped(request.method().as_str()),
            path: clipped(request.uri().path()),
            origin: origin
                .filter(|_| error.code == "origin_not_allowed")
                .map(|origin| clipped(&String::from_utf8_lossy(origin.as_bytes()))),
            asked_host: asked_host.filter(|_| error.code == "host_not_allowed").map(clipped),
        }
    }

    /// What to record of a request that its operation refused.
    pub(crate) fn of(reason: &'static str, method: &str, path: &str) -> Refusal {
        let (method, path) = (clipped(method), clipped(path));
        Refusal { reason, method, path, origin: None, asked_host: None }
    }
}

/// At most [`MAX_TEXT`] characters of a text, without control characters.
fn clipped(text: &str) -> String {
    text.chars().take(MAX_TEXT).map(|c| if c.is_control() { '\u{fffd}' } else { c }).collect()
}

/// The refusals of one server.
pub(crate) struct Refusals {
    events: Arc<EventLog>,
    table: Mutex<Table>,
}

impl Refusals {
    pub(crate) fn new(events: Arc<EventLog>) -> Refusals {
        Refusals { events, table: Mutex::new(Table::default()) }
    }

    /// A request of `address` was refused.
    pub(crate) fn note(&self, address: IpAddr, refusal: Refusal) {
        let due = self.table().note(address, refusal, Instant::now());
        self.record(due);
    }

    /// Records the refusals counted whose time has come.
    fn sweep(&self) {
        let due = self.table().sweep(Instant::now());
        self.record(due);
    }

    /// Records the refusals counted, when the server stops.
    pub(crate) fn flush(&self) {
        let due = self.table().drain();
        self.record(due);
    }

    fn table(&self) -> MutexGuard<'_, Table> {
        self.table.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn record(&self, due: Vec<Due>) {
        for due in due {
            self.events.record(due.draft());
        }
    }
}

/// Runs [`Refusals::sweep`] until the server stops.
pub(crate) async fn sweeper(refusals: Arc<Refusals>, mut shutdown: watch::Receiver<bool>) {
    let mut ticks = tokio::time::interval(SWEEP);
    loop {
        tokio::select! {
            _ = shutdown.changed() => return,
            _ = ticks.tick() => refusals.sweep(),
        }
    }
}

/// An address (`None` for those beyond [`TRACKED`]) and a reason.
type Key = (Option<IpAddr>, &'static str);

/// The refusals of a [`Key`] since its last event.
struct Counted {
    since: Instant,
    count: u64,
    last: Option<Refusal>,
}

/// An event to record.
#[derive(Debug, PartialEq)]
struct Due {
    address: Option<IpAddr>,
    refusal: Refusal,
    count: u64,
}

impl Due {
    fn draft(self) -> EventDraft {
        let Refusal { reason, method, path, origin, asked_host } = self.refusal;
        let message = match self.count {
            1 if reason == TICKET_REUSED => {
                "a ticket of the administration page was presented again: the access it gave is withdrawn"
                    .into()
            }
            count if reason == TICKET_REUSED => format!(
                "tickets of the administration page were presented again {count} times: the access they gave \
                 is withdrawn"
            ),
            1 => format!("request refused ({reason}): {method} {path}"),
            count => format!("{count} requests refused ({reason}), the last one {method} {path}"),
        };
        let mut draft = EventDraft::new(EventKind::AccessRefused, message)
            .detail("reason", reason)
            .detail("method", method)
            .detail("path", path)
            .detail("count", self.count);
        if let Some(origin) = origin {
            draft = draft.detail("origin", origin);
        }
        if let Some(asked_host) = asked_host {
            draft = draft.detail("asked_host", asked_host);
        }
        draft.host = self.address.map(|address| address.to_string());
        draft
    }
}

#[derive(Default)]
struct Table {
    entries: BTreeMap<Key, Counted>,
}

impl Table {
    /// Counts a refusal; returns the events that are due, that of this refusal included when it is the
    /// first of its key.
    fn note(&mut self, address: IpAddr, refusal: Refusal, now: Instant) -> Vec<Due> {
        let mut due = self.sweep(now);
        let mut key: Key = (Some(address), refusal.reason);
        if self.entries.len() >= TRACKED && !self.entries.contains_key(&key) {
            key.0 = None;
        }
        match self.entries.get_mut(&key) {
            Some(counted) => {
                counted.count += 1;
                counted.last = Some(refusal);
            }
            None => {
                self.entries.insert(key, Counted { since: now, count: 0, last: None });
                due.push(Due { address: key.0, refusal, count: 1 });
            }
        }
        due
    }

    /// The events that are due at `now`; forgets the keys whose requests are no longer refused.
    fn sweep(&mut self, now: Instant) -> Vec<Due> {
        let mut due = Vec::new();
        self.entries.retain(|key, counted| {
            if now.saturating_duration_since(counted.since) < INTERVAL {
                return true;
            }
            let Some(refusal) = counted.last.take() else { return false };
            due.push(Due { address: key.0, refusal, count: std::mem::take(&mut counted.count) });
            counted.since = now;
            true
        });
        due
    }

    /// The events of every refusal counted, whatever the time.
    fn drain(&mut self) -> Vec<Due> {
        std::mem::take(&mut self.entries)
            .into_iter()
            .filter_map(|(key, counted)| {
                Some(Due { address: key.0, refusal: counted.last?, count: counted.count })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use axum::body::Body;

    use super::*;

    /// The reasons of the schema.
    const REASONS: [&str; 5] =
        ["unauthenticated", "forbidden", "origin_not_allowed", "host_not_allowed", TICKET_REUSED];

    /// The most events there can be in one interval, as the documentation says.
    const MAX_EVENTS: usize = 21;

    fn refusal(reason: &'static str, path: &str) -> Refusal {
        Refusal { reason, method: "GET".to_owned(), path: path.to_owned(), origin: None, asked_host: None }
    }

    fn address(index: u32) -> IpAddr {
        IpAddr::from(index.to_be_bytes())
    }

    /// What is due, short: the address, the reason, the path and the count.
    fn short(due: Vec<Due>) -> Vec<(Option<IpAddr>, &'static str, String, u64)> {
        due.into_iter().map(|due| (due.address, due.refusal.reason, due.refusal.path, due.count)).collect()
    }

    #[test]
    fn repeated_refusals_are_grouped() {
        let mut table = Table::default();
        let start = Instant::now();
        let at = |seconds: u64| start + Duration::from_secs(seconds);
        let (one, other) = (address(1), address(2));
        let first = short(table.note(one, refusal("unauthenticated", "/a"), start));
        assert_eq!(first, [(Some(one), "unauthenticated", "/a".to_owned(), 1)], "at once");
        for index in 0..500 {
            let path = format!("/{index}");
            assert_eq!(table.note(one, refusal("unauthenticated", &path), at(index / 100)), []);
        }
        // Another reason, another address: events of their own.
        assert_eq!(table.note(one, refusal("forbidden", "/b"), at(6)).len(), 1);
        assert_eq!(table.note(other, refusal("unauthenticated", "/c"), at(6)).len(), 1);
        assert_eq!(table.sweep(at(59)), [], "not yet");
        let grouped = short(table.sweep(at(60)));
        assert_eq!(grouped, [(Some(one), "unauthenticated", "/499".to_owned(), 500)]);
        // The minute starts again with that event.
        assert_eq!(table.note(one, refusal("unauthenticated", "/d"), at(61)), []);
        let later = short(table.note(other, refusal("forbidden", "/e"), at(120)));
        assert_eq!(
            later,
            [
                (Some(one), "unauthenticated", "/d".to_owned(), 1),
                (Some(other), "forbidden", "/e".to_owned(), 1),
            ],
            "what is due comes with any refusal"
        );
        // Nothing for a minute: all forgotten.
        assert_eq!(table.sweep(at(300)), []);
        assert!(table.entries.is_empty());
    }

    #[test]
    fn what_is_counted_is_not_lost_when_the_server_stops() {
        let mut table = Table::default();
        let now = Instant::now();
        for _ in 0..3 {
            table.note(address(1), refusal("forbidden", "/a"), now);
        }
        table.note(address(2), refusal("forbidden", "/b"), now);
        assert_eq!(short(table.drain()), [(Some(address(1)), "forbidden", "/a".to_owned(), 2)]);
        assert_eq!(table.drain(), []);
    }

    #[test]
    fn many_addresses_neither_fill_the_memory_nor_the_log() {
        let mut table = Table::default();
        let start = Instant::now();
        // Ten minutes of refusals, each from an address of its own, for every reason there is.
        let (mut requests, mut recorded) = (0u64, Vec::new());
        for second in 0..600 {
            for index in 0..100 {
                let from = address(second * 100 + index);
                let now = start + Duration::from_secs(second.into());
                for reason in REASONS {
                    recorded.extend(
                        table.note(from, refusal(reason, "/a"), now).into_iter().map(|due| (second, due)),
                    );
                    requests += 1;
                }
                assert!(table.entries.len() <= MAX_EVENTS, "bounded");
            }
        }
        // In any minute, whenever it starts.
        for from in 0..540 {
            let events = recorded.iter().filter(|(second, _)| (from..from + 60).contains(second)).count();
            assert!(
                events <= MAX_EVENTS,
                "{events} events in the minute from {from} for {requests} requests"
            );
        }
        // The addresses beyond share an event without address, and no request is left out of the counts.
        assert!(recorded.iter().any(|(_, due)| due.address.is_none() && due.count > 1));
        let rest: u64 = table.drain().iter().map(|due| due.count).sum();
        assert_eq!(recorded.iter().map(|(_, due)| due.count).sum::<u64>() + rest, requests);
    }

    #[test]
    fn a_refusal_keeps_little_of_the_request_and_never_its_token() {
        let request = Request::builder()
            .method("PUT")
            .uri(format!("http://me:secret-token@evil.example/v1/{}?token=secret-token", "a".repeat(400)))
            .header("origin", format!("https://{}", "b".repeat(400)))
            .header("authorization", "Bearer secret-token")
            .body(Body::empty())
            .unwrap();
        let asked = super::super::access::asked_host(request.uri(), request.headers());
        for error in [
            ApiError::unauthenticated("no"),
            ApiError::forbidden("no"),
            ApiError::origin_not_allowed("no"),
            ApiError::host_not_allowed("no"),
        ] {
            let refusal = Refusal::new(&error, &request, asked.as_deref());
            assert_eq!(refusal.reason, error.code);
            assert_eq!(refusal.path.chars().count(), 128);
            assert!(refusal.path.starts_with("/v1/aaa"));
            assert_eq!(
                refusal.origin.as_ref().map(|origin| origin.chars().count()),
                (error.code == "origin_not_allowed").then_some(128)
            );
            assert_eq!(
                refusal.asked_host.as_deref(),
                (error.code == "host_not_allowed").then_some("evil.example")
            );
            let draft = Due { address: Some(address(1)), refusal, count: 2 }.draft();
            assert!(!format!("{draft:?}").contains("secret-token"), "{draft:?}");
            assert_eq!(draft.host.as_deref(), Some("0.0.0.1"));
        }
    }
}

//! The computer a federate executes on, for the MOM attribute `HLAfederateHost` of its `HLAfederate`
//! object instance (IEEE 1516.1-2025, 11, Table 19): a host name.
//!
//! The RTI knows the address a session comes from, not the computer behind it, and every federate may
//! read `HLAfederateHost` of every other. By default ([`FederateHostNames::addresses`]) the server gives
//! the address of the peer, the loopback address included: naming a computer, the one of the RTI or
//! another, tells every federate something the operator did not choose to show. The operator opts in with
//! the RID key `federate_host_names` ([`HostNameSource`](crate::HostNameSource)), an application that
//! embeds the server also with
//! [`RunningServer::set_federate_host_names`](crate::RunningServer::set_federate_host_names):
//!
//! * [`FederateHostNames::local`] (`"local"`) names this computer for a session from the loopback
//!   interface, with the name the system gives, at once, without any network request, thread or cache.
//! * [`FederateHostNames::dns`] (`"dns"`) does the same, and asks the DNS for the name of another computer
//!   ([`DnsHostNames`]): the reverse look-up of its address, kept only when the name leads back to the
//!   address (the owner of an address chooses what its reverse zone says).
//! * [`FederateHostNames::from_source`] asks a [`HostNames`] source of the application for every address.
//!
//! A source is asked once per address, when a session opens, outside the engine and its lock, on a thread
//! of its own; the engine only stores what it is given
//! ([`Rti::open_connection_from`](microrti_engine::Rti::open_connection_from)), stays deterministic and
//! does no I/O. Only the session that starts a look-up waits for it, at most the time limit; at most four
//! look-ups run at once, so at most four sessions wait. Every other session gets an answer the server
//! already has, or its address at once: one whose address is being looked up, one that finds four
//! look-ups running. Two federates of one computer that connect while its look-up runs may thus show,
//! one the name, the other the address. Answers, names or none, are kept ten minutes per address, for
//! 4096 addresses at most: beyond that the answer kept longest goes (found by going through the 4096). A
//! hostile peer can thus slow nothing but its own Connect, by the time limit at most, and the worst it
//! obtains for the others is their address.
//!
//! An address is shown as the socket reports it: behind a listener on `[::]`, an IPv4 peer is
//! `::ffff:127.0.0.1`, as with MicroRTI 0.7.1; it is compared, and looked up, in its IPv4 form.

use std::collections::BTreeMap;
use std::fmt;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Condvar, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

/// A source of host names: the name of the computer at an address.
pub trait HostNames: fmt::Debug + Send + Sync {
    /// The name of the computer at `address`, or `None` when the source has none it can vouch for. May
    /// block: the server calls it on a thread of its own, never under the lock of the engine, and stops
    /// waiting after the time limit of [`FederateHostNames`]. `address` is never an IPv4 address mapped
    /// into IPv6: such an address is given as the IPv4 address.
    fn host_name(&self, address: IpAddr) -> Option<String>;
}

/// The name the DNS gives an address (reverse look-up), kept only when that name leads back to the
/// address (forward look-up): the owner of an address chooses what its reverse zone says, not the owner
/// of the name. Through the resolver of the system (`getnameinfo`, `getaddrinfo`), which may also read
/// files such as `/etc/hosts`. For an address of the loopback interface, the name of this computer.
#[derive(Clone, Copy, Debug, Default)]
pub struct DnsHostNames;

impl HostNames for DnsHostNames {
    fn host_name(&self, address: IpAddr) -> Option<String> {
        if address.is_loopback() {
            return local_host_name();
        }
        let name = dns_host_name(&dns_lookup::lookup_addr(&address).ok()?)?;
        let addresses = dns_lookup::lookup_host(&name).ok()?;
        addresses.into_iter().any(|found| found.to_canonical() == address).then_some(name)
    }
}

/// The name of this computer as the system gives it, when it is a name a federate could show.
pub fn local_host_name() -> Option<String> {
    dns_lookup::get_hostname().ok().and_then(|name| shown_name(&name))
}

/// [`local_host_name`], asked of the system once per process.
fn this_computer() -> Option<&'static str> {
    static NAME: OnceLock<Option<String>> = OnceLock::new();
    NAME.get_or_init(local_host_name).as_deref()
}

/// `name` when it is a host name of the DNS: at most 253 octets without the final dot, labels of 1 to 63
/// letters, digits, hyphens and underscores that neither begin nor end with a hyphen, not an address
/// written as a name.
fn dns_host_name(name: &str) -> Option<String> {
    let name = name.strip_suffix('.').unwrap_or(name);
    let labels_ok = name.split('.').all(|label| {
        (1..=63).contains(&label.len())
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label.bytes().all(|octet| octet.is_ascii_alphanumeric() || octet == b'-' || octet == b'_')
    });
    (labels_ok && name.len() <= 253 && name.parse::<IpAddr>().is_err()).then(|| name.to_owned())
}

/// `name` without surrounding blanks, when it is something to show: 1 to 255 octets, no control
/// character. Every source is held to it.
fn shown_name(name: &str) -> Option<String> {
    let name = name.trim();
    (!name.is_empty() && name.len() <= 255 && !name.chars().any(char::is_control)).then(|| name.to_owned())
}

/// Where the server takes `HLAfederateHost` from: the address of the peer, or names of computers. The
/// default is [`FederateHostNames::addresses`].
#[derive(Clone, Debug)]
pub struct FederateHostNames {
    /// A session from the loopback interface comes from this computer: its name, without a source.
    this_computer: bool,
    /// Asked for the other addresses (for every address when `this_computer` is false).
    source: Option<Arc<dyn HostNames>>,
    timeout: Duration,
}

impl FederateHostNames {
    /// How long the session that starts the look-up of an address waits for it by default: one second.
    pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(1);

    /// The address of the peer for every session, the loopback address included: the default, and the
    /// behaviour of MicroRTI 0.7.1 and before.
    pub fn addresses() -> Self {
        FederateHostNames { this_computer: false, source: None, timeout: Duration::ZERO }
    }

    /// The name of this computer for a session from the loopback interface, at once and without any
    /// network request; the address of the peer for the others.
    pub fn local() -> Self {
        FederateHostNames { this_computer: true, source: None, timeout: Duration::ZERO }
    }

    /// [`FederateHostNames::local`], and for another computer the name [`DnsHostNames`] gives its
    /// address, waited for at most [`FederateHostNames::DEFAULT_TIMEOUT`].
    pub fn dns() -> Self {
        FederateHostNames {
            this_computer: true,
            source: Some(Arc::new(DnsHostNames)),
            timeout: Self::DEFAULT_TIMEOUT,
        }
    }

    /// Names from a source of the application, for every address, the loopback ones included; the
    /// session that starts the look-up of an address waits for it at most `timeout`.
    pub fn from_source(source: Arc<dyn HostNames>, timeout: Duration) -> Self {
        FederateHostNames { this_computer: false, source: Some(source), timeout }
    }

    /// Whether a session from the loopback interface gets the name of this computer without a source.
    pub fn names_this_computer(&self) -> bool {
        self.this_computer
    }

    /// The source asked for the addresses it does not name itself; `None` when there is none.
    pub fn source(&self) -> Option<&Arc<dyn HostNames>> {
        self.source.as_ref()
    }

    /// How long the session that starts a look-up waits for it.
    pub fn timeout(&self) -> Duration {
        self.timeout
    }
}

impl Default for FederateHostNames {
    fn default() -> Self {
        FederateHostNames::addresses()
    }
}

/// Look-ups that may run at once, and so sessions that may wait at once: only the session that starts a
/// look-up waits for it. A session that finds them all busy gets its address.
const MAX_LOOKUPS: usize = 4;

/// Addresses kept with their answer, or with their look-up in progress; the answer kept longest goes
/// first when one more is needed.
const MAX_ADDRESSES: usize = 4096;

/// How long an answer, a name or none, is kept.
const KEPT_FOR: Duration = Duration::from_secs(600);

/// The host names of the sessions of one server: a [`FederateHostNames`] with its look-ups and the
/// answers it keeps.
#[derive(Debug)]
pub(crate) struct HostResolver {
    names: FederateHostNames,
    book: Arc<Mutex<Book>>,
}

#[derive(Debug, Default)]
struct Book {
    entries: BTreeMap<IpAddr, Entry>,
    running: usize,
}

#[derive(Debug)]
enum Entry {
    Known {
        name: Option<String>,
        until: Instant,
    },
    /// A look-up runs; the session that started it waits for it, no other does.
    Pending,
}

/// The answer of one look-up, for the session that started it.
#[derive(Debug, Default)]
struct Lookup {
    answer: Mutex<Option<Option<String>>>,
    answered: Condvar,
}

impl Lookup {
    /// The answer, waiting for it at most `timeout`; `None` when it is not there in time.
    fn wait(&self, timeout: Duration) -> Option<Option<String>> {
        let answer = self.answer.lock().unwrap_or_else(PoisonError::into_inner);
        let (answer, _) = self
            .answered
            .wait_timeout_while(answer, timeout, |answer| answer.is_none())
            .unwrap_or_else(PoisonError::into_inner);
        answer.clone()
    }
}

impl Book {
    /// Room for one more address: answers past their time go, then, when the book is still full, the
    /// answer kept longest. False when only look-ups in progress fill it.
    fn make_room(&mut self, now: Instant) -> bool {
        self.entries.retain(|_, entry| !matches!(entry, Entry::Known { until, .. } if *until <= now));
        if self.entries.len() < MAX_ADDRESSES {
            return true;
        }
        let oldest = self
            .entries
            .iter()
            .filter_map(|(address, entry)| match entry {
                Entry::Known { until, .. } => Some((*until, *address)),
                Entry::Pending => None,
            })
            .min();
        match oldest {
            Some((_, address)) => {
                self.entries.remove(&address);
                true
            }
            None => false,
        }
    }
}

impl HostResolver {
    pub(crate) fn new(names: FederateHostNames) -> Self {
        HostResolver { names, book: Arc::default() }
    }

    /// `HLAfederateHost` for a session that comes from `peer`: a name when the settings give one, at once
    /// or, for the session that starts a look-up, within the time limit; otherwise the address (empty when
    /// the system did not report one). Blocks at most the time limit, and only in the session that starts
    /// a look-up.
    pub(crate) fn host_of(&self, peer: Option<SocketAddr>) -> String {
        let Some(peer) = peer else { return String::new() };
        // The address is shown as the socket gives it, as MicroRTI 0.7.1 did (`::ffff:127.0.0.1` for an
        // IPv4 peer of a listener on `[::]`); it is looked at, and looked up, in its IPv4 form.
        let shown = peer.ip().to_string();
        let address = peer.ip().to_canonical();
        if address.is_loopback() && self.names.this_computer {
            return this_computer().map_or(shown, str::to_owned);
        }
        self.name_of(address).unwrap_or(shown)
    }

    fn name_of(&self, address: IpAddr) -> Option<String> {
        let source = self.names.source.as_ref()?;
        let lookup = {
            let mut book = self.book.lock().unwrap_or_else(PoisonError::into_inner);
            let now = Instant::now();
            match book.entries.get(&address) {
                Some(Entry::Known { name, until }) if *until > now => return name.clone(),
                // Another session started this look-up: it alone waits.
                Some(Entry::Pending) => return None,
                _ if book.running >= MAX_LOOKUPS => return None,
                _ => {}
            }
            if !book.make_room(now) {
                return None;
            }
            let lookup = Arc::new(Lookup::default());
            if !self.start(Arc::clone(source), address, Arc::clone(&lookup)) {
                return None;
            }
            book.running += 1;
            book.entries.insert(address, Entry::Pending);
            lookup
        };
        lookup.wait(self.names.timeout).flatten()
    }

    /// Starts the look-up of `address` on a thread of its own; false when no thread can be started.
    fn start(&self, source: Arc<dyn HostNames>, address: IpAddr, lookup: Arc<Lookup>) -> bool {
        let book = Arc::clone(&self.book);
        let looked_up = std::thread::Builder::new().name("microrti-host-name".to_owned()).spawn(move || {
            // A source of the application that panics names nothing; the server goes on.
            let name = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| source.host_name(address)))
                .ok()
                .flatten()
                .and_then(|name| shown_name(&name));
            {
                let mut book = book.lock().unwrap_or_else(PoisonError::into_inner);
                book.running = book.running.saturating_sub(1);
                let until = Instant::now() + KEPT_FOR;
                book.entries.insert(address, Entry::Known { name: name.clone(), until });
            }
            *lookup.answer.lock().unwrap_or_else(PoisonError::into_inner) = Some(name);
            lookup.answered.notify_all();
        });
        looked_up.is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{Ipv4Addr, Ipv6Addr};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;

    /// Answers from a table, after a gate lets it when there is one; counts its calls.
    #[derive(Debug, Default)]
    struct Table {
        names: BTreeMap<IpAddr, String>,
        gate: Option<Mutex<mpsc::Receiver<()>>>,
        calls: Mutex<Vec<IpAddr>>,
    }

    impl HostNames for Table {
        fn host_name(&self, address: IpAddr) -> Option<String> {
            self.calls.lock().unwrap().push(address);
            if let Some(gate) = &self.gate {
                let _ = gate.lock().unwrap().recv();
            }
            self.names.get(&address).cloned()
        }
    }

    fn peer(address: [u8; 4]) -> Option<SocketAddr> {
        Some(SocketAddr::from((address, 4000)))
    }

    /// Waits until `done` holds, a minute at most.
    fn eventually(what: &str, done: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(60);
        while !done() {
            assert!(Instant::now() < deadline, "{what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn names_are_checked_before_they_are_shown() {
        assert_eq!(dns_host_name("node-7.lab.example."), Some("node-7.lab.example".to_owned()));
        assert_eq!(dns_host_name("_srv.example"), Some("_srv.example".to_owned()));
        for wrong in ["", "a..b", "-", "evil\nname", "a b", "10.0.0.1", "::1", &"x".repeat(64), "ü.example"]
        {
            assert_eq!(dns_host_name(wrong), None, "{wrong:?}");
        }
        assert_eq!(dns_host_name(&vec!["a".repeat(63); 4].join(".")), None, "255 octets");
        assert_eq!(shown_name("  Bench 3 "), Some("Bench 3".to_owned()));
        for wrong in ["", "   ", "a\u{7}b", &"x".repeat(256)] {
            assert_eq!(shown_name(wrong), None, "{wrong:?}");
        }
    }

    #[test]
    fn by_default_every_session_gets_its_address() {
        let resolver = HostResolver::new(FederateHostNames::default());
        assert_eq!(resolver.host_of(peer([127, 0, 0, 1])), "127.0.0.1");
        assert_eq!(resolver.host_of(Some(SocketAddr::from((Ipv6Addr::LOCALHOST, 4000)))), "::1");
        assert_eq!(resolver.host_of(peer([192, 0, 2, 1])), "192.0.2.1");
        assert_eq!(resolver.host_of(None), "");
        // An IPv4 peer of a listener on `[::]` is shown as the socket gives it, as by MicroRTI 0.7.1.
        let mapped = SocketAddr::from((Ipv4Addr::LOCALHOST.to_ipv6_mapped(), 4000));
        assert_eq!(resolver.host_of(Some(mapped)), "::ffff:127.0.0.1");
        let mapped = SocketAddr::from((Ipv4Addr::new(192, 0, 2, 1).to_ipv6_mapped(), 4000));
        assert_eq!(HostResolver::new(FederateHostNames::local()).host_of(Some(mapped)), "::ffff:192.0.2.1");
        assert!(resolver.book.lock().unwrap().entries.is_empty());
    }

    #[test]
    fn this_computer_is_named_at_once_without_a_look_up() {
        let name = local_host_name().expect("the system names this computer");
        let resolver = HostResolver::new(FederateHostNames::local());
        let mapped = SocketAddr::from((Ipv4Addr::LOCALHOST.to_ipv6_mapped(), 4000));
        assert_eq!(resolver.host_of(Some(mapped)), name);
        assert_eq!(resolver.host_of(Some(SocketAddr::from((Ipv6Addr::LOCALHOST, 4000)))), name);
        assert_eq!(resolver.host_of(peer([192, 0, 2, 1])), "192.0.2.1");
        let book = resolver.book.lock().unwrap();
        assert!(book.entries.is_empty() && book.running == 0, "no look-up, nothing kept: {book:?}");
        drop(book);
        assert_eq!(DnsHostNames.host_name(Ipv4Addr::LOCALHOST.into()), Some(name.clone()));

        // With the DNS too, while every look-up is held: this computer is still named at once.
        let (release, gate) = mpsc::channel();
        let table = Arc::new(Table { gate: Some(Mutex::new(gate)), ..Table::default() });
        let names = FederateHostNames { source: Some(table.clone()), ..FederateHostNames::dns() };
        let resolver = HostResolver::new(FederateHostNames { timeout: Duration::ZERO, ..names });
        for last in 1..=10u8 {
            assert_eq!(resolver.host_of(peer([10, 0, 0, last])), format!("10.0.0.{last}"));
        }
        eventually("four look-ups run", || table.calls.lock().unwrap().len() == MAX_LOOKUPS);
        assert_eq!(resolver.host_of(peer([127, 0, 0, 1])), name);
        assert_eq!(table.calls.lock().unwrap().len(), MAX_LOOKUPS, "this computer is not looked up");
        drop(release);
    }

    #[test]
    fn answers_are_kept_and_shown_names_only() {
        let names = BTreeMap::from([
            (IpAddr::from([10, 0, 0, 1]), "bench-1".to_owned()),
            (IpAddr::from([10, 0, 0, 2]), "line\nbreak".to_owned()),
        ]);
        let table = Arc::new(Table { names, ..Table::default() });
        let resolver =
            HostResolver::new(FederateHostNames::from_source(table.clone(), Duration::from_secs(60)));
        assert_eq!(resolver.host_of(peer([10, 0, 0, 1])), "bench-1");
        assert_eq!(resolver.host_of(peer([10, 0, 0, 1])), "bench-1");
        assert_eq!(resolver.host_of(peer([10, 0, 0, 2])), "10.0.0.2");
        assert_eq!(resolver.host_of(peer([10, 0, 0, 3])), "10.0.0.3");
        assert_eq!(resolver.host_of(peer([10, 0, 0, 3])), "10.0.0.3");
        let calls = table.calls.lock().unwrap().clone();
        assert_eq!(
            calls,
            [[10, 0, 0, 1], [10, 0, 0, 2], [10, 0, 0, 3]].map(IpAddr::from),
            "one look-up each"
        );
    }

    #[test]
    fn only_the_session_that_starts_a_look_up_waits_for_it() {
        let (release, gate) = mpsc::channel();
        let names = BTreeMap::from([(IpAddr::from([10, 0, 0, 1]), "bench-1".to_owned())]);
        let table = Arc::new(Table { names, gate: Some(Mutex::new(gate)), ..Table::default() });
        let resolver = Arc::new(HostResolver::new(FederateHostNames::from_source(
            table.clone(),
            Duration::from_secs(3600),
        )));
        // The first session starts the look-up and waits for it.
        let first = {
            let resolver = Arc::clone(&resolver);
            std::thread::spawn(move || resolver.host_of(peer([10, 0, 0, 1])))
        };
        eventually("the look-up runs", || table.calls.lock().unwrap().len() == 1);
        // Every other session of the address gets the address at once, however many there are.
        for _ in 0..1000 {
            assert_eq!(resolver.host_of(peer([10, 0, 0, 1])), "10.0.0.1");
        }
        assert!(!first.is_finished(), "the first session still waits");
        release.send(()).unwrap();
        assert_eq!(first.join().unwrap(), "bench-1");
        assert_eq!(resolver.host_of(peer([10, 0, 0, 1])), "bench-1", "the answer is kept");
        assert_eq!(table.calls.lock().unwrap().len(), 1);
    }

    #[test]
    fn at_most_four_sessions_wait() {
        let (release, gate) = mpsc::channel();
        let table = Arc::new(Table { gate: Some(Mutex::new(gate)), ..Table::default() });
        let resolver = Arc::new(HostResolver::new(FederateHostNames::from_source(
            table.clone(),
            Duration::from_secs(3600),
        )));
        let finished = Arc::new(AtomicUsize::new(0));
        let sessions: Vec<_> = (1..=10u8)
            .map(|last| {
                let (resolver, finished) = (Arc::clone(&resolver), Arc::clone(&finished));
                std::thread::spawn(move || {
                    let host = resolver.host_of(peer([10, 0, 1, last]));
                    finished.fetch_add(1, Ordering::SeqCst);
                    host
                })
            })
            .collect();
        // Six sessions find four look-ups running: their address at once; four wait.
        eventually("six sessions are answered", || finished.load(Ordering::SeqCst) == 6);
        // A look-up counts as running before its thread has asked the source.
        eventually("four look-ups run", || table.calls.lock().unwrap().len() == MAX_LOOKUPS);
        for _ in 0..MAX_LOOKUPS {
            release.send(()).unwrap();
        }
        for session in sessions {
            assert!(session.join().unwrap().starts_with("10.0.1."));
        }
        assert_eq!(table.calls.lock().unwrap().len(), MAX_LOOKUPS, "nobody else was looked up");
    }

    #[test]
    fn a_full_book_lets_the_answer_kept_longest_go() {
        let table = Arc::new(Table::default());
        let resolver =
            HostResolver::new(FederateHostNames::from_source(table.clone(), Duration::from_secs(60)));
        let address = |n: usize| IpAddr::from([10, 1, (n / 256) as u8, (n % 256) as u8]);
        for n in 0..=MAX_ADDRESSES {
            resolver.host_of(Some(SocketAddr::new(address(n), 4000)));
        }
        let book = resolver.book.lock().unwrap();
        assert_eq!(book.entries.len(), MAX_ADDRESSES);
        assert!(!book.entries.contains_key(&address(0)), "the first answer went");
        assert!(book.entries.contains_key(&address(MAX_ADDRESSES)), "the last address was looked up");
        assert_eq!(table.calls.lock().unwrap().len(), MAX_ADDRESSES + 1);
    }

    #[test]
    fn a_source_that_panics_names_nothing() {
        #[derive(Debug)]
        struct Panics;
        impl HostNames for Panics {
            fn host_name(&self, _: IpAddr) -> Option<String> {
                panic!("a source of the application fails")
            }
        }
        let resolver =
            HostResolver::new(FederateHostNames::from_source(Arc::new(Panics), Duration::from_secs(60)));
        assert_eq!(resolver.host_of(peer([10, 0, 0, 1])), "10.0.0.1");
        assert_eq!(resolver.host_of(peer([10, 0, 0, 1])), "10.0.0.1");
    }
}

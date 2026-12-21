//! The computer a federate executes on, for the MOM attribute `HLAfederateHost` of its `HLAfederate`
//! object instance (IEEE 1516.1-2025, 11, Table 19): a host name.
//!
//! The RTI knows the address a session comes from, not the computer behind it. A [`HostNames`] source
//! names the computer of an address; the server asks it once per address when a session opens, outside
//! the engine and its lock, on threads of its own, waits for the answer at most a time limit, and gives the
//! engine the address itself when there is no answer in time. The engine only stores what it is given
//! ([`Rti::open_connection_from`](microrti_engine::Rti::open_connection_from)): it stays deterministic and
//! does no I/O.
//!
//! * [`LocalHostName`], the default, names this computer for a federate on it, whose session comes from
//!   the loopback interface: the name of the system, without any network request. A federate of another
//!   computer keeps its address.
//! * [`DnsHostNames`] also asks the DNS for the name of another computer: the reverse look-up of its
//!   address, kept only when the name leads back to the address (the owner of an address chooses what
//!   its reverse zone says). Opt in with [`RunningServer::set_federate_host_names`](crate::RunningServer::set_federate_host_names).
//!
//! Answers, names or none, are kept ten minutes per address. At most four look-ups run at once, and the
//! server keeps at most 4096 addresses: beyond that, or while the look-up of an address that did not answer
//! in time still runs, a session gets its address at once. A hostile peer can thus slow nothing but its
//! own Connect, by the time limit at most, and the worst it obtains for the others is their address.

use std::collections::BTreeMap;
use std::fmt;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// A source of host names: the name of the computer at an address.
pub trait HostNames: fmt::Debug + Send + Sync {
    /// The name of the computer at `address`, or `None` when the source has none it can vouch for. May
    /// block: the server calls it on a thread of its own, never under the lock of the engine, and stops
    /// waiting after the time limit of [`FederateHostNames`]. `address` is never an IPv4 address mapped
    /// into IPv6: such an address is given as the IPv4 address.
    fn host_name(&self, address: IpAddr) -> Option<String>;
}

/// The name of this computer for an address of the loopback interface, nothing for other addresses. No
/// network request is made.
#[derive(Clone, Copy, Debug, Default)]
pub struct LocalHostName;

impl HostNames for LocalHostName {
    fn host_name(&self, address: IpAddr) -> Option<String> {
        if address.is_loopback() { local_host_name() } else { None }
    }
}

/// [`LocalHostName`], and for another address the name the DNS gives it (reverse look-up), kept only when
/// that name leads back to the address (forward look-up): the owner of an address chooses what its
/// reverse zone says, not the owner of the name. Through the resolver of the system (`getnameinfo`,
/// `getaddrinfo`), which may also read files such as `/etc/hosts`.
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

/// Where the server takes `HLAfederateHost` from: a source of host names and how long a session waits
/// for it when it opens, or the address of the peer alone. The default is [`LocalHostName`] within
/// [`FederateHostNames::DEFAULT_TIMEOUT`].
#[derive(Clone, Debug)]
pub struct FederateHostNames {
    source: Option<Arc<dyn HostNames>>,
    timeout: Duration,
}

impl FederateHostNames {
    /// How long a session waits for the name of its computer by default: one second.
    pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(1);

    /// The address of the peer, never a name (the behaviour of MicroRTI 0.7.1 and before).
    pub fn addresses() -> Self {
        FederateHostNames { source: None, timeout: Duration::ZERO }
    }

    /// [`LocalHostName`]: the name of this computer for a federate on it, the address for the others.
    pub fn local() -> Self {
        FederateHostNames::from_source(Arc::new(LocalHostName), Self::DEFAULT_TIMEOUT)
    }

    /// [`DnsHostNames`]: also the name the DNS gives the address of another computer.
    pub fn dns() -> Self {
        FederateHostNames::from_source(Arc::new(DnsHostNames), Self::DEFAULT_TIMEOUT)
    }

    /// Names from a source of the application, waited for at most `timeout` when a session opens.
    pub fn from_source(source: Arc<dyn HostNames>, timeout: Duration) -> Self {
        FederateHostNames { source: Some(source), timeout }
    }

    /// The source of host names; `None` for the address of the peer alone.
    pub fn source(&self) -> Option<&Arc<dyn HostNames>> {
        self.source.as_ref()
    }

    /// How long a session waits for a name when it opens.
    pub fn timeout(&self) -> Duration {
        self.timeout
    }
}

impl Default for FederateHostNames {
    fn default() -> Self {
        FederateHostNames::local()
    }
}

/// Look-ups that may run at once; a session that finds them all busy gets its address.
const MAX_LOOKUPS: usize = 4;

/// Addresses kept with their answer, or with their look-up in progress.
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
    Known { name: Option<String>, until: Instant },
    Pending(Arc<Lookup>),
}

/// A look-up in progress, and whether a session already stopped waiting for it.
#[derive(Debug, Default)]
struct Lookup {
    answer: Mutex<Option<Option<String>>>,
    answered: Condvar,
    overdue: AtomicBool,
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

impl HostResolver {
    pub(crate) fn new(names: FederateHostNames) -> Self {
        HostResolver { names, book: Arc::default() }
    }

    /// `HLAfederateHost` for a session that comes from `peer`: the name of its computer when the source
    /// gives one within the time limit, otherwise the address (empty when the system did not report one).
    /// Blocks at most the time limit.
    pub(crate) fn host_of(&self, peer: Option<SocketAddr>) -> String {
        let Some(peer) = peer else { return String::new() };
        let address = peer.ip().to_canonical();
        self.name_of(address).unwrap_or_else(|| address.to_string())
    }

    fn name_of(&self, address: IpAddr) -> Option<String> {
        let source = self.names.source.as_ref()?;
        let lookup = {
            let mut book = self.book.lock().unwrap_or_else(PoisonError::into_inner);
            let now = Instant::now();
            book.entries.retain(|_, entry| !matches!(entry, Entry::Known { until, .. } if *until <= now));
            match book.entries.get(&address) {
                Some(Entry::Known { name, .. }) => return name.clone(),
                // A session already waited in vain for this look-up: the next ones do not wait again.
                Some(Entry::Pending(lookup)) if lookup.overdue.load(Ordering::Relaxed) => return None,
                Some(Entry::Pending(lookup)) => Arc::clone(lookup),
                None if book.running >= MAX_LOOKUPS || book.entries.len() >= MAX_ADDRESSES => return None,
                None => {
                    let lookup = Arc::new(Lookup::default());
                    if !self.start(Arc::clone(source), address, Arc::clone(&lookup)) {
                        return None;
                    }
                    book.running += 1;
                    book.entries.insert(address, Entry::Pending(Arc::clone(&lookup)));
                    lookup
                }
            }
        };
        match lookup.wait(self.names.timeout) {
            Some(name) => name,
            None => {
                lookup.overdue.store(true, Ordering::Relaxed);
                None
            }
        }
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
    use std::sync::mpsc;

    /// Answers from a table, after `release` lets it when there is a gate; counts its calls.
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
    fn the_local_source_names_the_loopback_interface_only() {
        let name = local_host_name().expect("the system names this computer");
        assert_eq!(LocalHostName.host_name(Ipv4Addr::LOCALHOST.into()), Some(name.clone()));
        assert_eq!(LocalHostName.host_name(Ipv6Addr::LOCALHOST.into()), Some(name.clone()));
        assert_eq!(LocalHostName.host_name(Ipv4Addr::new(192, 0, 2, 1).into()), None);
        assert_eq!(DnsHostNames.host_name(Ipv4Addr::LOCALHOST.into()), Some(name));
        let mapped = SocketAddr::from((Ipv4Addr::LOCALHOST.to_ipv6_mapped(), 4000));
        let resolver = HostResolver::new(FederateHostNames::default());
        assert_eq!(resolver.host_of(Some(mapped)), local_host_name().unwrap());
        assert_eq!(resolver.host_of(peer([192, 0, 2, 1])), "192.0.2.1");
        assert_eq!(resolver.host_of(None), "");
        assert_eq!(
            HostResolver::new(FederateHostNames::addresses()).host_of(peer([127, 0, 0, 1])),
            "127.0.0.1"
        );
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
    fn a_late_answer_gives_the_address_and_serves_later_sessions() {
        let (release, gate) = mpsc::channel();
        let names = BTreeMap::from([(IpAddr::from([10, 0, 0, 1]), "bench-1".to_owned())]);
        let table = Arc::new(Table { names, gate: Some(Mutex::new(gate)), ..Table::default() });
        let resolver =
            HostResolver::new(FederateHostNames::from_source(table.clone(), Duration::from_millis(20)));
        assert_eq!(resolver.host_of(peer([10, 0, 0, 1])), "10.0.0.1", "not in time");
        // The look-up is overdue: the next session does not wait for it.
        let started = Instant::now();
        assert_eq!(resolver.host_of(peer([10, 0, 0, 1])), "10.0.0.1");
        assert!(started.elapsed() < Duration::from_secs(10));
        release.send(()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(60);
        while resolver.host_of(peer([10, 0, 0, 1])) != "bench-1" {
            assert!(Instant::now() < deadline, "the answer is kept once it comes");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(table.calls.lock().unwrap().len(), 1);
    }

    #[test]
    fn look_ups_are_bounded() {
        let (release, gate) = mpsc::channel();
        let table = Arc::new(Table { gate: Some(Mutex::new(gate)), ..Table::default() });
        let resolver = HostResolver::new(FederateHostNames::from_source(table.clone(), Duration::ZERO));
        for last in 1..=10u8 {
            assert_eq!(resolver.host_of(peer([10, 0, 0, last])), format!("10.0.0.{last}"));
        }
        // Four look-ups wait at the gate; the other six addresses were not looked up.
        let deadline = Instant::now() + Duration::from_secs(60);
        while table.calls.lock().unwrap().len() < MAX_LOOKUPS {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(table.calls.lock().unwrap().len(), MAX_LOOKUPS);
        for _ in 0..MAX_LOOKUPS {
            release.send(()).unwrap();
        }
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

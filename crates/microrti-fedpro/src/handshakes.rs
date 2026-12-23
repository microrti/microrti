//! The connections of the TLS transports that have not opened or resumed a session yet, bounded per address
//! of the peer.
//!
//! Such a connection costs a descriptor and up to about 64 KiB, and a peer that stalls holds it until
//! `handshake_timeout`. At the bound, the oldest connection *of the same address* is dropped and the new one
//! goes on at once. Nobody waits for a place: an honest handshake lasts a few round trips, so it is over long
//! before a flood that shares its address (address translation, a proxy) pushes it out, and a flood from one
//! address takes nothing from the others.

use std::collections::{BTreeMap, VecDeque};
use std::net::{IpAddr, Ipv6Addr};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tokio::sync::oneshot;

/// The connections in their handshakes, oldest first, by address.
#[derive(Default)]
pub(crate) struct Handshakes {
    book: Mutex<Book>,
}

#[derive(Default)]
struct Book {
    by_address: BTreeMap<IpAddr, VecDeque<Waiting>>,
    next: u64,
}

struct Waiting {
    number: u64,
    /// Dropped to tell the connection to go.
    _keep: oneshot::Sender<()>,
}

/// What stands for one peer: the network of 64 bits of an IPv6 address, since one computer usually has all of
/// it, and the IPv4 address itself, mapped into IPv6 or not.
fn origin(address: IpAddr) -> IpAddr {
    match address.to_canonical() {
        IpAddr::V6(address) => Ipv6Addr::from_bits(address.to_bits() & !u128::from(u64::MAX)).into(),
        v4 => v4,
    }
}

impl Handshakes {
    fn book(&self) -> MutexGuard<'_, Book> {
        self.book.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The place of a new connection from `peer`. When `limit` connections of that address have one, the
    /// oldest loses it (see [`Place::lost`]).
    pub(crate) fn enter(self: &Arc<Self>, peer: IpAddr, limit: usize) -> Place {
        let origin = origin(peer);
        let (keep, lost) = oneshot::channel();
        let mut book = self.book();
        let number = book.next;
        book.next += 1;
        let waiting = book.by_address.entry(origin).or_default();
        while waiting.len() >= limit.max(1) {
            waiting.pop_front();
        }
        waiting.push_back(Waiting { number, _keep: keep });
        Place { handshakes: Arc::clone(self), origin, number, lost }
    }
}

/// The place of a connection among those of its address, given back when dropped.
pub(crate) struct Place {
    handshakes: Arc<Handshakes>,
    origin: IpAddr,
    number: u64,
    lost: oneshot::Receiver<()>,
}

impl Place {
    /// Resolves when a newer connection of the same address took the place.
    pub(crate) async fn lost(&mut self) {
        // Nothing is ever sent: the other end is dropped.
        let _ = (&mut self.lost).await;
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let mut book = self.handshakes.book();
        let Some(waiting) = book.by_address.get_mut(&self.origin) else { return };
        if let Ok(at) = waiting.binary_search_by_key(&self.number, |waiting| waiting.number) {
            waiting.remove(at);
        }
        if waiting.is_empty() {
            book.by_address.remove(&self.origin);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn is_lost(place: &mut Place) -> bool {
        matches!(place.lost.try_recv(), Err(oneshot::error::TryRecvError::Closed))
    }

    #[test]
    fn the_oldest_connection_of_an_address_makes_room_for_the_newest() {
        let handshakes = Arc::new(Handshakes::default());
        let enter = |peer: &str| handshakes.enter(peer.parse().unwrap(), 2);
        let mut other = enter("192.0.2.1");
        let mut first = enter("192.0.2.7");
        let second = enter("::ffff:192.0.2.7");
        assert!(!is_lost(&mut first));
        let mut third = enter("192.0.2.7");
        assert!(is_lost(&mut first), "the IPv4 address mapped into IPv6 is the same address");
        // A place given back is free: nobody loses the next one.
        drop(second);
        let mut fourth = enter("192.0.2.7");
        assert!(!is_lost(&mut third) && !is_lost(&mut fourth));
        // The place of a connection told to go is gone already.
        drop(first);
        let _fifth = enter("192.0.2.7");
        assert!(is_lost(&mut third) && !is_lost(&mut fourth) && !is_lost(&mut other));
    }

    #[test]
    fn an_ipv6_network_of_64_bits_is_one_address() {
        let handshakes = Arc::new(Handshakes::default());
        let enter = |peer: &str| handshakes.enter(peer.parse().unwrap(), 1);
        let mut first = enter("2001:db8:0:1::1");
        let _neighbour = enter("2001:db8:0:2::1");
        assert!(!is_lost(&mut first));
        let _second = enter("2001:db8:0:1:ffff::2");
        assert!(is_lost(&mut first));
    }

    #[test]
    fn nothing_is_kept_of_an_address_without_connection() {
        let handshakes = Arc::new(Handshakes::default());
        let places: Vec<Place> =
            (0..100u8).map(|last| handshakes.enter([192, 0, 2, last % 10].into(), 3)).collect();
        assert_eq!(handshakes.book().by_address.len(), 10);
        drop(places);
        assert!(handshakes.book().by_address.is_empty());
    }
}

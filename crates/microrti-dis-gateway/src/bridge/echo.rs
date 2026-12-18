//! The first line of the anti-echo defence: the PDUs this gateway sent, recognized when the network
//! brings them back (multicast loopback, broadcast heard by the sender, a switch that reflects).
//!
//! Each PDU sent is remembered by a 64-bit fingerprint of its octets for a short window. A PDU received
//! with the same octets within the window is the gateway's own: another simulator cannot produce the same
//! octets, timestamp included. The memory is bounded: past `capacity` fingerprints the oldest go first.

use std::collections::{HashMap, VecDeque};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::time::{Duration, Instant};

/// The fingerprint of a PDU.
pub fn fingerprint(octets: &[u8]) -> u64 {
    // SipHash with fixed keys: the same octets always give the same value in this process.
    let mut hasher = DefaultHasher::new();
    octets.hash(&mut hasher);
    hasher.finish()
}

/// The PDUs sent recently.
#[derive(Debug)]
pub struct EchoFilter {
    window: Duration,
    capacity: usize,
    order: VecDeque<(Instant, u64)>,
    counts: HashMap<u64, u32>,
}

impl EchoFilter {
    /// A filter that remembers PDUs for `window`, at most `capacity` of them.
    pub fn new(window: Duration, capacity: usize) -> Self {
        EchoFilter { window, capacity: capacity.max(1), order: VecDeque::new(), counts: HashMap::new() }
    }

    /// Remembers a PDU sent at `now`.
    pub fn remember(&mut self, octets: &[u8], now: Instant) {
        self.expire(now);
        if self.order.len() >= self.capacity {
            self.forget_oldest();
        }
        let print = fingerprint(octets);
        self.order.push_back((now, print));
        *self.counts.entry(print).or_insert(0) += 1;
    }

    /// Whether a PDU received at `now` is one this gateway sent within the window.
    pub fn is_echo(&mut self, octets: &[u8], now: Instant) -> bool {
        self.expire(now);
        self.counts.contains_key(&fingerprint(octets))
    }

    /// How many PDUs are remembered.
    pub fn len(&self) -> usize {
        self.order.len()
    }

    /// Whether nothing is remembered.
    pub fn is_empty(&self) -> bool {
        self.order.is_empty()
    }

    fn expire(&mut self, now: Instant) {
        while let Some(&(sent, _)) = self.order.front() {
            if now.saturating_duration_since(sent) <= self.window {
                break;
            }
            self.forget_oldest();
        }
    }

    fn forget_oldest(&mut self) {
        if let Some((_, print)) = self.order.pop_front()
            && let Some(count) = self.counts.get_mut(&print)
        {
            *count -= 1;
            if *count == 0 {
                self.counts.remove(&print);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pdu_sent_is_recognized_within_the_window_only() {
        let start = Instant::now();
        let mut filter = EchoFilter::new(Duration::from_secs(2), 100);
        filter.remember(b"entity state", start);
        assert!(filter.is_echo(b"entity state", start + Duration::from_millis(10)));
        assert!(!filter.is_echo(b"entity statf", start + Duration::from_millis(10)));
        assert!(!filter.is_echo(b"entity state", start + Duration::from_secs(3)));
        assert!(filter.is_empty());
    }

    #[test]
    fn the_same_pdu_sent_twice_stays_until_both_expire() {
        let start = Instant::now();
        let mut filter = EchoFilter::new(Duration::from_secs(2), 100);
        filter.remember(b"heartbeat", start);
        filter.remember(b"heartbeat", start + Duration::from_secs(1));
        assert!(filter.is_echo(b"heartbeat", start + Duration::from_millis(2500)));
        assert!(!filter.is_echo(b"heartbeat", start + Duration::from_millis(3500)));
    }

    #[test]
    fn memory_is_bounded() {
        let start = Instant::now();
        let mut filter = EchoFilter::new(Duration::from_secs(60), 3);
        for index in 0u8..10 {
            filter.remember(&[index], start);
        }
        assert_eq!(filter.len(), 3);
        assert!(filter.is_echo(&[9], start));
        assert!(!filter.is_echo(&[0], start));
    }
}

//! Sequence numbers of the Federate Protocol session layer (IEEE 1516.1-2025, 12.13.4.5).
//!
//! A sequence number is a 31-bit counter carried in a 32-bit field. Values with the most significant bit
//! set are not sequence numbers: they mark "no sequence number" (for example "nothing received yet" in the
//! last-received field of the header). After `2^31 - 1` the counter restarts at 0.
//!
//! Because of the wrap-around, "older" and "newer" are only meaningful for numbers that are close to each
//! other. This module uses serial number arithmetic: `a` is older than `b` when `b` can be reached from `a`
//! in fewer than `2^30` increments. History buffers are far smaller than that window, so every comparison
//! the session layer makes (12.13.4.4) is well defined.

use std::fmt;

/// Number of distinct sequence numbers (`2^31`).
pub const SEQUENCE_MODULUS: u32 = 1 << 31;

/// The value written on the wire where no sequence number exists (most significant bit set).
pub const NO_SEQUENCE_NUMBER: u32 = 0x8000_0000;

/// Half of the sequence number space: the reach of the "older than" / "newer than" comparisons.
const WINDOW: u32 = 1 << 30;

/// A valid sequence number (`0 ..= 2^31 - 1`).
///
/// The type deliberately does not implement `Ord`: sequence numbers wrap around, use
/// [`SequenceNumber::is_older_than`] and [`SequenceNumber::is_newer_than`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SequenceNumber(u32);

impl SequenceNumber {
    /// The smallest sequence number: the first one a federate sends in a session, and the one that
    /// follows [`SequenceNumber::MAX`]. (The RTI side of a session starts at 1.)
    pub const ZERO: SequenceNumber = SequenceNumber(0);
    /// The largest sequence number (`2^31 - 1`); its successor is [`SequenceNumber::ZERO`].
    pub const MAX: SequenceNumber = SequenceNumber(SEQUENCE_MODULUS - 1);

    /// Builds a sequence number; `None` when `value` has the most significant bit set.
    pub const fn new(value: u32) -> Option<SequenceNumber> {
        if value < SEQUENCE_MODULUS { Some(SequenceNumber(value)) } else { None }
    }

    /// The numeric value.
    pub const fn get(self) -> u32 {
        self.0
    }

    /// The following sequence number, restarting at 0 after [`SequenceNumber::MAX`].
    #[must_use]
    pub const fn next(self) -> SequenceNumber {
        SequenceNumber((self.0 + 1) % SEQUENCE_MODULUS)
    }

    /// The sequence number `count` increments after this one (with wrap-around).
    #[must_use]
    pub const fn advanced_by(self, count: u32) -> SequenceNumber {
        SequenceNumber(((self.0 as u64 + (count % SEQUENCE_MODULUS) as u64) % SEQUENCE_MODULUS as u64) as u32)
    }

    /// Number of increments needed to go from `self` to `later` (`0 ..= 2^31 - 1`).
    pub const fn distance_to(self, later: SequenceNumber) -> u32 {
        later.0.wrapping_sub(self.0) & (SEQUENCE_MODULUS - 1)
    }

    /// `true` when `other` was allocated after `self`, within the comparison window of `2^30` numbers.
    pub const fn is_older_than(self, other: SequenceNumber) -> bool {
        let distance = self.distance_to(other);
        distance != 0 && distance < WINDOW
    }

    /// `true` when `self` was allocated after `other`, within the comparison window of `2^30` numbers.
    pub const fn is_newer_than(self, other: SequenceNumber) -> bool {
        other.is_older_than(self)
    }

    /// Decodes a header field: values with the most significant bit set mean "no sequence number".
    pub const fn from_wire(raw: u32) -> Option<SequenceNumber> {
        SequenceNumber::new(raw)
    }

    /// Encodes an optional sequence number as a header field ([`NO_SEQUENCE_NUMBER`] for `None`).
    pub const fn to_wire(value: Option<SequenceNumber>) -> u32 {
        match value {
            Some(sequence_number) => sequence_number.0,
            None => NO_SEQUENCE_NUMBER,
        }
    }
}

impl fmt::Display for SequenceNumber {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// Formats an optional sequence number for log messages (`-` when absent).
pub(crate) fn show(value: Option<SequenceNumber>) -> String {
    match value {
        Some(sequence_number) => sequence_number.to_string(),
        None => "-".to_owned(),
    }
}

/// Allocates the sequence numbers of one side of a session: strictly increasing, wrapping to 0.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SequenceCounter {
    next: SequenceNumber,
}

impl SequenceCounter {
    /// A counter whose first number is 0.
    pub const fn new() -> SequenceCounter {
        SequenceCounter { next: SequenceNumber::ZERO }
    }

    /// A counter whose first number is `first`.
    pub const fn starting_at(first: SequenceNumber) -> SequenceCounter {
        SequenceCounter { next: first }
    }

    /// Returns the next sequence number and advances the counter.
    pub fn allocate(&mut self) -> SequenceNumber {
        let allocated = self.next;
        self.next = allocated.next();
        allocated
    }

    /// The number the next call to [`SequenceCounter::allocate`] will return.
    pub const fn peek(&self) -> SequenceNumber {
        self.next
    }
}

impl Default for SequenceCounter {
    fn default() -> Self {
        SequenceCounter::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seq(value: u32) -> SequenceNumber {
        SequenceNumber::new(value).expect("valid sequence number")
    }

    #[test]
    fn validity_boundary() {
        assert_eq!(SequenceNumber::new(0), Some(SequenceNumber::ZERO));
        assert_eq!(SequenceNumber::new(0x7fff_ffff), Some(SequenceNumber::MAX));
        assert_eq!(SequenceNumber::new(0x8000_0000), None);
        assert_eq!(SequenceNumber::new(u32::MAX), None);
        assert_eq!(SequenceNumber::from_wire(0xffff_fffe), None);
        assert_eq!(SequenceNumber::to_wire(None), NO_SEQUENCE_NUMBER);
        assert_eq!(SequenceNumber::to_wire(Some(seq(42))), 42);
    }

    #[test]
    fn increment_wraps_to_zero() {
        assert_eq!(seq(0).next(), seq(1));
        assert_eq!(SequenceNumber::MAX.next(), SequenceNumber::ZERO);
        assert_eq!(SequenceNumber::MAX.advanced_by(3), seq(2));
        assert_eq!(seq(5).advanced_by(0), seq(5));
        assert_eq!(seq(5).advanced_by(SEQUENCE_MODULUS - 1), seq(4));
    }

    #[test]
    fn counter_allocates_strictly_increasing_numbers_across_the_wrap() {
        let mut counter = SequenceCounter::starting_at(seq(0x7fff_fffe));
        assert_eq!(counter.peek(), seq(0x7fff_fffe));
        let allocated: Vec<u32> = (0..4).map(|_| counter.allocate().get()).collect();
        assert_eq!(allocated, vec![0x7fff_fffe, 0x7fff_ffff, 0, 1]);
        assert_eq!(SequenceCounter::default().allocate(), SequenceNumber::ZERO);
    }

    #[test]
    fn distance_counts_increments() {
        assert_eq!(seq(3).distance_to(seq(3)), 0);
        assert_eq!(seq(3).distance_to(seq(10)), 7);
        assert_eq!(SequenceNumber::MAX.distance_to(seq(1)), 2);
        assert_eq!(seq(1).distance_to(SequenceNumber::MAX), SEQUENCE_MODULUS - 2);
    }

    #[test]
    fn older_and_newer_without_wrap() {
        assert!(seq(1).is_older_than(seq(2)));
        assert!(!seq(2).is_older_than(seq(1)));
        assert!(!seq(2).is_older_than(seq(2)));
        assert!(seq(2).is_newer_than(seq(1)));
        assert!(!seq(2).is_newer_than(seq(2)));
    }

    #[test]
    fn older_and_newer_across_the_wrap() {
        let before = seq(0x7fff_fff0);
        let after = seq(5);
        assert!(before.is_older_than(after));
        assert!(after.is_newer_than(before));
        assert!(!after.is_older_than(before));
        assert!(SequenceNumber::MAX.is_older_than(SequenceNumber::ZERO));
    }

    #[test]
    fn comparison_window_is_half_the_number_space() {
        let origin = seq(100);
        assert!(origin.is_older_than(origin.advanced_by((1 << 30) - 1)));
        // At exactly half the space neither number is older: the comparison is out of its window.
        let opposite = origin.advanced_by(1 << 30);
        assert!(!origin.is_older_than(opposite));
        assert!(!opposite.is_older_than(origin));
        assert!(origin.advanced_by((1 << 30) + 1).is_older_than(origin));
    }
}

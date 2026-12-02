//! Message history buffer of one side of a session (IEEE 1516.1-2025, 12.13.4.4).
//!
//! Each side keeps the HLA service messages it has sent (never control messages) so that messages lost
//! with a broken connection can be sent again, in their original order and with their original sequence
//! numbers, once the session is resumed on a new connection.
//!
//! # Policies of this implementation
//!
//! * **Trimming.** The last-received number the peer reports in every header acknowledges messages. On an
//!   acknowledgement all messages *older* than the acknowledged one are discarded; the acknowledged message
//!   itself is kept. The oldest available number reported in a resume request therefore never runs ahead of
//!   what the peer has received, which is what the check of 12.13.4.4 d) expects.
//! * **Bound.** The buffer holds at most `limit` messages. When a message is added to a full buffer the
//!   oldest message is evicted, acknowledged or not; sending is never blocked. Evicting a message the peer
//!   has not received makes a later resume impossible: [`HistoryBuffer::resend_after`] then reports
//!   [`HistoryError::NotEnoughBuffered`] and the session cannot be resumed.
//! * **Wrap-around.** Positions are compared with the serial arithmetic of [`SequenceNumber`]; the buffer
//!   is always much smaller than the comparison window, so only the most recent messages are considered.

use std::collections::VecDeque;

use bytes::Bytes;

use crate::seq::SequenceNumber;

/// Default bound of a history buffer, in messages.
pub const DEFAULT_HISTORY_LIMIT: usize = 2000;

/// Why lost messages cannot be resent from a history buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum HistoryError {
    /// Messages the peer has not received are no longer in the buffer.
    #[error("not enough buffered messages to resend after {}", crate::seq::show(*.last_received))]
    NotEnoughBuffered {
        /// What the peer reported as its last received message.
        last_received: Option<SequenceNumber>,
    },
    /// The peer claims to have received a message that was never sent.
    #[error("sequence number {0} was never sent")]
    NeverSent(SequenceNumber),
}

#[derive(Debug, Clone)]
struct Entry {
    sequence_number: SequenceNumber,
    frame: Bytes,
}

/// Bounded buffer of sent HLA service messages, in sending order.
#[derive(Debug, Clone)]
pub struct HistoryBuffer {
    entries: VecDeque<Entry>,
    limit: usize,
    /// Sequence number of the newest message ever added.
    last_added: Option<SequenceNumber>,
    /// Sequence number of the newest message that left the buffer (trimmed or evicted).
    newest_removed: Option<SequenceNumber>,
    /// Newest acknowledgement seen.
    acknowledged: Option<SequenceNumber>,
    evicted_unacknowledged: u64,
}

impl HistoryBuffer {
    /// An empty buffer holding at most `limit` messages (at least one).
    pub fn new(limit: usize) -> HistoryBuffer {
        HistoryBuffer {
            entries: VecDeque::new(),
            limit: limit.max(1),
            last_added: None,
            newest_removed: None,
            acknowledged: None,
            evicted_unacknowledged: 0,
        }
    }

    /// Maximum number of messages kept.
    pub fn limit(&self) -> usize {
        self.limit
    }

    /// Number of messages currently kept.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// `true` when no message is kept.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Records a sent HLA service message (its complete encoding). Messages must be added in sending order.
    ///
    /// When the buffer is full the oldest message is evicted (see the module documentation).
    pub fn push(&mut self, sequence_number: SequenceNumber, frame: Bytes) {
        while self.entries.len() >= self.limit {
            if let Some(evicted) = self.entries.pop_front() {
                let acknowledged = match self.acknowledged {
                    Some(acknowledged) => !evicted.sequence_number.is_newer_than(acknowledged),
                    None => false,
                };
                if !acknowledged {
                    self.evicted_unacknowledged += 1;
                }
                self.newest_removed = Some(evicted.sequence_number);
            }
        }
        self.entries.push_back(Entry { sequence_number, frame });
        self.last_added = Some(sequence_number);
    }

    /// Processes the last-received number reported by the peer: discards every message older than
    /// `last_received` and keeps the acknowledged message itself. Returns the number of discarded messages.
    ///
    /// An acknowledgement of a message that was never sent is ignored.
    pub fn acknowledge(&mut self, last_received: SequenceNumber) -> usize {
        let Some(last_added) = self.last_added else { return 0 };
        if last_received != last_added && !last_received.is_older_than(last_added) {
            return 0;
        }
        match self.acknowledged {
            Some(previous) if !last_received.is_newer_than(previous) => {}
            _ => self.acknowledged = Some(last_received),
        }
        let mut discarded = 0;
        while let Some(front) = self.entries.front() {
            if !front.sequence_number.is_older_than(last_received) {
                break;
            }
            self.newest_removed = Some(front.sequence_number);
            self.entries.pop_front();
            discarded += 1;
        }
        discarded
    }

    /// Sequence number of the oldest message still available (the OAF / OAR value of a resume).
    pub fn oldest_available(&self) -> Option<SequenceNumber> {
        self.entries.front().map(|entry| entry.sequence_number)
    }

    /// Sequence number of the newest message ever added, whether it is still buffered or not.
    pub fn newest_added(&self) -> Option<SequenceNumber> {
        self.last_added
    }

    /// Number of messages that were evicted by the bound before the peer acknowledged them.
    pub fn evicted_unacknowledged(&self) -> u64 {
        self.evicted_unacknowledged
    }

    /// Index of the first buffered message the peer is missing, given its last received message.
    fn first_missing(&self, last_received: Option<SequenceNumber>) -> Result<usize, HistoryError> {
        let Some(last_received_number) = last_received else {
            // The peer received nothing: every message ever sent is needed.
            return match self.newest_removed {
                Some(_) => Err(HistoryError::NotEnoughBuffered { last_received }),
                None => Ok(0),
            };
        };
        let Some(last_added) = self.last_added else {
            return Err(HistoryError::NeverSent(last_received_number));
        };
        if last_received_number != last_added && !last_received_number.is_older_than(last_added) {
            return Err(HistoryError::NeverSent(last_received_number));
        }
        if let Some(removed) = self.newest_removed
            && last_received_number.is_older_than(removed)
        {
            return Err(HistoryError::NotEnoughBuffered { last_received });
        }
        let index = self
            .entries
            .iter()
            .position(|entry| entry.sequence_number.is_newer_than(last_received_number))
            .unwrap_or(self.entries.len());
        Ok(index)
    }

    /// `true` when every message the peer is missing after `last_received` is still buffered.
    pub fn can_resend_after(&self, last_received: Option<SequenceNumber>) -> bool {
        self.first_missing(last_received).is_ok()
    }

    /// The messages to send again after a resume, oldest first: every buffered message newer than
    /// `last_received` (all of them when the peer received nothing).
    pub fn resend_after(
        &self,
        last_received: Option<SequenceNumber>,
    ) -> Result<Vec<(SequenceNumber, Bytes)>, HistoryError> {
        let first = self.first_missing(last_received)?;
        Ok(self
            .entries
            .iter()
            .skip(first)
            .map(|entry| (entry.sequence_number, entry.frame.clone()))
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seq(value: u32) -> SequenceNumber {
        SequenceNumber::new(value).expect("valid sequence number")
    }

    fn frame(value: u32) -> Bytes {
        Bytes::from(value.to_be_bytes().to_vec())
    }

    fn filled(limit: usize, numbers: &[u32]) -> HistoryBuffer {
        let mut history = HistoryBuffer::new(limit);
        for &number in numbers {
            history.push(seq(number), frame(number));
        }
        history
    }

    fn numbers(resend: &[(SequenceNumber, Bytes)]) -> Vec<u32> {
        resend.iter().map(|(sequence_number, _)| sequence_number.get()).collect()
    }

    #[test]
    fn empty_buffer() {
        let history = HistoryBuffer::new(10);
        assert!(history.is_empty());
        assert_eq!(history.len(), 0);
        assert_eq!(history.limit(), 10);
        assert_eq!(history.oldest_available(), None);
        assert_eq!(history.newest_added(), None);
        assert_eq!(history.resend_after(None), Ok(vec![]));
        assert_eq!(history.resend_after(Some(seq(3))), Err(HistoryError::NeverSent(seq(3))));
    }

    #[test]
    fn acknowledgement_discards_older_messages_and_keeps_the_acknowledged_one() {
        let mut history = filled(10, &[1, 2, 3, 4, 5]);
        assert_eq!(history.acknowledge(seq(3)), 2);
        assert_eq!(history.len(), 3);
        assert_eq!(history.oldest_available(), Some(seq(3)));
        assert_eq!(history.newest_added(), Some(seq(5)));
        // Repeated and older acknowledgements change nothing.
        assert_eq!(history.acknowledge(seq(3)), 0);
        assert_eq!(history.acknowledge(seq(1)), 0);
        assert_eq!(history.oldest_available(), Some(seq(3)));
        assert_eq!(history.evicted_unacknowledged(), 0);
    }

    #[test]
    fn acknowledgement_of_a_number_between_messages() {
        // Control messages share the counter, so HLA messages are not always consecutive.
        let mut history = filled(10, &[1, 4, 9]);
        assert_eq!(history.acknowledge(seq(5)), 2);
        assert_eq!(history.oldest_available(), Some(seq(9)));
        assert_eq!(numbers(&history.resend_after(Some(seq(5))).unwrap()), vec![9]);
        assert_eq!(numbers(&history.resend_after(Some(seq(4))).unwrap()), vec![9]);
        assert!(!history.can_resend_after(Some(seq(3))));
    }

    #[test]
    fn acknowledgement_of_a_message_never_sent_is_ignored() {
        let mut history = filled(10, &[1, 2, 3]);
        assert_eq!(history.acknowledge(seq(7)), 0);
        assert_eq!(history.len(), 3);
        let mut empty = HistoryBuffer::new(10);
        assert_eq!(empty.acknowledge(seq(0)), 0);
    }

    #[test]
    fn resend_starts_after_the_last_received_message() {
        let history = filled(10, &[1, 2, 3, 4, 5]);
        let resend = history.resend_after(Some(seq(3))).unwrap();
        assert_eq!(numbers(&resend), vec![4, 5]);
        assert_eq!(resend[0].1, frame(4));
        assert_eq!(numbers(&history.resend_after(Some(seq(5))).unwrap()), Vec::<u32>::new());
        assert_eq!(numbers(&history.resend_after(None).unwrap()), vec![1, 2, 3, 4, 5]);
        // Number 0 was a control message of the peer's point of view: everything after it is resent.
        assert_eq!(numbers(&history.resend_after(Some(seq(0))).unwrap()), vec![1, 2, 3, 4, 5]);
    }

    #[test]
    fn resend_of_trimmed_messages_is_refused() {
        let mut history = filled(10, &[1, 2, 3, 4, 5]);
        history.acknowledge(seq(4));
        assert_eq!(numbers(&history.resend_after(Some(seq(4))).unwrap()), vec![5]);
        assert_eq!(numbers(&history.resend_after(Some(seq(3))).unwrap()), vec![4, 5]);
        assert_eq!(
            history.resend_after(Some(seq(2))),
            Err(HistoryError::NotEnoughBuffered { last_received: Some(seq(2)) })
        );
        assert_eq!(history.resend_after(None), Err(HistoryError::NotEnoughBuffered { last_received: None }));
    }

    #[test]
    fn resend_after_a_message_never_sent_is_refused() {
        let history = filled(10, &[1, 2, 3]);
        assert_eq!(history.resend_after(Some(seq(4))), Err(HistoryError::NeverSent(seq(4))));
        assert!(!history.can_resend_after(Some(seq(1_000_000))));
    }

    #[test]
    fn bound_evicts_the_oldest_message() {
        let mut history = filled(3, &[1, 2, 3]);
        assert_eq!(history.evicted_unacknowledged(), 0);
        history.push(seq(4), frame(4));
        history.push(seq(5), frame(5));
        assert_eq!(history.len(), 3);
        assert_eq!(history.oldest_available(), Some(seq(3)));
        assert_eq!(history.evicted_unacknowledged(), 2);
        // The peer received 2: message 3 onwards is available.
        assert_eq!(numbers(&history.resend_after(Some(seq(2))).unwrap()), vec![3, 4, 5]);
        // The peer received only 1: message 2 is gone.
        assert_eq!(
            history.resend_after(Some(seq(1))),
            Err(HistoryError::NotEnoughBuffered { last_received: Some(seq(1)) })
        );
        assert!(!history.can_resend_after(None));
    }

    #[test]
    fn eviction_of_acknowledged_messages_is_not_a_loss() {
        let mut history = filled(2, &[1, 2]);
        history.acknowledge(seq(2));
        assert_eq!(history.len(), 1);
        history.push(seq(3), frame(3));
        history.push(seq(4), frame(4));
        assert_eq!(history.evicted_unacknowledged(), 0);
        history.push(seq(5), frame(5));
        assert_eq!(history.evicted_unacknowledged(), 1);
    }

    #[test]
    fn a_limit_of_zero_keeps_one_message() {
        let mut history = HistoryBuffer::new(0);
        assert_eq!(history.limit(), 1);
        history.push(seq(1), frame(1));
        history.push(seq(2), frame(2));
        assert_eq!(history.len(), 1);
        assert_eq!(history.oldest_available(), Some(seq(2)));
    }

    #[test]
    fn works_across_the_sequence_number_wrap() {
        let max = SequenceNumber::MAX.get();
        let mut history = filled(10, &[max - 2, max - 1, max, 0, 1, 2]);
        assert_eq!(numbers(&history.resend_after(Some(seq(max))).unwrap()), vec![0, 1, 2]);
        assert_eq!(numbers(&history.resend_after(Some(seq(max - 1))).unwrap()), vec![max, 0, 1, 2]);
        assert_eq!(history.acknowledge(seq(0)), 3);
        assert_eq!(history.oldest_available(), Some(seq(0)));
        assert_eq!(numbers(&history.resend_after(Some(seq(1))).unwrap()), vec![2]);
        assert_eq!(
            history.resend_after(Some(seq(max - 1))),
            Err(HistoryError::NotEnoughBuffered { last_received: Some(seq(max - 1)) })
        );
        assert_eq!(history.resend_after(Some(seq(3))), Err(HistoryError::NeverSent(seq(3))));
    }
}

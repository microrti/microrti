//! The ordered hand-over of callbacks from the engine to the sessions.
//!
//! The engine produces callbacks while its lock is held; pushing them to the sessions is done after the
//! lock is released, possibly by several threads at once. Two steps keep the callbacks of each connection
//! in the order the engine produced them:
//!
//! 1. [`Outbox::stage`] is called with the engine lock held, so batches enter the queue in engine order.
//! 2. [`Outbox::flush`] is called without the engine lock. One thread at a time empties the queue from
//!    the front, so batches leave it in the order they entered, whichever thread does the work.

use std::collections::VecDeque;
use std::sync::{Mutex, PoisonError};

use microrti_fedpro::CallbackSender;
use microrti_proto::CallbackRequest;

/// Where the callbacks of one connection go.
pub(crate) trait CallbackSink {
    /// Hands one callback over; `false` when the destination is gone.
    fn deliver(&self, callback: CallbackRequest) -> bool;
}

impl CallbackSink for CallbackSender {
    fn deliver(&self, callback: CallbackRequest) -> bool {
        self.send(callback).is_ok()
    }
}

/// Callbacks taken from the engine and not yet handed to their sessions.
pub(crate) struct Outbox<S> {
    staged: Mutex<VecDeque<(S, Vec<CallbackRequest>)>>,
    /// Held by the thread that is emptying `staged`.
    flushing: Mutex<()>,
}

impl<S: CallbackSink> Outbox<S> {
    pub(crate) fn new() -> Self {
        Outbox { staged: Mutex::new(VecDeque::new()), flushing: Mutex::new(()) }
    }

    /// Queues the callbacks of one connection. Must be called while the engine lock is held.
    pub(crate) fn stage(&self, sink: S, callbacks: Vec<CallbackRequest>) {
        if !callbacks.is_empty() {
            self.staged.lock().unwrap_or_else(PoisonError::into_inner).push_back((sink, callbacks));
        }
    }

    /// Hands every queued callback to its sink, oldest batch first. Must be called without the engine
    /// lock. Returns the number of callbacks handed over.
    pub(crate) fn flush(&self) -> usize {
        let _one_at_a_time = self.flushing.lock().unwrap_or_else(PoisonError::into_inner);
        let mut delivered = 0;
        loop {
            let next = self.staged.lock().unwrap_or_else(PoisonError::into_inner).pop_front();
            let Some((sink, callbacks)) = next else { return delivered };
            for callback in callbacks {
                if !sink.deliver(callback) {
                    // The session is over; the rest of its batch has nowhere to go.
                    break;
                }
                delivered += 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use microrti_proto::ConnectionLost;
    use microrti_proto::callback_request::CallbackRequest as Callback;

    use super::*;

    /// Records the numbers carried by the callbacks it receives.
    #[derive(Clone)]
    struct Recorder {
        received: Arc<Mutex<Vec<u64>>>,
        open: bool,
    }

    impl CallbackSink for Recorder {
        fn deliver(&self, callback: CallbackRequest) -> bool {
            if let Some(Callback::ConnectionLost(message)) = callback.callback_request {
                self.received.lock().unwrap().push(message.fault_description.parse().unwrap());
            }
            self.open
        }
    }

    fn numbered(number: u64) -> CallbackRequest {
        let message = ConnectionLost { fault_description: number.to_string() };
        CallbackRequest { callback_request: Some(Callback::ConnectionLost(message)) }
    }

    #[test]
    fn batches_leave_in_the_order_they_were_staged() {
        let received = Arc::new(Mutex::new(Vec::new()));
        let sink = Recorder { received: received.clone(), open: true };
        let outbox = Outbox::new();
        outbox.stage(sink.clone(), vec![numbered(1), numbered(2)]);
        outbox.stage(sink.clone(), Vec::new());
        outbox.stage(sink.clone(), vec![numbered(3)]);
        assert_eq!(outbox.flush(), 3);
        assert_eq!(outbox.flush(), 0);
        assert_eq!(*received.lock().unwrap(), [1, 2, 3]);
    }

    #[test]
    fn a_closed_sink_does_not_hold_up_the_others() {
        let closed = Recorder { received: Arc::new(Mutex::new(Vec::new())), open: false };
        let open = Recorder { received: Arc::new(Mutex::new(Vec::new())), open: true };
        let outbox = Outbox::new();
        outbox.stage(closed.clone(), vec![numbered(1), numbered(2)]);
        outbox.stage(open.clone(), vec![numbered(3)]);
        assert_eq!(outbox.flush(), 1);
        assert_eq!(*closed.received.lock().unwrap(), [1], "the batch is abandoned at the first refusal");
        assert_eq!(*open.received.lock().unwrap(), [3]);
    }

    #[test]
    fn concurrent_flushes_never_reorder_the_callbacks_of_a_sink() {
        const THREADS: u64 = 8;
        const ROUNDS: u64 = 400;
        let outbox = Arc::new(Outbox::new());
        // Stands for the engine: the lock under which callbacks are produced and staged.
        let engine = Arc::new(Mutex::new(0u64));
        let sinks: Vec<Recorder> =
            (0..3).map(|_| Recorder { received: Arc::new(Mutex::new(Vec::new())), open: true }).collect();
        let workers: Vec<_> = (0..THREADS)
            .map(|worker| {
                let (outbox, engine, sinks) = (outbox.clone(), engine.clone(), sinks.clone());
                std::thread::spawn(move || {
                    for round in 0..ROUNDS {
                        {
                            let mut produced = engine.lock().unwrap();
                            // One "call" produces callbacks for two connections.
                            for target in [worker + round, worker + round + 1] {
                                let batch = vec![numbered(*produced + 1), numbered(*produced + 2)];
                                *produced += 2;
                                outbox.stage(sinks[(target % 3) as usize].clone(), batch);
                            }
                        }
                        outbox.flush();
                    }
                })
            })
            .collect();
        for worker in workers {
            worker.join().unwrap();
        }
        let mut total = 0;
        for sink in &sinks {
            let received = sink.received.lock().unwrap();
            assert!(received.windows(2).all(|pair| pair[0] < pair[1]), "callbacks were reordered");
            total += received.len() as u64;
        }
        assert_eq!(total, THREADS * ROUNDS * 4);
        assert_eq!(*engine.lock().unwrap(), total);
    }
}

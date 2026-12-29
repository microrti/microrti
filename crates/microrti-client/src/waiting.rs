//! Which thread this is, and who waits for whom.
//!
//! To end the connection of an RTI ambassador, or to disable its callbacks, is to wait for its callback in
//! progress. That callback may itself be waiting for another ambassador: two callbacks that each end the
//! connection of the other would wait for each other for ever, and so would three in a circle. A thread that
//! is inside a callback therefore announces what it waits for ([`Wait::begin`]), and the wait that would
//! close a circle is refused. A thread that is in no callback keeps nobody waiting: it is in no circle.

use std::cell::Cell;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

thread_local! {
    /// The number of callbacks this thread is in: one within another when a callback evokes the callbacks of
    /// another ambassador. Without a destructor, so that it can still be read by a thread that is ending,
    /// where `std::thread::current` panics.
    static CALLBACKS: Cell<usize> = const { Cell::new(0) };
}

/// Tells a thread apart from the others that exist at the same time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ThreadMark(usize);

impl ThreadMark {
    /// The mark of the calling thread. Also valid while the thread or the process is ending: a federate may
    /// drop its ambassador there.
    pub(crate) fn current() -> Self {
        // Zero, the mark of no thread, only on a platform that cannot tell at that time.
        ThreadMark(CALLBACKS.try_with(|callbacks| std::ptr::from_ref(callbacks).addr()).unwrap_or(0))
    }
}

/// The code of a federate runs in the calling thread, on behalf of an ambassador, until this is dropped.
pub(crate) struct InCallback(());

impl InCallback {
    pub(crate) fn begin() -> Self {
        let _ = CALLBACKS.try_with(|callbacks| callbacks.set(callbacks.get() + 1));
        InCallback(())
    }
}

impl Drop for InCallback {
    fn drop(&mut self) {
        let _ = CALLBACKS.try_with(|callbacks| callbacks.set(callbacks.get().saturating_sub(1)));
    }
}

/// What a thread waits for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Until {
    /// The callback in progress has returned.
    Returned,
    /// The callback in progress has returned, if it is one of the connections made so far, as many as told, and
    /// the federate ambassadors that those connections leave behind when they have ended are dropped: also code of
    /// the federate, which may wait in turn.
    Dropped(u64),
    /// The callback in progress has returned, if it is one of the connections made so far, as many as told:
    /// none of a later one is waited for.
    Replaced(u64),
}

/// Something whose callback in progress a thread may wait for.
pub(crate) trait Awaited: Send + Sync {
    /// The threads that keep waiting now who waits for `until`. Called with the list of the waits locked:
    /// takes no lock that is ever held while a wait begins or ends.
    fn busy_threads(&self, until: Until) -> Vec<ThreadMark>;
}

/// What a thread that is inside a callback waits for.
struct Entry {
    waiting: ThreadMark,
    awaited: Arc<dyn Awaited>,
    until: Until,
}

/// The waits of the threads that are inside a callback, oldest first. The last one of a thread is what keeps
/// it now; those before are around it, such as the one of a callback whose Evoke Callback runs another.
static WAITS: Mutex<Vec<Entry>> = Mutex::new(Vec::new());

fn waits() -> MutexGuard<'static, Vec<Entry>> {
    WAITS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The calling thread waits for a callback in progress, until this is dropped.
pub(crate) struct Wait {
    /// `None` for a thread that is in no callback.
    thread: Option<ThreadMark>,
}

impl Wait {
    /// Begins to wait for the threads that are busy with `awaited`, except the calling one: nobody waits for
    /// itself. `None` when one of them waits for the calling thread, directly or through others: the caller
    /// must then go on without waiting. The thread that closes a circle is the last one to begin, so it finds
    /// the waits of all the others.
    ///
    /// What is announced has to hold as long as the caller waits. The callback in progress is always one of the last
    /// connection: who announces a wait up to a given connection ([`Until::Dropped`], [`Until::Replaced`]) stops
    /// waiting for it, or announces another wait, as soon as that connection is no longer the last one. The drops of
    /// the federate ambassadors of that connection and of those before it may still be waited for.
    ///
    /// Never called, nor the result dropped, with a lock held that [`Awaited::busy_threads`] takes.
    pub(crate) fn begin<A: Awaited + 'static>(awaited: &Arc<A>, until: Until) -> Option<Self> {
        if CALLBACKS.try_with(Cell::get).unwrap_or(0) == 0 {
            return Some(Wait { thread: None });
        }
        let thread = ThreadMark::current();
        let mut waits = waits();
        if closes_circle(&waits, thread, &**awaited, until) {
            return None;
        }
        waits.push(Entry { waiting: thread, awaited: Arc::clone(awaited) as Arc<dyn Awaited>, until });
        Some(Wait { thread: Some(thread) })
    }

    /// Goes on with [`Until::Returned`] alone. Fewer threads keep the calling one waiting than before, so this
    /// closes no circle, provided that there has been no connection since the ones it was told of.
    pub(crate) fn no_longer_for_the_drop(&self) {
        let Some(thread) = self.thread else { return };
        if let Some(entry) = waits().iter_mut().rev().find(|entry| entry.waiting == thread) {
            entry.until = Until::Returned;
        }
    }
}

impl Drop for Wait {
    fn drop(&mut self) {
        let Some(thread) = self.thread else { return };
        let mut waits = waits();
        let last = waits.iter().rposition(|entry| entry.waiting == thread);
        let ended = last.map(|last| waits.remove(last));
        drop(waits);
        drop(ended);
    }
}

fn closes_circle(waits: &[Entry], thread: ThreadMark, awaited: &dyn Awaited, until: Until) -> bool {
    let mut seen = Vec::new();
    let mut busy = awaited.busy_threads(until);
    busy.retain(|holder| *holder != thread);
    while let Some(holder) = busy.pop() {
        if holder == thread {
            return true;
        }
        // Seen already: a circle that is not this one, such as a thread inside a callback it evokes itself.
        if seen.contains(&holder) {
            continue;
        }
        seen.push(holder);
        if let Some(next) = waits.iter().rev().find(|entry| entry.waiting == holder) {
            busy.extend(next.awaited.busy_threads(next.until));
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The threads that are in a callback, then those that drop a federate ambassador.
    struct Busy(Vec<ThreadMark>, Vec<ThreadMark>);

    impl Awaited for Busy {
        fn busy_threads(&self, until: Until) -> Vec<ThreadMark> {
            let dropping = if matches!(until, Until::Dropped(_)) { &self.1[..] } else { &[] };
            self.0.iter().chain(dropping).copied().collect()
        }
    }

    fn marks(threads: &[usize]) -> Vec<ThreadMark> {
        threads.iter().copied().map(ThreadMark).collect()
    }

    fn waits(of: &[(usize, &[usize])]) -> Vec<Entry> {
        let entry = |(thread, awaited): &(usize, &[usize])| Entry {
            waiting: ThreadMark(*thread),
            awaited: Arc::new(Busy(marks(awaited), Vec::new())),
            until: Until::Returned,
        };
        of.iter().map(entry).collect()
    }

    /// Whether thread 1 closes a circle when it waits for `busy`.
    fn closes(waits: &[Entry], busy: &[usize]) -> bool {
        closes_circle(waits, ThreadMark(1), &Busy(marks(busy), Vec::new()), Until::Returned)
    }

    #[test]
    fn a_circle_is_found_whatever_its_length() {
        assert!(!closes(&[], &[1]));
        assert!(!closes(&[], &[2]));
        assert!(closes(&waits(&[(2, &[1])]), &[2]));
        assert!(!closes(&waits(&[(2, &[3])]), &[2]));
        assert!(closes(&waits(&[(2, &[3]), (3, &[1])]), &[2]));
        // Nobody is inside a callback there.
        assert!(!closes(&waits(&[(2, &[])]), &[2]));
    }

    #[test]
    fn only_the_innermost_wait_of_a_thread_keeps_it() {
        assert!(!closes(&waits(&[(2, &[1]), (2, &[])]), &[2]));
        assert!(closes(&waits(&[(2, &[]), (2, &[1])]), &[2]));
    }

    #[test]
    fn every_thread_of_an_ambassador_counts_and_a_circle_of_others_ends_the_walk() {
        assert!(closes(&waits(&[(3, &[1])]), &[3, 2]));
        assert!(closes(&waits(&[(3, &[1])]), &[2, 3]));
        assert!(!closes(&waits(&[(2, &[3]), (3, &[2])]), &[2]));
    }

    #[test]
    fn a_thread_that_drops_a_federate_ambassador_keeps_only_who_waits_for_that() {
        let one = ThreadMark(1);
        let dropped_by_2 = || Busy(Vec::new(), marks(&[2]));
        // Thread 2 drops the federate ambassador, and waits for thread 1 there.
        let dropping = waits(&[(2, &[1])]);
        assert!(closes_circle(&dropping, one, &dropped_by_2(), Until::Dropped(1)));
        assert!(!closes_circle(&dropping, one, &dropped_by_2(), Until::Returned));
        // The same for a wait further on: thread 3 waits for what thread 2 has to drop, or no longer.
        for (until, circle) in [(Until::Dropped(1), true), (Until::Returned, false)] {
            let mut waits = waits(&[(2, &[1])]);
            waits.push(Entry { waiting: ThreadMark(3), awaited: Arc::new(dropped_by_2()), until });
            assert_eq!(closes(&waits, &[3]), circle, "{until:?}");
        }
    }

    #[test]
    fn a_thread_is_told_apart_from_the_others() {
        let here = ThreadMark::current();
        assert_eq!(here, ThreadMark::current());
        assert_ne!(here, ThreadMark(0));
        assert_ne!(here, std::thread::scope(|scope| scope.spawn(ThreadMark::current).join().unwrap()));
    }
}

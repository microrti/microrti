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

/// Something whose callback in progress a thread may wait for.
pub(crate) trait Awaited: Send + Sync {
    /// The threads that run the code of its federate now. Called with the list of the waits locked: takes
    /// no lock that is ever held while a wait begins or ends.
    fn busy_threads(&self) -> Vec<ThreadMark>;
}

/// The waits of the threads that are inside a callback, oldest first. The last one of a thread is what keeps
/// it now; those before are around it, such as the one of a callback whose Evoke Callback runs another.
static WAITS: Mutex<Vec<(ThreadMark, Arc<dyn Awaited>)>> = Mutex::new(Vec::new());

fn waits() -> MutexGuard<'static, Vec<(ThreadMark, Arc<dyn Awaited>)>> {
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
    /// Never called, nor the result dropped, with a lock held that [`Awaited::busy_threads`] takes.
    pub(crate) fn begin<A: Awaited + 'static>(awaited: &Arc<A>) -> Option<Self> {
        if CALLBACKS.try_with(Cell::get).unwrap_or(0) == 0 {
            return Some(Wait { thread: None });
        }
        let thread = ThreadMark::current();
        let mut waits = waits();
        if closes_circle(&waits, thread, &**awaited) {
            return None;
        }
        waits.push((thread, Arc::clone(awaited) as Arc<dyn Awaited>));
        Some(Wait { thread: Some(thread) })
    }
}

impl Drop for Wait {
    fn drop(&mut self) {
        let Some(thread) = self.thread else { return };
        let mut waits = waits();
        let last = waits.iter().rposition(|(waiting, _)| *waiting == thread);
        let ended = last.map(|last| waits.remove(last));
        drop(waits);
        drop(ended);
    }
}

fn closes_circle(
    waits: &[(ThreadMark, Arc<dyn Awaited>)],
    thread: ThreadMark,
    awaited: &dyn Awaited,
) -> bool {
    let mut seen = Vec::new();
    let mut busy = awaited.busy_threads();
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
        if let Some((_, next)) = waits.iter().rev().find(|(waiting, _)| *waiting == holder) {
            busy.extend(next.busy_threads());
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Busy(Vec<ThreadMark>);

    impl Awaited for Busy {
        fn busy_threads(&self) -> Vec<ThreadMark> {
            self.0.clone()
        }
    }

    fn busy(threads: &[usize]) -> Arc<dyn Awaited> {
        Arc::new(Busy(threads.iter().copied().map(ThreadMark).collect()))
    }

    fn waits(of: &[(usize, &[usize])]) -> Vec<(ThreadMark, Arc<dyn Awaited>)> {
        of.iter().map(|(thread, awaited)| (ThreadMark(*thread), busy(awaited))).collect()
    }

    #[test]
    fn a_circle_is_found_whatever_its_length() {
        let one = ThreadMark(1);
        assert!(!closes_circle(&[], one, &*busy(&[1])));
        assert!(!closes_circle(&[], one, &*busy(&[2])));
        assert!(closes_circle(&waits(&[(2, &[1])]), one, &*busy(&[2])));
        assert!(!closes_circle(&waits(&[(2, &[3])]), one, &*busy(&[2])));
        assert!(closes_circle(&waits(&[(2, &[3]), (3, &[1])]), one, &*busy(&[2])));
        // Nobody is inside a callback there.
        assert!(!closes_circle(&waits(&[(2, &[])]), one, &*busy(&[2])));
    }

    #[test]
    fn only_the_innermost_wait_of_a_thread_keeps_it() {
        assert!(!closes_circle(&waits(&[(2, &[1]), (2, &[])]), ThreadMark(1), &*busy(&[2])));
        assert!(closes_circle(&waits(&[(2, &[]), (2, &[1])]), ThreadMark(1), &*busy(&[2])));
    }

    #[test]
    fn every_thread_of_an_ambassador_counts_and_a_circle_of_others_ends_the_walk() {
        assert!(closes_circle(&waits(&[(3, &[1])]), ThreadMark(1), &*busy(&[3, 2])));
        assert!(closes_circle(&waits(&[(3, &[1])]), ThreadMark(1), &*busy(&[2, 3])));
        assert!(!closes_circle(&waits(&[(2, &[3]), (3, &[2])]), ThreadMark(1), &*busy(&[2])));
    }

    #[test]
    fn a_thread_is_told_apart_from_the_others() {
        let here = ThreadMark::current();
        assert_eq!(here, ThreadMark::current());
        assert_ne!(here, ThreadMark(0));
        assert_ne!(here, std::thread::scope(|scope| scope.spawn(ThreadMark::current).join().unwrap()));
    }
}

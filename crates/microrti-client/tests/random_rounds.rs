//! Short rounds in which a few threads, callbacks and drops of federate ambassadors do what they like to the
//! ambassadors of each other, with pauses at random where the library calls out. Every round has to end by itself, and
//! nothing of a connection may begin once its end has returned.
//!
//! What a round meets depends on the threads: the seed gives the same choices, not the same order. In the suite, this
//! is a net for what no other test thinks of, not the proof of anything: the last circle that nobody saw needed some
//! tens of thousands of rounds to show here, and the late callback of `ended_connections` never did. After a change to
//! what waits for what, let it run for longer:
//! `MICRORTI_RANDOM_SECONDS=300 cargo test -p microrti-client --all-features --test integration random_rounds::`.

use crate::common;

use std::cell::Cell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::thread::{self, ThreadId};

use common::*;

/// Longer than anything here lasts, on a loaded machine too.
const LONG: Duration = Duration::from_secs(20);
const AMBASSADORS: usize = 3;
const WORKERS: usize = 4;

thread_local! {
    static RANDOM: Cell<u64> = const { Cell::new(0) };
    /// How many callbacks and drops of a federate ambassador the thread is in.
    static DEPTH: Cell<usize> = const { Cell::new(0) };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Operation {
    Close,
    Disconnect,
    Connect,
    Evoke,
    Lose,
    Disable,
    Enable,
}

const OPERATIONS: [Operation; 9] = [
    Operation::Close,
    Operation::Disconnect,
    Operation::Connect,
    Operation::Connect,
    Operation::Evoke,
    Operation::Evoke,
    Operation::Lose,
    Operation::Disable,
    Operation::Enable,
];

/// One connection of an ambassador.
#[derive(Default)]
struct Connection {
    /// Its end has returned.
    over: AtomicBool,
}

struct Place {
    rti: RtiAmbassador,
    link: Mutex<Option<Arc<MockLink>>>,
    /// The last connection whose Connect has returned.
    last: Mutex<Option<Arc<Connection>>>,
    in_callback: AtomicBool,
}

/// One round.
struct Round {
    seed: u64,
    threads: AtomicUsize,
    places: Vec<Place>,
    /// A few, for the threads to meet more often than they would with all.
    operations: Vec<Operation>,
    /// The federates begin nothing any more; written with `doing` locked where nothing may begin afterwards.
    quiet: AtomicBool,
    /// The operations in progress, for each thread the innermost last.
    doing: Mutex<HashMap<ThreadId, Vec<(Operation, usize)>>>,
    federates: AtomicUsize,
    helpers: AtomicUsize,
    workers: AtomicUsize,
    /// What must not be.
    wrong: Mutex<Vec<String>>,
}

impl Round {
    fn random(&self, below: u64) -> u64 {
        RANDOM.with(|state| {
            let mut x = state.get();
            if x == 0 {
                let thread = self.threads.fetch_add(1, SeqCst) as u64 + 1;
                x = (self.seed ^ thread.wrapping_mul(0x9E37_79B9_7F4A_7C15)) | 1;
            }
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            state.set(x);
            (x >> 11) % below
        })
    }

    fn pause(&self) {
        match self.random(16) {
            0 => thread::sleep(Duration::from_micros(self.random(400))),
            1..=5 => {
                let end = Instant::now() + Duration::from_nanos(self.random(8_000));
                while Instant::now() < end {
                    std::hint::spin_loop();
                }
            }
            _ => {}
        }
    }

    /// Whether no operation is in progress; none begins afterwards.
    fn settle(&self) -> bool {
        let doing = self.doing.lock().unwrap();
        if doing.is_empty() {
            self.quiet.store(true, SeqCst);
        }
        doing.is_empty()
    }

    /// Connects the ambassadors, or connects and loses them, or neither; then lets the threads go.
    fn start(self: &Arc<Self>) {
        for on in 0..AMBASSADORS {
            let first = self.random(4);
            if first > 0 {
                let model = self.model();
                // A callback of the ambassadors before it may already have cut it, or connected it.
                let _ = self.connect(on, model);
            }
            let link = self.places[on].link.lock().unwrap().clone();
            if let Some(link) = link.filter(|_| first == 1) {
                link.lose_connection("cut");
            }
        }
        for _ in 0..WORKERS {
            let round = self.clone();
            thread::spawn(move || {
                for _ in 0..1 + round.random(3) {
                    round.pause();
                    round.operate(None);
                }
                round.workers.fetch_sub(1, SeqCst);
            });
        }
    }

    fn model(&self) -> CallbackModel {
        if self.random(5) < 2 { CallbackModel::Evoked } else { CallbackModel::Immediate }
    }

    /// One of the operations of this round, on another ambassador than `own` or, now and then, on that one.
    fn operate(self: &Arc<Self>, own: Option<usize>) {
        let operation = self.operations[self.random(self.operations.len() as u64) as usize];
        let on = match own {
            None => self.random(AMBASSADORS as u64) as usize,
            Some(own) if self.random(4) == 0 => own,
            Some(own) => (own + 1 + self.random(AMBASSADORS as u64 - 1) as usize) % AMBASSADORS,
        };
        self.perform(operation, on);
    }

    fn perform(self: &Arc<Self>, operation: Operation, on: usize) {
        let me = thread::current().id();
        {
            let mut doing = self.doing.lock().unwrap();
            if self.quiet.load(SeqCst) {
                return;
            }
            doing.entry(me).or_default().push((operation, on));
        }
        let place = &self.places[on];
        match operation {
            Operation::Close | Operation::Disconnect => {
                let last = place.last.lock().unwrap().clone();
                let ended = match operation {
                    Operation::Close => {
                        place.rti.close();
                        true
                    }
                    _ => place.rti.disconnect().is_ok(),
                };
                if let Some(last) = last.filter(|_| ended) {
                    last.over.store(true, SeqCst);
                }
            }
            Operation::Connect => {
                let model = self.model();
                if let Err(error) = self.connect(on, model)
                    && error.kind == ExceptionKind::RTIinternalError
                    && DEPTH.get() == 0
                {
                    self.wrong(format!("a Connect in no callback fails as in a circle: {error}"));
                }
            }
            Operation::Evoke => {
                let minimum = [Duration::ZERO, Duration::from_millis(1), Duration::MAX];
                let _ = place.rti.evoke_callback(minimum[self.random(3) as usize]);
            }
            Operation::Lose => {
                let link = place.link.lock().unwrap().clone();
                if let Some(link) = link {
                    link.lose_connection("cut");
                }
                let _ = place.rti.is_connected();
            }
            Operation::Disable => drop(place.rti.disable_callbacks()),
            Operation::Enable => drop(place.rti.enable_callbacks()),
        }
        let mut doing = self.doing.lock().unwrap();
        let mine = doing.get_mut(&me).expect("pushed above");
        mine.pop();
        if mine.is_empty() {
            doing.remove(&me);
        }
    }

    fn connect(self: &Arc<Self>, on: usize, model: CallbackModel) -> RtiResult<()> {
        let connection = Arc::new(Connection::default());
        self.federates.fetch_add(1, SeqCst);
        let federate = Federate { round: self.clone(), number: on, connection: connection.clone() };
        self.places[on].rti.connect(federate, model)?;
        *self.places[on].last.lock().unwrap() = Some(connection);
        Ok(())
    }

    fn wrong(&self, what: String) {
        self.wrong.lock().unwrap().push(what);
    }

    fn describe(&self) -> String {
        let doing = self.doing.lock().unwrap();
        format!("seed {:#x}, operations {:?}, in progress: {:?}", self.seed, self.operations, *doing)
    }
}

struct Federate {
    round: Arc<Round>,
    number: usize,
    connection: Arc<Connection>,
}

impl Federate {
    /// What the code of the federate does, in a callback or in the drop.
    fn act(&self, one_in: u64) {
        self.round.pause();
        if DEPTH.get() < 3 && self.round.random(one_in) == 0 {
            DEPTH.set(DEPTH.get() + 1);
            self.round.operate(Some(self.number));
            DEPTH.set(DEPTH.get() - 1);
            self.round.pause();
        }
    }
}

impl FederateAmbassador for Federate {
    fn handle_callback(&mut self, _: Callback) -> CallbackResult {
        if self.connection.over.load(SeqCst) {
            self.round.wrong("a callback begins after the end of its connection".to_owned());
        }
        let place = &self.round.places[self.number];
        if place.in_callback.swap(true, SeqCst) {
            self.round.wrong("two callbacks of an ambassador at once".to_owned());
        }
        self.act(2);
        place.in_callback.store(false, SeqCst);
        Ok(())
    }
}

impl Drop for Federate {
    fn drop(&mut self) {
        self.act(3);
        self.round.federates.fetch_sub(1, SeqCst);
    }
}

/// A scripted link that takes its time, now and then, where the library calls it.
struct Pausing {
    link: Arc<MockLink>,
    round: std::sync::Weak<Round>,
}

impl Pausing {
    fn pause(&self) {
        if let Some(round) = self.round.upgrade() {
            round.pause();
        }
    }
}

impl RtiLink for Pausing {
    fn call(&self, request: proto::CallRequest) -> Result<proto::CallResponse, LinkError> {
        self.pause();
        self.link.call(request)
    }

    fn next_callback(&self, timeout: Option<Duration>) -> Result<Option<LinkCallback>, LinkError> {
        let callback = self.link.next_callback(timeout);
        if matches!(callback, Ok(Some(_))) {
            self.pause();
        }
        callback
    }

    fn respond(&self, id: u64, response: proto::CallbackResponse) -> Result<(), LinkError> {
        self.pause();
        self.link.respond(id, response)
    }

    fn state(&self) -> LinkState {
        self.link.state()
    }

    fn close(&self) {
        self.pause();
        self.link.close();
        self.pause();
    }
}

fn announce(link: &MockLink) {
    link.push_callback(WireCallback::AnnounceSynchronizationPoint(proto::AnnounceSynchronizationPoint {
        synchronization_point_label: "point".to_owned(),
        user_supplied_tag: Vec::new().into(),
    }));
}

fn ambassador(round: &std::sync::Weak<Round>, number: usize) -> Place {
    let round = round.clone();
    let connector = move |_: &RtiConfiguration| -> Result<Arc<dyn RtiLink>, LinkError> {
        let link = MockLink::new();
        if let Some(round) = round.upgrade() {
            (0..round.random(4)).for_each(|_| announce(&link));
            *round.places[number].link.lock().unwrap() = Some(link.clone());
        }
        Ok(Arc::new(Pausing { link, round: round.clone() }))
    };
    Place {
        rti: RtiAmbassador::with_connector(connector),
        link: Mutex::default(),
        last: Mutex::default(),
        in_callback: AtomicBool::new(false),
    }
}

/// An Evoke without end waits for a callback, or for a connection: gives it one.
fn help(round: &Arc<Round>) {
    for number in 0..AMBASSADORS {
        let round = round.clone();
        round.helpers.fetch_add(1, SeqCst);
        // These calls may have to wait as well.
        thread::spawn(move || {
            let place = &round.places[number];
            let _ = place.rti.enable_callbacks();
            let link = place.link.lock().unwrap().clone();
            if let Some(link) = link.filter(|link| link.queued_callbacks() == 0) {
                announce(&link);
            }
            if !place.rti.is_connected() {
                let _ = place.rti.connect(NullFederateAmbassador, CallbackModel::Evoked);
            }
            round.helpers.fetch_sub(1, SeqCst);
        });
    }
}

/// Runs one round; the message says what went wrong.
fn run(seed: u64) -> Result<(), String> {
    let round = Arc::new_cyclic(|round| {
        let mut round = Round {
            seed,
            threads: AtomicUsize::new(0),
            places: (0..AMBASSADORS).map(|number| ambassador(round, number)).collect(),
            operations: Vec::new(),
            quiet: AtomicBool::new(false),
            doing: Mutex::default(),
            federates: AtomicUsize::new(0),
            helpers: AtomicUsize::new(0),
            workers: AtomicUsize::new(WORKERS),
            wrong: Mutex::default(),
        };
        RANDOM.set(0);
        for _ in 0..3 + round.random(3) {
            round.operations.push(OPERATIONS[round.random(OPERATIONS.len() as u64) as usize]);
        }
        round
    });
    // Not in this thread: a Connect that fails drops its federate ambassador, which does what it likes.
    let starter = {
        let round = round.clone();
        thread::spawn(move || round.start())
    };
    let start = Instant::now();
    let mut pause = Duration::from_micros(50);
    while !(starter.is_finished() && round.workers.load(SeqCst) == 0 && round.settle()) {
        if start.elapsed() > LONG {
            return Err(format!("some wait for each other: {}", round.describe()));
        }
        thread::sleep(pause);
        pause = (pause * 2).min(Duration::from_millis(50));
        if start.elapsed() > Duration::from_millis(2) {
            round.quiet.store(true, SeqCst);
            help(&round);
        }
    }
    // Whoever still connects, among those who helped, is over soon.
    let closing = {
        let round = round.clone();
        thread::spawn(move || {
            while round.federates.load(SeqCst) + round.helpers.load(SeqCst) > 0 {
                round.places.iter().for_each(|place| place.rti.close());
                thread::sleep(Duration::from_micros(50));
            }
        })
    };
    let start = Instant::now();
    while !closing.is_finished() {
        if start.elapsed() > LONG {
            return Err(format!("the end of the connections does not return: {}", round.describe()));
        }
        thread::sleep(Duration::from_micros(50));
    }
    let wrong = round.wrong.lock().unwrap();
    if wrong.is_empty() { Ok(()) } else { Err(format!("{wrong:?}: {}", round.describe())) }
}

#[test]
fn whatever_threads_do_to_each_other_every_call_returns_and_nothing_comes_after_an_end() {
    let seconds = std::env::var("MICRORTI_RANDOM_SECONDS").ok().and_then(|seconds| seconds.parse().ok());
    let end = Instant::now() + Duration::from_secs(seconds.unwrap_or(2));
    let first = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos() as u64;
    let mut rounds = 0;
    while rounds < 20 || Instant::now() < end {
        let seed = first.wrapping_add(rounds).wrapping_mul(0x2545_F491_4F6C_DD1D);
        if let Err(what) = run(seed) {
            panic!("round {rounds}: {what}");
        }
        rounds += 1;
    }
    println!("{rounds} rounds");
}

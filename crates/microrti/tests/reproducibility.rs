//! Reproducibility experiment: is what each federate observes in timestamp order the same from one
//! execution of a federation to the next, whatever the order in which the calls of the federates reach
//! the RTI?
//!
//! Five federates, each on its own thread with its own Federate Protocol session over TCP to a real
//! server, are time-regulating and time-constrained (clause 8) and exchange several hundred timestamped
//! interactions, attribute updates and instance deletions. Each federate draws what it does from a
//! pseudo-random generator with a fixed seed of its own, mixed with a state folded over everything it has
//! received: how many messages it sends, their timestamps, their values, when it registers and deletes
//! an instance and how far it advances all depend on what it received before. A difference in what one
//! federate receives therefore spreads to the whole federation.
//!
//! Each federate keeps a journal: one line per message received in timestamp order (timestamp, kind,
//! class or instance name, name of the producing federate, values by name) and one per Time Advance
//! Grant (8.14). Nothing in it depends on a handle value. The scenario is played several times with
//! disorder between the federates (a different join order each time, hence different federate handles,
//! and short random pauses) and the journals of the executions are compared.
//!
//! * Variant A: no two federates ever use the same timestamp; one federate does send several messages
//!   with one timestamp, among them the deletion of an instance and an update of it. Journals as
//!   delivered are identical.
//! * Variant B: federates collide on timestamps and sort what they received by a key of their own at each
//!   grant. Journals are identical.
//! * Variant C: the same collisions, no sorting, a state that does not depend on the order within a
//!   timestamp. The standard leaves the order of messages with equal timestamps open (8.1.4), so the
//!   journals are only required to hold the same messages at each timestamp; whether their order varied
//!   is reported, not asserted.
//! * Ignored experiment: federates that neither sort nor tolerate reordering, to measure how often such a
//!   federation diverges.
//!
//! No delay decides anything here: the pauses only vary the order of arrival, and every wait is bounded
//! by [`WAIT`] only to turn a deadlock into a failure. `MICRORTI_REPRO_RUNS` sets the number of
//! executions per variant (default [`DEFAULT_RUNS`]); `MICRORTI_REPRO_DUMP` names a directory that
//! receives the journals of variants A and B, to look into a difference. The pauses of every execution
//! derive from one seed, drawn at random and named in every failure; `MICRORTI_REPRO_SEED` sets it, to
//! play the same join orders and pauses again. The threads are still scheduled by the system, so a
//! difference that depends on a narrow race may need more than one replay.

use std::collections::{BTreeMap, BTreeSet};
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use microrti::{RtiServer, ServerSettings, TransportKind};
use microrti_client::{
    AttributeHandle, AttributeHandleValueMap, Bytes, Callback, CallbackFn, CallbackModel, FederateHandle,
    FomModule, InteractionClassHandle, LogicalTime, LogicalTimeInterval, NullFederateAmbassador,
    ObjectClassHandle, ObjectInstanceHandle, ParameterHandle, ParameterHandleValueMap, ResignAction,
    RtiAmbassador, RtiConfiguration,
};

const FOM: &str = r#"
<objectModel xmlns="http://standards.ieee.org/IEEE1516-2025">
  <objects><objectClass><name>HLAobjectRoot</name>
    <objectClass><name>Unit</name><sharing>PublishSubscribe</sharing>
      <attribute><name>Position</name><dataType>HLAinteger64BE</dataType>
        <transportation>HLAreliable</transportation><order>TimeStamp</order></attribute>
      <attribute><name>Fuel</name><dataType>HLAinteger64BE</dataType>
        <transportation>HLAreliable</transportation><order>TimeStamp</order></attribute>
    </objectClass>
  </objectClass></objects>
  <interactions><interactionClass><name>HLAinteractionRoot</name>
    <interactionClass><name>Order</name><sharing>PublishSubscribe</sharing>
      <transportation>HLAreliable</transportation><order>TimeStamp</order>
      <parameter><name>Quantity</name><dataType>HLAinteger64BE</dataType></parameter>
      <parameter><name>Note</name><dataType>HLAopaqueData</dataType></parameter>
    </interactionClass>
    <interactionClass><name>Signal</name><sharing>PublishSubscribe</sharing>
      <transportation>HLAreliable</transportation><order>TimeStamp</order>
      <parameter><name>Level</name><dataType>HLAinteger64BE</dataType></parameter>
    </interactionClass>
  </interactionClass></interactions>
</objectModel>"#;

const FEDERATION: &str = "Reproducibility";
const FEDERATES: usize = 5;
/// The lookahead of every federate. Equal to the number of federates, so that every lookahead window
/// holds one timestamp of each federate's own residue class in variant A.
const LOOKAHEAD: i64 = FEDERATES as i64;
/// The logical time at which every federate stops.
const END: i64 = 150;
/// Timestamps are drawn in a window of this width after the earliest one allowed.
const SPREAD: u64 = 4;
/// A federate advances by one to this many units at a time.
const LONGEST_STEP: u64 = 5;
/// Instance names each federate reserves; it registers them one by one when its state says so.
const OBJECTS: usize = 4;
/// Upper bound of every wait. Generous: it only matters when something is broken.
const WAIT: Duration = Duration::from_secs(60);
/// Executions per variant in the normal suite.
const DEFAULT_RUNS: usize = 4;

/// How the federates choose timestamps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stamps {
    /// Federate `i` only uses timestamps congruent to `i` modulo the number of federates.
    Distinct,
    /// Any timestamp the lookahead allows: federates collide all the time.
    Colliding,
}

/// How a federate folds what it received into the state its behaviour depends on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fold {
    /// Sensitive to the order of the messages.
    Ordered,
    /// Insensitive to it.
    Commutative,
}

#[derive(Clone, Copy, Debug)]
struct Variant {
    stamps: Stamps,
    /// The federate sorts the messages received before a grant by timestamp, then by content.
    sorted: bool,
    fold: Fold,
}

/// One message received in timestamp order. The derived order is the sorting key of variant B: the
/// timestamp first, a removal behind the other messages of its timestamp, then the content.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Message {
    time: i64,
    removal: bool,
    source: String,
    kind: &'static str,
    subject: String,
    values: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Entry {
    Message(Message),
    Grant(i64),
    FinalState(u64),
}

impl Entry {
    fn line(&self) -> String {
        match self {
            Entry::Message(message) => format!(
                "{:>4} {} {} from {} {}",
                message.time, message.kind, message.subject, message.source, message.values
            ),
            Entry::Grant(time) => format!("{time:>4} grant"),
            Entry::FinalState(state) => format!("final state {state:016x}"),
        }
    }
}

fn text(journal: &[Entry]) -> String {
    journal.iter().map(|entry| entry.line() + "\n").collect()
}

/// The journal with every run of messages of one timestamp sorted: what remains equal when only the
/// order within a timestamp varies.
fn canonical(journal: &[Entry]) -> Vec<Entry> {
    let mut sorted = journal.to_vec();
    let time_of = |entry: &Entry| match entry {
        Entry::Message(message) => Some(message.time),
        _ => None,
    };
    let mut start = 0;
    while start < sorted.len() {
        let time = time_of(&sorted[start]);
        let mut end = start + 1;
        while time.is_some() && end < sorted.len() && time_of(&sorted[end]) == time {
            end += 1;
        }
        sorted[start..end].sort_by(|a, b| match (a, b) {
            (Entry::Message(a), Entry::Message(b)) => a.cmp(b),
            _ => std::cmp::Ordering::Equal,
        });
        start = end;
    }
    sorted
}

fn t(value: i64) -> LogicalTime {
    LogicalTime::Integer64(value)
}

fn integer(time: &LogicalTime) -> i64 {
    match time {
        LogicalTime::Integer64(value) => *value,
        other => panic!("the federation execution uses HLAinteger64Time, got {other:?}"),
    }
}

/// The finalizer of splitmix64.
fn mix(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// FNV-1a.
fn digest(text: &str) -> u64 {
    text.bytes()
        .fold(0xCBF2_9CE4_8422_2325, |hash, byte| (hash ^ u64::from(byte)).wrapping_mul(0x100_0000_01B3))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// An instance this federate registered and has not deleted.
struct Owned {
    handle: ObjectInstanceHandle,
    /// The latest timestamp of an update of it: its deletion is stamped later.
    latest: i64,
}

struct Member {
    index: usize,
    name: String,
    variant: Variant,
    rti: RtiAmbassador,
    callbacks: Receiver<Callback>,
    unit: ObjectClassHandle,
    attributes: BTreeMap<AttributeHandle, &'static str>,
    interactions: BTreeMap<InteractionClassHandle, &'static str>,
    parameters: BTreeMap<ParameterHandle, &'static str>,
    /// Names of the federates and instances met so far, by handle: the journal only holds names.
    federates: BTreeMap<FederateHandle, String>,
    instances: BTreeMap<ObjectInstanceHandle, String>,
    /// The pseudo-random generator: a counter, mixed with `state` at every draw.
    generator: u64,
    /// Folded over everything received and granted.
    state: u64,
    now: i64,
    owned: Vec<Owned>,
    registered: usize,
    /// Messages received since the last grant.
    pending: Vec<Message>,
    journal: Vec<Entry>,
    /// Source of the pauses. It never touches `generator`, `state` or the journal.
    disorder: u64,
    slow: bool,
}

fn handle_named<H: Ord + Clone>(names: &BTreeMap<H, &'static str>, name: &str) -> H {
    let found = names.iter().find(|(_, known)| **known == name);
    found.map(|(handle, _)| handle.clone()).expect("a name of the FOM of this test")
}

impl Member {
    fn next_callback(&self) -> Callback {
        let received = self.callbacks.recv_timeout(WAIT);
        received.unwrap_or_else(|_| panic!("{}: no callback within {WAIT:?} at time {}", self.name, self.now))
    }

    /// Waits for a callback of the set-up phase, before the federate is time-constrained.
    fn wait_for(&mut self, what: &str, wanted: impl Fn(&Callback) -> bool) -> Callback {
        loop {
            let callback = self.next_callback();
            if wanted(&callback) {
                return callback;
            }
            assert!(self.observe(callback).is_none(), "{}: a grant while waiting for {what}", self.name);
        }
    }

    fn federate_name(&mut self, federate: &FederateHandle) -> String {
        if let Some(name) = self.federates.get(federate) {
            return name.clone();
        }
        let name = self.rti.get_federate_name(federate).expect("the name of a producing federate");
        self.federates.insert(federate.clone(), name.clone());
        name
    }

    fn instance_name(&self, instance: &ObjectInstanceHandle) -> String {
        let name = self.instances.get(instance);
        name.unwrap_or_else(|| panic!("{}: a message about an instance never discovered", self.name)).clone()
    }

    fn values<H: Ord>(names: &BTreeMap<H, &'static str>, values: &BTreeMap<H, Bytes>, tag: &[u8]) -> String {
        let mut named: Vec<String> = values
            .iter()
            .map(|(handle, value)| format!("{}={}", names.get(handle).copied().unwrap_or("?"), hex(value)))
            .collect();
        named.sort();
        format!("{} tag={}", named.join(" "), hex(tag))
    }

    /// Takes one callback in. Returns the time of a Time Advance Grant.
    fn observe(&mut self, callback: Callback) -> Option<i64> {
        match callback {
            Callback::TimeAdvanceGrant { time } => return Some(integer(&time)),
            Callback::DiscoverObjectInstance { object_instance, object_instance_name, .. } => {
                // Receive order: when it arrives is not reproducible, and nothing depends on it.
                self.instances.insert(object_instance, object_instance_name);
            }
            Callback::ReceiveInteractionWithTime {
                interaction_class,
                parameter_values,
                user_supplied_tag,
                producing_federate,
                time,
                ..
            } => {
                let message = Message {
                    time: integer(&time),
                    removal: false,
                    source: self.federate_name(&producing_federate),
                    kind: "interaction",
                    subject: self.interactions.get(&interaction_class).copied().unwrap_or("?").to_owned(),
                    values: Self::values(&self.parameters, &parameter_values, &user_supplied_tag),
                };
                self.pending.push(message);
            }
            Callback::ReflectAttributeValuesWithTime {
                object_instance,
                attribute_values,
                user_supplied_tag,
                producing_federate,
                time,
                ..
            } => {
                let message = Message {
                    time: integer(&time),
                    removal: false,
                    source: self.federate_name(&producing_federate),
                    kind: "update",
                    subject: self.instance_name(&object_instance),
                    values: Self::values(&self.attributes, &attribute_values, &user_supplied_tag),
                };
                self.pending.push(message);
            }
            Callback::RemoveObjectInstanceWithTime {
                object_instance,
                user_supplied_tag,
                producing_federate,
                time,
                ..
            } => {
                let message = Message {
                    time: integer(&time),
                    removal: true,
                    source: self.federate_name(&producing_federate),
                    kind: "removal",
                    subject: self.instance_name(&object_instance),
                    values: format!("tag={}", hex(&user_supplied_tag)),
                };
                self.pending.push(message);
            }
            unexpected @ (Callback::ReceiveInteraction { .. }
            | Callback::ReflectAttributeValues { .. }
            | Callback::RemoveObjectInstance { .. }) => {
                panic!(
                    "{}: a message of this scenario arrived without its timestamp: {unexpected:?}",
                    self.name
                )
            }
            _ => {}
        }
        None
    }

    fn fold(&mut self, entry: &Entry) {
        let value = digest(&entry.line());
        self.state = match self.variant.fold {
            Fold::Ordered => mix(self.state ^ value),
            Fold::Commutative => self.state.wrapping_add(mix(value)),
        };
    }

    /// A Time Advance Grant: everything received since the previous one enters the journal and the state.
    fn granted(&mut self, time: i64) {
        let mut messages = std::mem::take(&mut self.pending);
        if self.variant.sorted {
            messages.sort();
        }
        for message in messages {
            assert!(
                self.now < message.time && message.time <= time,
                "{}: {message:?} at grant {time}",
                self.name
            );
            let entry = Entry::Message(message);
            self.fold(&entry);
            self.journal.push(entry);
        }
        let entry = Entry::Grant(time);
        self.fold(&entry);
        self.journal.push(entry);
        self.now = time;
    }

    /// The next pseudo-random number: it depends on the seed, on the number of draws so far and on
    /// everything this federate has received.
    fn draw(&mut self) -> u64 {
        self.generator = self.generator.wrapping_add(0x9E37_79B9_7F4A_7C15);
        mix(self.generator ^ self.state)
    }

    /// The first timestamp this federate may use at or after `earliest`.
    fn stamp(&self, earliest: i64) -> i64 {
        match self.variant.stamps {
            Stamps::Colliding => earliest,
            Stamps::Distinct => {
                let federates = FEDERATES as i64;
                earliest + (self.index as i64 - earliest).rem_euclid(federates)
            }
        }
    }

    /// Disorder between the federates: a pause now and then. It decides nothing.
    fn pause(&mut self) {
        self.disorder = mix(self.disorder.wrapping_add(0x9E37_79B9_7F4A_7C15));
        match self.disorder % 8 {
            0 => thread::sleep(Duration::from_micros((self.disorder >> 8) % 1500)),
            1 | 2 => thread::yield_now(),
            _ => {}
        }
        if self.slow {
            thread::sleep(Duration::from_micros(150));
        }
    }

    /// One step: send what the state dictates, then advance.
    fn step(&mut self) {
        self.pause();
        let earliest = self.now + LOOKAHEAD;
        for _ in 0..self.draw() % 4 {
            let decision = self.draw();
            let time = self.stamp(earliest + (decision % SPREAD) as i64);
            let value = Bytes::copy_from_slice(&self.draw().to_be_bytes());
            let tag = [self.index as u8, (decision >> 40) as u8];
            let mut parameters = ParameterHandleValueMap::new();
            let class = if decision & 0x100 == 0 {
                let note = value.slice(..(decision >> 12) as usize % 7);
                parameters.insert(handle_named(&self.parameters, "Quantity"), value);
                parameters.insert(handle_named(&self.parameters, "Note"), note);
                "Order"
            } else {
                parameters.insert(handle_named(&self.parameters, "Level"), value);
                "Signal"
            };
            let class = handle_named(&self.interactions, class);
            self.rti
                .send_interaction_with_time(&class, &parameters, &tag, t(time))
                .expect("send an interaction");
        }
        if self.registered < OBJECTS && self.draw().is_multiple_of(4) {
            let name = format!("{}-unit{}", self.name, self.registered);
            let handle = self.rti.register_object_instance_with_name(&self.unit, &name).expect("register");
            self.registered += 1;
            self.owned.push(Owned { handle, latest: 0 });
        }
        for position in 0..self.owned.len() {
            let decision = self.draw();
            if decision.is_multiple_of(2) {
                continue;
            }
            let time = self.stamp(earliest + ((decision >> 8) % SPREAD) as i64);
            let mut values = AttributeHandleValueMap::new();
            for (bit, attribute) in [(16, "Position"), (17, "Fuel")] {
                if decision >> bit & 1 == 1 || (decision >> 16) & 3 == 0 {
                    let value = Bytes::copy_from_slice(&self.draw().to_be_bytes());
                    values.insert(handle_named(&self.attributes, attribute), value);
                }
            }
            let owned = &mut self.owned[position];
            owned.latest = owned.latest.max(time);
            let tag = [self.index as u8];
            self.rti
                .update_attribute_values_with_time(&owned.handle, &values, &tag, t(time))
                .expect("update");
        }
        if !self.owned.is_empty() && self.draw().is_multiple_of(6) {
            let deleted = self.owned.remove(0);
            let time = self.stamp(earliest.max(deleted.latest + 1));
            let tag = [self.index as u8, 0xDE];
            self.rti.delete_object_instance_with_time(&deleted.handle, &tag, t(time)).expect("delete");
            // The deleting federate may still update the instance with the timestamp of the deletion
            // (6.10.3 i).
            let decision = self.draw();
            if decision.is_multiple_of(2) {
                let mut values = AttributeHandleValueMap::new();
                let value = Bytes::copy_from_slice(&decision.to_be_bytes());
                values.insert(handle_named(&self.attributes, "Position"), value);
                let tag = [self.index as u8, 0xAF];
                self.rti
                    .update_attribute_values_with_time(&deleted.handle, &values, &tag, t(time))
                    .expect("update with the timestamp of the deletion");
            }
        }
        let target = (self.now + 1 + (self.draw() % LONGEST_STEP) as i64).min(END);
        self.pause();
        self.rti.time_advance_request(t(target)).expect("request a time advance");
        let granted = loop {
            let callback = self.next_callback();
            if let Some(time) = self.observe(callback) {
                break time;
            }
        };
        assert_eq!(granted, target, "{}: Time Advance Request is granted at the time requested", self.name);
        self.granted(granted);
    }
}

enum Report {
    Ready,
    Finished(Outcome),
    Failed,
}

/// What one federate brings back from one execution.
struct Outcome {
    journal: Vec<Entry>,
    /// The federate handle the RTI gave it: expected to differ between executions.
    handle: Vec<u8>,
}

struct Seat {
    index: usize,
    /// Position in the join order of this execution.
    position: usize,
    variant: Variant,
    address: String,
    turn: Arc<(Mutex<usize>, Condvar)>,
    report: Sender<(usize, Report)>,
    gate: Receiver<()>,
    disorder: u64,
    slow: bool,
}

/// The life of one federate, on its own thread.
fn federate(seat: Seat) {
    let name = format!("F{}", seat.index);
    let rti = RtiAmbassador::new();
    let (sink, callbacks) = mpsc::channel();
    let ambassador = CallbackFn::new(move |callback: Callback| {
        let _ = sink.send(callback);
        Ok(())
    });
    let configuration = RtiConfiguration::new().with_rti_address(seat.address.clone());
    rti.connect_with_configuration(ambassador, CallbackModel::Immediate, &configuration).expect("connect");

    // Join in the order of this execution: the federate handles follow it.
    let handle = {
        let (lock, changed) = &*seat.turn;
        let mut turn = lock.lock().unwrap();
        while *turn != seat.position {
            let (guard, timeout) = changed.wait_timeout(turn, WAIT).unwrap();
            assert!(!timeout.timed_out(), "{name}: its turn to join never came");
            turn = guard;
        }
        let joined = rti.join_federation_execution_with_name(&name, "Member", FEDERATION).expect("join");
        *turn += 1;
        changed.notify_all();
        joined.federate_handle.as_bytes().to_vec()
    };

    let unit = rti.get_object_class_handle("Unit").unwrap();
    let mut attributes = BTreeMap::new();
    for attribute in ["Position", "Fuel"] {
        attributes.insert(rti.get_attribute_handle(&unit, attribute).unwrap(), attribute);
    }
    let mut interactions = BTreeMap::new();
    let mut parameters = BTreeMap::new();
    for (class, names) in [("Order", &["Quantity", "Note"][..]), ("Signal", &["Level"][..])] {
        let handle = rti.get_interaction_class_handle(class).unwrap();
        for parameter in names.iter().copied() {
            parameters.insert(rti.get_parameter_handle(&handle, parameter).unwrap(), parameter);
        }
        rti.publish_interaction_class(&handle).unwrap();
        rti.subscribe_interaction_class(&handle).unwrap();
        interactions.insert(handle, class);
    }
    let all: BTreeSet<AttributeHandle> = attributes.keys().cloned().collect();
    rti.publish_object_class_attributes(&unit, &all).unwrap();
    rti.subscribe_object_class_attributes(&unit, &all).unwrap();

    let mut member = Member {
        index: seat.index,
        variant: seat.variant,
        rti,
        callbacks,
        unit,
        attributes,
        interactions,
        parameters,
        federates: BTreeMap::new(),
        instances: BTreeMap::new(),
        generator: mix(0xC0FF_EE00 + seat.index as u64),
        state: 0,
        now: 0,
        owned: Vec::new(),
        registered: 0,
        pending: Vec::new(),
        journal: Vec::new(),
        disorder: seat.disorder,
        slow: seat.slow,
        name,
    };

    // Set-up, before any timestamped message exists: the instance names, then time regulation and the
    // time-constrained state, both at the initial logical time.
    for object in 0..OBJECTS {
        let wanted = format!("{}-unit{object}", member.name);
        member.rti.reserve_object_instance_name(&wanted).unwrap();
        member.wait_for("the name reservation", |callback| {
            matches!(callback, Callback::ObjectInstanceNameReservationSucceeded { object_instance_name }
                if *object_instance_name == wanted)
        });
    }
    member.rti.enable_time_regulation(LogicalTimeInterval::Integer64(LOOKAHEAD)).unwrap();
    let enabled = member.wait_for("time regulation", |c| matches!(c, Callback::TimeRegulationEnabled { .. }));
    assert!(matches!(enabled, Callback::TimeRegulationEnabled { time } if time == t(0)), "{enabled:?}");
    member.rti.enable_time_constrained().unwrap();
    let enabled =
        member.wait_for("time constrained", |c| matches!(c, Callback::TimeConstrainedEnabled { .. }));
    assert!(matches!(enabled, Callback::TimeConstrainedEnabled { time } if time == t(0)), "{enabled:?}");

    // The federation starts when every federate is regulating and constrained.
    seat.report.send((seat.index, Report::Ready)).unwrap();
    seat.gate.recv_timeout(WAIT).expect("the start of the federation");
    while member.now < END {
        member.step();
    }
    let entry = Entry::FinalState(member.state);
    member.journal.push(entry);

    // Nobody leaves before everyone has finished: a resignation deletes instances in receive order,
    // which would race with the timestamped messages the others have not received yet.
    let outcome = Outcome { journal: std::mem::take(&mut member.journal), handle };
    seat.report.send((seat.index, Report::Finished(outcome))).unwrap();
    seat.gate.recv_timeout(WAIT).expect("the end of the federation");
    member.rti.resign_federation_execution(ResignAction::DeleteObjectsThenDivest).unwrap();
    member.rti.disconnect().unwrap();
}

/// Something that differs at every call, for the pauses only.
fn entropy() -> u64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |elapsed| elapsed.as_nanos() as u64);
    mix(now ^ u64::from(std::process::id()))
}

/// The seed the pauses of every execution of a variant derive from: `MICRORTI_REPRO_SEED`, or drawn.
fn disorder_seed() -> u64 {
    match std::env::var("MICRORTI_REPRO_SEED") {
        Ok(value) => value.parse().expect("MICRORTI_REPRO_SEED is an unsigned 64-bit integer"),
        Err(_) => entropy(),
    }
}

/// How to play executions 0 to `run` of a variant again with the same disorder.
fn replay_hint(seed: u64, run: usize) -> String {
    format!("replay with MICRORTI_REPRO_SEED={seed} MICRORTI_REPRO_RUNS={}", run + 1)
}

/// Plays the scenario once against a new server and returns what each federate brought back. The join
/// order follows from `run`, the pauses from `seed` and `run`.
fn play(variant: Variant, seed: u64, run: usize) -> Vec<Outcome> {
    let server =
        RtiServer::start(ServerSettings::loopback(&[TransportKind::Tcp])).expect("start the RTI server");
    let address = server.local_endpoint(TransportKind::Tcp).expect("the TCP listener");
    let conductor = RtiAmbassador::new();
    let configuration = RtiConfiguration::new().with_rti_address(address.clone());
    conductor
        .connect_with_configuration(NullFederateAmbassador, CallbackModel::Evoked, &configuration)
        .expect("connect the conductor");
    let fom = FomModule::content("Reproducibility.xml", FOM);
    conductor.create_federation_execution_with_time(FEDERATION, &fom, "HLAinteger64Time").unwrap();

    // The join order: rotated by the number of the execution, reversed every other time.
    let mut order: Vec<usize> = (0..FEDERATES).map(|position| (position + run) % FEDERATES).collect();
    if run % 2 == 1 {
        order.reverse();
    }
    let turn = Arc::new((Mutex::new(0usize), Condvar::new()));
    let (report, reports) = mpsc::channel();
    let pauses = mix(seed ^ mix(run as u64 + 1));
    let mut gates = Vec::new();
    let mut threads = Vec::new();
    for index in 0..FEDERATES {
        let (open, gate) = mpsc::channel();
        gates.push(open);
        let seat = Seat {
            index,
            position: order.iter().position(|member| *member == index).expect("every federate joins"),
            variant,
            address: address.clone(),
            turn: Arc::clone(&turn),
            report: report.clone(),
            gate,
            disorder: mix(pauses ^ (index as u64 + 1)),
            slow: run % (FEDERATES + 1) == index,
        };
        let failure = report.clone();
        threads.push(thread::spawn(move || {
            if let Err(panic) = catch_unwind(AssertUnwindSafe(|| federate(seat))) {
                let _ = failure.send((index, Report::Failed));
                resume_unwind(panic);
            }
        }));
    }

    let mut outcomes: Vec<Option<Outcome>> = (0..FEDERATES).map(|_| None).collect();
    let mut failed = false;
    for phase in ["ready", "finished"] {
        let mut waiting = FEDERATES;
        while waiting > 0 && !failed {
            match reports.recv_timeout(WAIT) {
                Ok((_, Report::Ready)) => waiting -= 1,
                Ok((index, Report::Finished(outcome))) => {
                    outcomes[index] = Some(outcome);
                    waiting -= 1;
                }
                Ok((_, Report::Failed)) | Err(_) => failed = true,
            }
        }
        if failed {
            eprintln!("execution {run}: a federate failed or stalled before every federate was {phase}");
            break;
        }
        for gate in &gates {
            gate.send(()).unwrap();
        }
    }
    // Dropping the gates releases a federate that still waits, with an error.
    drop(gates);
    let mut panic = None;
    for joined in threads {
        if let Err(caught) = joined.join() {
            panic.get_or_insert(caught);
        }
    }
    if let Some(caught) = panic {
        eprintln!("execution {run} failed; {}", replay_hint(seed, run));
        resume_unwind(caught);
    }
    assert!(!failed, "execution {run} did not complete; {}", replay_hint(seed, run));
    conductor.destroy_federation_execution(FEDERATION).unwrap();
    conductor.disconnect().unwrap();
    server.shutdown();
    outcomes.into_iter().map(|outcome| outcome.expect("an outcome per federate")).collect()
}

fn runs() -> usize {
    match std::env::var("MICRORTI_REPRO_RUNS") {
        Ok(value) => value.parse().expect("MICRORTI_REPRO_RUNS is a number of executions"),
        Err(_) => DEFAULT_RUNS,
    }
}

/// What the journals of one execution hold, to check that the scenario exercises what it claims to.
struct Content {
    messages: usize,
    kinds: BTreeSet<&'static str>,
    /// Timestamps at which one federate received messages of several federates.
    shared_timestamps: usize,
    grants: usize,
    /// Updates stamped like the deletion of their instance and sent after it.
    late_updates: usize,
}

fn content(outcomes: &[Outcome]) -> Content {
    let mut content =
        Content { messages: 0, kinds: BTreeSet::new(), shared_timestamps: 0, grants: 0, late_updates: 0 };
    for outcome in outcomes {
        let mut sources: BTreeMap<i64, BTreeSet<&str>> = BTreeMap::new();
        for entry in &outcome.journal {
            match entry {
                Entry::Message(message) => {
                    content.messages += 1;
                    content.kinds.insert(message.kind);
                    let late = message.kind == "update" && message.values.ends_with("af");
                    content.late_updates += usize::from(late);
                    sources.entry(message.time).or_default().insert(&message.source);
                }
                Entry::Grant(_) => content.grants += 1,
                Entry::FinalState(_) => {}
            }
        }
        content.shared_timestamps += sources.values().filter(|federates| federates.len() > 1).count();
    }
    content
}

/// The scenario must be worth comparing: enough messages of every kind, and collisions exactly where
/// the variant wants them.
fn check_content(variant: Variant, outcomes: &[Outcome]) -> Content {
    let content = content(outcomes);
    assert!(content.messages >= 400, "only {} messages received", content.messages);
    assert_eq!(content.kinds, BTreeSet::from(["interaction", "removal", "update"]));
    match variant.stamps {
        Stamps::Distinct => assert_eq!(content.shared_timestamps, 0, "federates share timestamps"),
        Stamps::Colliding => {
            assert!(content.shared_timestamps >= 50, "{} collisions", content.shared_timestamps)
        }
    }
    assert!(content.late_updates >= 8, "{} updates stamped like a deletion", content.late_updates);
    for outcome in outcomes {
        assert_eq!(
            outcome.journal.iter().rev().nth(1),
            Some(&Entry::Grant(END)),
            "every federate reaches the end"
        );
    }
    content
}

/// The first line at which two journals differ, with what precedes it.
fn first_difference(reference: &[Entry], other: &[Entry]) -> String {
    let at =
        reference.iter().zip(other).position(|(a, b)| a != b).unwrap_or(reference.len().min(other.len()));
    let line = |journal: &[Entry], index: usize| journal.get(index).map_or("(end)".to_owned(), Entry::line);
    let before: String =
        (at.saturating_sub(3)..at).map(|index| format!("    {}\n", line(reference, index))).collect();
    format!(
        "entry {at} of {} and {}:\n{before}  - {}\n  + {}",
        reference.len(),
        other.len(),
        line(reference, at),
        line(other, at)
    )
}

/// Whether the RTI gave the federates other handles in some execution: the journals are compared by
/// name, so this is only reported.
fn handles_varied(executions: &[Vec<Outcome>]) -> bool {
    executions.iter().any(|execution| {
        execution.iter().zip(&executions[0]).any(|(outcome, reference)| outcome.handle != reference.handle)
    })
}

/// Writes every journal to the directory named by `MICRORTI_REPRO_DUMP`, one file per execution and
/// federate, to look into a difference.
fn dump(label: &str, executions: &[Vec<Outcome>]) {
    let Ok(directory) = std::env::var("MICRORTI_REPRO_DUMP") else { return };
    for (run, execution) in executions.iter().enumerate() {
        for (index, outcome) in execution.iter().enumerate() {
            let path = std::path::Path::new(&directory).join(format!("{label}-run{run}-F{index}.log"));
            std::fs::write(&path, text(&outcome.journal)).expect("write a journal");
        }
    }
}

/// Plays a variant whose journals must be identical byte for byte and compares them.
fn replay_identically(label: &str, variant: Variant) {
    let (runs, seed) = (runs(), disorder_seed());
    let executions: Vec<Vec<Outcome>> = (0..runs).map(|run| play(variant, seed, run)).collect();
    let content = check_content(variant, &executions[0]);
    dump(label, &executions);
    for (run, execution) in executions.iter().enumerate().skip(1) {
        for (index, (outcome, reference)) in execution.iter().zip(&executions[0]).enumerate() {
            assert!(
                text(&outcome.journal) == text(&reference.journal),
                "variant {label}: the journal of F{index} differs between execution 0 and execution {run} \
                 ({}), {}",
                replay_hint(seed, run),
                first_difference(&reference.journal, &outcome.journal)
            );
        }
    }
    println!(
        "variant {label}: {runs} executions, {FEDERATES} journals each, identical; {} messages, {} grants, \
         {} timestamps shared by several senders, {} updates stamped like a deletion; federate handles \
         varied: {}; seed {seed}",
        content.messages,
        content.grants,
        content.shared_timestamps,
        content.late_updates,
        handles_varied(&executions)
    );
}

/// Variant A: with timestamps that no two federates share, every federate receives the same messages
/// in the same order and is granted the same advances in every execution.
#[test]
fn distinct_timestamps_replay_identically() {
    replay_identically("A", Variant { stamps: Stamps::Distinct, sorted: false, fold: Fold::Ordered });
}

/// Variant B: with timestamps shared between federates, federates that sort what they received before
/// each grant by timestamp and content behave the same in every execution.
#[test]
fn colliding_timestamps_replay_identically_once_sorted() {
    replay_identically("B", Variant { stamps: Stamps::Colliding, sorted: true, fold: Fold::Ordered });
}

/// Variant C: without sorting, the messages of one timestamp may come in another order (8.1.4). The
/// set of messages at each timestamp and the grants are the same; the order is reported.
#[test]
fn colliding_timestamps_deliver_the_same_messages_at_each_timestamp() {
    let variant = Variant { stamps: Stamps::Colliding, sorted: false, fold: Fold::Commutative };
    let (runs, seed) = (runs(), disorder_seed());
    let executions: Vec<Vec<Outcome>> = (0..runs).map(|run| play(variant, seed, run)).collect();
    let content = check_content(variant, &executions[0]);
    let mut reordered_executions = 0;
    let mut reordered_journals = 0;
    for (run, execution) in executions.iter().enumerate().skip(1) {
        let mut reordered = 0;
        for (index, (outcome, reference)) in execution.iter().zip(&executions[0]).enumerate() {
            assert!(
                canonical(&outcome.journal) == canonical(&reference.journal),
                "variant C: F{index} did not receive the same messages at each timestamp in execution 0 and \
                 in execution {run} ({}), {}",
                replay_hint(seed, run),
                first_difference(&canonical(&reference.journal), &canonical(&outcome.journal))
            );
            reordered += usize::from(outcome.journal != reference.journal);
        }
        reordered_executions += usize::from(reordered > 0);
        reordered_journals += reordered;
    }
    println!(
        "variant C: {runs} executions, same messages at each timestamp in all; {} messages, {} timestamps \
         shared by several senders; order within a timestamp differed from execution 0 in \
         {reordered_executions} of {} executions ({reordered_journals} of {} journals); seed {seed}",
        content.messages,
        content.shared_timestamps,
        runs - 1,
        (runs - 1) * FEDERATES
    );
}

/// The experiment behind the limit: federates that collide on timestamps, do not sort and depend on the
/// order of arrival. Nothing is required of the journals; the number of executions that differ from the
/// first one is printed. Run with `--ignored --nocapture`.
#[test]
#[ignore = "an experiment that reports and asserts nothing about reproducibility"]
fn order_sensitive_federates_without_sorting_may_diverge() {
    let variant = Variant { stamps: Stamps::Colliding, sorted: false, fold: Fold::Ordered };
    let (runs, seed) = (runs(), disorder_seed());
    let executions: Vec<Vec<Outcome>> = (0..runs).map(|run| play(variant, seed, run)).collect();
    let diverged = executions
        .iter()
        .skip(1)
        .filter(|execution| {
            execution
                .iter()
                .zip(&executions[0])
                .any(|(outcome, reference)| outcome.journal != reference.journal)
        })
        .count();
    println!(
        "order-sensitive federates, no sorting: {diverged} of {} executions differ from execution 0; seed \
         {seed}",
        runs - 1
    );
}

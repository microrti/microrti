//! Hostile service requests generated in mass against the engine: whatever a federate sends that the
//! protobuf decoder accepts, `Rti::call` answers it with a response or an exception, never panics, never
//! takes long, and the RTI goes on serving.
//!
//! The requests are generated from the protobuf schema of Annex D (read with `protox`): every alternative
//! of `CallRequest`, every field filled now and then, with values drawn from what makes sense to the
//! engine (small handles, names of the Restaurant FOM, timestamps at the edges, FOM modules valid, damaged
//! or absent) and from what does not. Each case starts from a federation execution with three joined
//! federates and plays a sequence of such requests from them, from a connected federate that is not
//! joined and from a connection that is not connected, mixed with ticks, callback responses and lost
//! connections.
//!
//! The campaign uses the harness of `tests/fuzz/mod.rs` (`MICRORTI_FUZZ_ITERATIONS`, `MICRORTI_FUZZ_SEED`,
//! `MICRORTI_FUZZ_CASE`).

use crate::common;
use crate::fuzz;

use std::time::{Duration, Instant};

use common::*;
use fuzz::{Campaign, Rng, mutate};
use protox::prost::Message as _;
use protox::prost_reflect::{
    DescriptorPool, DynamicMessage, FieldDescriptor, Kind, MessageDescriptor, ReflectMessage, Value,
};

const PACKAGE: &str = "rti1516_2025.fedpro";

fn schema() -> DescriptorPool {
    let directory = concat!(env!("CARGO_MANIFEST_DIR"), "/../../proto");
    let mut compiler = protox::Compiler::new([directory]).expect("the protobuf directory");
    compiler
        .open_files(["datatypes.proto", "RTIambassador.proto", "FederateAmbassador.proto"])
        .expect("the protobuf files of Annex D");
    compiler.descriptor_pool()
}

const FEDERATIONS: [&str; 4] = ["Fuzz", "Other", "", "HLAfuzz"];
const FEDERATES: [&str; 6] = ["A", "B", "C", "D", "", "HLAa"];
const OBJECT_CLASSES: [&str; 12] = [
    "HLAobjectRoot",
    "HLAobjectRoot.Food",
    "Food.Drink.Soda",
    "HLAobjectRoot.Food.Drink.Soda",
    "Soda",
    "Employee.Waiter",
    "HLAobjectRoot.Employee",
    "HLAmanager.HLAfederate",
    "HLAobjectRoot.HLAmanager.HLAfederation",
    "Nope",
    "HLAobjectRoot.",
    ".",
];
const INTERACTION_CLASSES: [&str; 8] = [
    "HLAinteractionRoot",
    "HLAinteractionRoot.CustomerTransactions.FoodServed.MainCourseServed",
    "FoodServed",
    "CustomerTransactions.CustomerSeated",
    "HLAmanager.HLAfederate.HLAreport.HLAreportServiceInvocation",
    "HLAmanager.HLAfederate.HLAadjust.HLAsetTiming",
    "HLAmanager.HLAfederate.HLArequest.HLArequestPublications",
    "None",
];
const MEMBERS: [&str; 12] = [
    "Name",
    "NumberCups",
    "Flavor",
    "State",
    "HLAprivilegeToDeleteObject",
    "TemperatureOk",
    "AccuracyOk",
    "HLAfederateName",
    "HLAreportPeriod",
    "SodaFlavor",
    "ServerId",
    "x",
];
const OTHER_NAMES: [&str; 12] = [
    "HLAreliable",
    "HLAbestEffort",
    "HLAfloat64Time",
    "HLAinteger64Time",
    "Soup",
    "Soup2",
    "HLAsoup",
    "S",
    "P",
    "Q",
    "HLAstandardMIM",
    "RestaurantFOMmodule",
];
const URLS: [&str; 8] = [
    "",
    "no-such-module.xml",
    "file:///no/such/module.xml",
    "http://example.invalid/module.xml",
    "file://elsewhere/module.xml",
    concat!(env!("CARGO_MANIFEST_DIR"), "/../../fom/RestaurantFOMmodule-2025.xml"),
    concat!(env!("CARGO_MANIFEST_DIR"), "/../../fom"),
    "file:",
];

/// A FOM document: the Restaurant modules, damaged copies, the MIM, noise.
fn document(rng: &mut Rng) -> Vec<u8> {
    let base = match rng.below(4) {
        0 => RESTAURANT_FOM,
        1 => RESTAURANT_EXTENSION_FOM,
        2 => STANDARD_MIM,
        _ => {
            let len = rng.size(64);
            return rng.bytes(len);
        }
    };
    let mut bytes = base.to_vec();
    if rng.one_in(3) {
        mutate(rng, &mut bytes);
    }
    bytes
}

/// A string for a field, after its name.
fn string(rng: &mut Rng, field: &str) -> String {
    if rng.one_in(12) {
        let len = rng.size(24);
        return (0..len).map(|_| char::from_u32(rng.below(0x800) as u32).unwrap_or('?')).collect();
    }
    let field = field.to_ascii_lowercase();
    let pool: &[&str] = if field.contains("federation") {
        &FEDERATIONS
    } else if field.contains("federatename") {
        &FEDERATES
    } else if field.contains("federatetype") {
        &["test", "other", ""]
    } else if field.contains("objectclass") {
        &OBJECT_CLASSES
    } else if field.contains("interactionclass") {
        &INTERACTION_CLASSES
    } else if field == "url" {
        &URLS
    } else if field.contains("attribute") || field.contains("parameter") || field.contains("dimension") {
        &MEMBERS
    } else {
        &OTHER_NAMES
    };
    rng.pick(pool).to_string()
}

/// Handles seen in responses and callbacks, by message name (`ObjectInstanceHandle`...), the latest last.
type Pool = std::collections::BTreeMap<String, Vec<Vec<u8>>>;

/// Adds the handles inside `message` to the pool.
fn harvest(pool: &mut Pool, message: &DynamicMessage) {
    for (_, value) in message.fields() {
        harvest_value(pool, value);
    }
}

fn harvest_value(pool: &mut Pool, value: &Value) {
    match value {
        Value::Message(message) => {
            let name = message.descriptor().name().to_owned();
            if name.ends_with("Handle") {
                if let Some(data) = message.get_field_by_name("data")
                    && let Value::Bytes(bytes) = data.as_ref()
                {
                    let seen = pool.entry(name).or_default();
                    if !seen.iter().any(|known| known.as_slice() == bytes.as_ref()) {
                        seen.push(bytes.to_vec());
                        if seen.len() > 64 {
                            seen.remove(0);
                        }
                    }
                }
            } else {
                harvest(pool, message);
            }
        }
        Value::List(items) => items.iter().for_each(|item| harvest_value(pool, item)),
        _ => {}
    }
}

/// The wire form of a handle: one the RTI has handed out, or a small number of the right width.
fn handle(rng: &mut Rng, pool: &Pool, message: &str) -> Vec<u8> {
    if let Some(seen) = pool.get(message)
        && !seen.is_empty()
        && rng.one_in(2)
    {
        return rng.pick(seen).clone();
    }
    let width = match message {
        "ObjectInstanceHandle" | "RegionHandle" | "MessageRetractionHandle" => 8,
        _ => 4,
    };
    let value: u64 = match rng.below(10) {
        0 => rng.next_u64(),
        1 => u64::MAX,
        _ => rng.below(14) as u64,
    };
    let mut bytes = value.to_be_bytes()[8 - width..].to_vec();
    if rng.one_in(25) {
        let len = rng.size(10);
        bytes = rng.bytes(len);
    }
    bytes
}

/// A logical time or interval of `HLAfloat64Time` or `HLAinteger64Time`, or something else.
fn time(rng: &mut Rng) -> Vec<u8> {
    let float =
        [0.0, -0.0, 1.0, 2.5, 10.0, -1.0, 1e300, f64::MAX, f64::INFINITY, f64::NAN, f64::MIN_POSITIVE];
    let integer = [0i64, 1, 3, 10, -1, i64::MAX, i64::MIN, i64::MAX - 1];
    match rng.below(10) {
        0..=5 => rng.pick(&float).to_be_bytes().to_vec(),
        6 | 7 => rng.pick(&integer).to_be_bytes().to_vec(),
        8 => (rng.below(20) as f64).to_be_bytes().to_vec(),
        _ => {
            let len = rng.size(12);
            rng.bytes(len)
        }
    }
}

fn bytes_field(rng: &mut Rng, field: &str) -> Vec<u8> {
    match field {
        "content" => document(rng),
        "compressedModule" => {
            let len = rng.size(64);
            let mut archive = b"PK\x03\x04".to_vec();
            archive.extend(rng.bytes(len));
            archive
        }
        _ => {
            let len = rng.size(16);
            rng.bytes(len)
        }
    }
}

struct Generator {
    rng: Rng,
    pool: Pool,
}

impl Generator {
    fn message(&mut self, descriptor: &MessageDescriptor, depth: usize) -> DynamicMessage {
        let mut message = DynamicMessage::new(descriptor.clone());
        let name = descriptor.name();
        if name.ends_with("Handle") || name == "LogicalTime" || name == "LogicalTimeInterval" {
            let data = if name.ends_with("Handle") {
                handle(&mut self.rng, &self.pool, name)
            } else {
                time(&mut self.rng)
            };
            if !self.rng.one_in(40) {
                message.set_field_by_name("data", Value::Bytes(data.into()));
            }
            return message;
        }
        if depth > 8 {
            return message;
        }
        for oneof in descriptor.oneofs() {
            let fields: Vec<FieldDescriptor> = oneof.fields().collect();
            if fields.is_empty() || self.rng.one_in(20) {
                continue;
            }
            let field = fields[self.rng.below(fields.len())].clone();
            let value = self.value(&field, depth);
            message.set_field(&field, value);
        }
        for field in descriptor.fields() {
            if field.containing_oneof().is_some() || field.is_map() || self.rng.one_in(8) {
                continue;
            }
            let value = self.value(&field, depth);
            message.set_field(&field, value);
        }
        message
    }

    fn value(&mut self, field: &FieldDescriptor, depth: usize) -> Value {
        if field.is_list() {
            let count = match self.rng.below(8) {
                0 => 0,
                1 => self.rng.below(12),
                _ => self.rng.below(3) + 1,
            };
            return Value::List((0..count).map(|_| self.single(field, depth)).collect());
        }
        self.single(field, depth)
    }

    fn single(&mut self, field: &FieldDescriptor, depth: usize) -> Value {
        let rng = &mut self.rng;
        let small = rng.below(100);
        match field.kind() {
            Kind::Message(descriptor) => Value::Message(self.message(&descriptor, depth + 1)),
            Kind::Enum(descriptor) => {
                let numbers: Vec<i32> = descriptor.values().map(|value| value.number()).collect();
                if rng.one_in(15) {
                    Value::EnumNumber(*rng.pick(&[-1, 99, i32::MAX, i32::MIN]))
                } else {
                    Value::EnumNumber(*rng.pick(&numbers))
                }
            }
            Kind::String => Value::String(string(rng, field.name())),
            Kind::Bytes => Value::Bytes(bytes_field(rng, field.name()).into()),
            Kind::Bool => Value::Bool(rng.one_in(2)),
            Kind::Int32 | Kind::Sint32 | Kind::Sfixed32 => {
                Value::I32(*rng.pick(&[0, 1, 2, 5, -1, i32::MAX, i32::MIN, small as i32]))
            }
            Kind::Int64 | Kind::Sint64 | Kind::Sfixed64 => {
                Value::I64(*rng.pick(&[0, 1, 2, 5, -1, i64::MAX, i64::MIN, small as i64]))
            }
            Kind::Uint32 | Kind::Fixed32 => Value::U32(*rng.pick(&[0, 1, 2, 5, u32::MAX, small as u32])),
            Kind::Uint64 | Kind::Fixed64 => Value::U64(*rng.pick(&[0, 1, 2, 5, u64::MAX, small as u64])),
            Kind::Float => Value::F32(*rng.pick(&[0.0, 1.0, -1.0, 0.5, f32::NAN, f32::INFINITY, f32::MAX])),
            Kind::Double => Value::F64(*rng.pick(&[0.0, 1.0, -1.0, 0.5, f64::NAN, f64::INFINITY, 1e-300])),
        }
    }
}

/// One service request: generated from the schema, sometimes damaged at the octet level afterwards.
fn request(generator: &mut Generator, call_request: &MessageDescriptor) -> Option<proto::CallRequest> {
    let mut encoded = generator.message(call_request, 0).encode_to_vec();
    if generator.rng.one_in(10) {
        mutate(&mut generator.rng, &mut encoded);
    }
    proto::CallRequest::decode(encoded.as_slice()).ok()
}

/// The longest a single service invocation may take before it counts as a hang. Generous: the slowest
/// requests parse the whole MIM and Restaurant FOM, and the suite may run on a loaded machine.
const SLOW: Duration = Duration::from_secs(10);

fn callback_response(rng: &mut Rng) -> proto::CallbackResponse {
    use proto::callback_response::CallbackResponse as Answer;
    let answer = match rng.below(3) {
        0 => Some(Answer::CallbackSucceeded(proto::CallbackSucceeded {})),
        1 => Some(Answer::CallbackFailed(proto::ExceptionData {
            exception_name: "FederateInternalError".into(),
            details: "fuzz".into(),
        })),
        _ => None,
    };
    proto::CallbackResponse { callback_response: answer }
}

/// Calls a well-formed request that must succeed.
#[track_caller]
fn succeed<R: ServiceRequest>(rti: &mut Rti, conn: ConnId, request: R) {
    let response = rti.call(conn, proto::CallRequest { call_request: Some(request.into_call_request()) });
    let response = response.call_response.expect("a response");
    assert!(exception_of(&response).is_none(), "{response:?}");
}

#[test]
fn hostile_service_requests_never_panic_and_the_rti_goes_on() {
    let pool = schema();
    let call_request =
        pool.get_message_by_name(&format!("{PACKAGE}.CallRequest")).expect("CallRequest in the schema");
    let call_response =
        pool.get_message_by_name(&format!("{PACKAGE}.CallResponse")).expect("CallResponse in the schema");
    let callback_request = pool
        .get_message_by_name(&format!("{PACKAGE}.CallbackRequest"))
        .expect("CallbackRequest in the schema");
    let alternatives = call_request.oneofs().next().expect("the oneof of CallRequest").fields().count();
    assert!(alternatives > 150, "{alternatives} services in the schema");
    let mut answered = 0usize;
    let mut exceptions = 0usize;
    let mut slowest = Duration::ZERO;
    let report = Campaign::new("engine-calls", 60).run(|rng, _| {
        let mut generator = Generator { rng: Rng::new(rng.next_u64()), pool: Pool::new() };
        let mut rti = Rti::new(RtiConfig::default());
        rti.set_snapshot_store(Box::new(microrti_engine::MemorySnapshotStore::new()));
        // Three joined federates, a connected one and one that is not connected.
        let mut conns = Vec::new();
        for index in 0..5 {
            let conn = rti.open_connection_from(format!("10.0.0.{index}"));
            if index % 2 == 0 {
                rti.expect_callback_responses(conn);
            }
            if index < 4 {
                succeed(&mut rti, conn, proto::ConnectRequest {});
            }
            conns.push(conn);
        }
        let create = proto::CreateFederationExecutionWithModulesRequest {
            federation_name: "Fuzz".into(),
            fom_modules: Some(module_set([restaurant_module()])),
        };
        succeed(&mut rti, conns[0], create);
        for (index, name) in ["A", "B", "C"].into_iter().enumerate() {
            let join = proto::JoinFederationExecutionWithNameRequest {
                federate_name: name.into(),
                federate_type: "test".into(),
                federation_name: "Fuzz".into(),
            };
            succeed(&mut rti, conns[index], join);
        }
        let mut delivered = vec![0u64; conns.len()];
        let start = Instant::now();
        for step in 0..150 {
            let conn = conns[generator.rng.below(conns.len())];
            match generator.rng.below(40) {
                0 => rti.tick(start + Duration::from_millis(step * 250)),
                1 => {
                    let index = conns.iter().position(|c| *c == conn).expect("a connection");
                    let position = match generator.rng.below(3) {
                        0 => generator.rng.next_u64(),
                        _ => delivered[index].saturating_sub(generator.rng.below(3) as u64),
                    };
                    rti.callback_response(conn, position, callback_response(&mut generator.rng));
                }
                2 if generator.rng.one_in(4) => rti.connection_lost(conn, "fuzz"),
                _ => {
                    let Some(request) = request(&mut generator, &call_request) else { continue };
                    let started = Instant::now();
                    let response = rti.call(conn, request);
                    slowest = slowest.max(started.elapsed());
                    if let Ok(dynamic) =
                        DynamicMessage::decode(call_response.clone(), response.encode_to_vec().as_slice())
                    {
                        harvest(&mut generator.pool, &dynamic);
                    }
                    let response = response.call_response.expect("a response with content");
                    answered += 1;
                    exceptions += usize::from(exception_of(&response).is_some());
                }
            }
            for ready in rti.take_ready() {
                let index = conns.iter().position(|c| *c == ready).expect("a connection of the case");
                let callbacks = rti.take_callbacks(ready);
                delivered[index] += callbacks.len() as u64;
                for callback in callbacks {
                    let encoded = callback.encode_to_vec();
                    if let Ok(dynamic) = DynamicMessage::decode(callback_request.clone(), encoded.as_slice())
                    {
                        harvest(&mut generator.pool, &dynamic);
                    }
                }
            }
        }
        assert!(slowest < SLOW, "a service took {slowest:?}");
        // The RTI still serves: a new federate connects, creates and joins, then everyone leaves.
        let fresh = rti.open_connection();
        succeed(&mut rti, fresh, proto::ConnectRequest {});
        let create = proto::CreateFederationExecutionWithModulesRequest {
            federation_name: "Afterwards".into(),
            fom_modules: Some(module_set([restaurant_module()])),
        };
        succeed(&mut rti, fresh, create);
        let join = proto::JoinFederationExecutionWithNameRequest {
            federate_name: "Z".into(),
            federate_type: "test".into(),
            federation_name: "Afterwards".into(),
        };
        succeed(&mut rti, fresh, join);
        for conn in conns.into_iter().chain([fresh]) {
            rti.connection_lost(conn, "end of the case");
            rti.close_connection(conn);
        }
    });
    eprintln!(
        "engine-calls: {answered} requests answered, {exceptions} with an exception, slowest {slowest:?}"
    );
    if report.cases >= 30 {
        // Most requests get past decoding, and a fair share is accepted by the engine.
        assert!(answered > report.cases as usize * 100, "{answered} requests answered");
        assert!(exceptions < answered * 98 / 100, "{exceptions} of {answered} requests refused");
    }
}

// --- saved federation states read back -------------------------------------------------------------------

/// A federation execution with some state to save: two federates, a published and subscribed class with
/// a registered and updated instance, an interaction class, a pending point; saved under the label `S`. Returns the federates and the bytes of the save.
fn saved_federation(rti: &TestRti) -> ([TestFederate; 2], Vec<u8>) {
    let [a, b] = rti.restaurant("F");
    let soda = a.publish("Food.Drink.Soda", &["NumberCups", "Flavor"]);
    let cups = a.attribute(soda, "NumberCups");
    b.subscribe("Food.Drink", &["NumberCups"]);
    let instance = a.register_named("Food.Drink.Soda", "soda-1");
    a.update(instance, &[(cups, "3")], "before");
    a.publish_interaction("CustomerTransactions.FoodServed");
    b.subscribe_interaction("CustomerTransactions");
    a.call_ok(proto::RegisterFederationSynchronizationPointRequest {
        synchronization_point_label: "P".into(),
        user_supplied_tag: Bytes::new(),
    });
    a.callbacks();
    b.callbacks();
    a.call_ok(proto::RequestFederationSaveRequest { label: "S".into() });
    for federate in [&a, &b] {
        federate.call_ok(proto::FederateSaveBegunRequest {});
        federate.call_ok(proto::FederateSaveCompleteRequest {});
    }
    a.callbacks();
    b.callbacks();
    let bytes = rti
        .with_rti(|rti| rti.snapshot_store().load("F", "S"))
        .expect("the store answers")
        .expect("the save is stored");
    ([a, b], bytes)
}

/// A damaged copy of a save, and whether its checksum was computed again after the damage. Mostly its body
/// (the magic and the format version kept, so that decoding gets somewhere) with a new checksum, as a
/// deliberate edit would leave it: the checksum is no defence against that, so the decoding and the
/// restore of a hostile state must hold on their own. Sometimes the same damage without a new checksum,
/// sometimes its envelope too, sometimes another file altogether.
fn damaged_save(rng: &mut Rng, good: &[u8]) -> (Vec<u8>, bool) {
    const ENVELOPE: usize = 9;
    const CHECKSUM: usize = 4;
    let covered = &good[..good.len() - CHECKSUM];
    let (damaged, resealed) = match rng.below(10) {
        0 => {
            let mut bytes = covered.to_vec();
            mutate(rng, &mut bytes);
            (bytes, rng.one_in(2))
        }
        1 => {
            let len = rng.size(64);
            return (rng.bytes(len), false);
        }
        _ => {
            let mut body = covered[ENVELOPE..].to_vec();
            // Mostly octets replaced in place, which keep every length and let decoding go deep.
            for _ in 0..rng.below(4) + 1 {
                if rng.one_in(3) {
                    mutate(rng, &mut body);
                } else if !body.is_empty() {
                    let at = rng.below(body.len());
                    let random = rng.next_u64() as u8;
                    body[at] = *rng.pick(&[0, 1, 2, 0x7f, 0x80, 0xff, random]);
                }
            }
            let mut bytes = covered[..ENVELOPE].to_vec();
            bytes.extend(body);
            (bytes, !rng.one_in(4))
        }
    };
    if resealed {
        (resealed_save(&damaged), true)
    } else {
        let mut bytes = damaged;
        bytes.extend_from_slice(&good[good.len() - CHECKSUM..]);
        (bytes, false)
    }
}

#[test]
fn damaged_saves_are_refused_or_restored_and_the_rti_goes_on() {
    let pool = schema();
    let call_request = pool.get_message_by_name(&format!("{PACKAGE}.CallRequest")).expect("CallRequest");
    let call_response = pool.get_message_by_name(&format!("{PACKAGE}.CallResponse")).expect("CallResponse");
    let (mut refused, mut restored, mut unsealed) = (0usize, 0usize, 0usize);
    let report = Campaign::new("engine-saves", 60).run(|rng, _| {
        let rti = TestRti::new();
        let ([a, b], good) = saved_federation(&rti);
        // Now and then the intact save, which must be restored: the witness that restores do happen.
        let intact = rng.one_in(10);
        let (bytes, resealed) = if intact { (good.clone(), true) } else { damaged_save(rng, &good) };
        rti.with_rti(|rti| rti.snapshot_store_mut().store("F", "S", &bytes)).expect("stored");
        // The restore: refused at once (4.28), or begun; then every federate completes its part.
        let requester = if rng.one_in(2) { &a } else { &b };
        requester.call_message(proto::CallRequest {
            call_request: Some(
                proto::RequestFederationRestoreRequest { label: "S".into() }.into_call_request(),
            ),
        });
        let mut told = requester.callbacks();
        if told.iter().any(|callback| matches!(callback, Callback::InitiateFederateRestore(_))) {
            for federate in [&a, &b] {
                federate.call_message(proto::CallRequest {
                    call_request: Some(proto::FederateRestoreCompleteRequest {}.into_call_request()),
                });
            }
            told.extend(requester.callbacks());
        }
        // Refused at once (4.28) or after the confirmation (`RTI_UNABLE_TO_RESTORE`), or restored.
        if told.iter().any(|callback| matches!(callback, Callback::FederationRestored(_))) {
            restored += 1;
        } else {
            assert!(!intact, "the intact save was not restored: {told:?}");
            refused += 1;
        }
        // Damage left without a new checksum is refused at once (4.28), and the reason says why.
        if !resealed && bytes != good {
            unsealed += 1;
            let accepted =
                |callback: &Callback| matches!(callback, Callback::RequestFederationRestoreSucceeded(_));
            assert!(!told.iter().any(accepted), "a damaged save was accepted: {told:?}");
            let reason = rti.with_rti(|rti| rti.restore_error(requester.id()).map(str::to_owned));
            let reason = reason.expect("a reason");
            assert!(reason.starts_with("not a readable snapshot: "), "{reason}");
        }
        a.callbacks();
        b.callbacks();
        // Whatever was restored is used: services of every kind from both federates.
        let mut generator = Generator { rng: Rng::new(rng.next_u64()), pool: Pool::new() };
        for _ in 0..60 {
            let federate = if generator.rng.one_in(2) { &a } else { &b };
            let Some(request) = request(&mut generator, &call_request) else { continue };
            let response = federate.call_message(request);
            assert!(response.call_response.is_some(), "a response without content");
            if let Ok(dynamic) =
                DynamicMessage::decode(call_response.clone(), response.encode_to_vec().as_slice())
            {
                harvest(&mut generator.pool, &dynamic);
            }
            for callback in federate.callbacks() {
                let _ = callback;
            }
            if generator.rng.one_in(20) {
                rti.tick();
            }
        }
        for federate in [&a, &b] {
            federate.lose("end of the case");
            federate.close();
        }
    });
    eprintln!(
        "engine-saves: {refused} damaged saves refused ({unsealed} without a new checksum), {restored} restored, of {}",
        report.cases
    );
    if report.cases >= 50 {
        // Both ends are reached: damage that is detected, and damage that decodes.
        assert!(
            refused > report.cases as usize / 10 && restored > 0 && unsealed > 0,
            "{refused} refused, {restored} restored, {unsealed} without a new checksum"
        );
    }
}

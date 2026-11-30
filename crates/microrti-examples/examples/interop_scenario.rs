//! A self-checking scenario that two federates of this client play against any HLA 4 RTI reached over
//! the Federate Protocol: federation management, declaration, object, ownership, time and data
//! distribution management, synchronization points, save and restore.
//!
//! Usage: `cargo run -p microrti-examples --example interop_scenario -- --rti tcp://HOST:PORT`
//!
//! One line `STEP <name> OK|FAIL <detail>` per step, then `RESULT PASS|FAIL ok=<n> failed=<n>`. A failed
//! step does not stop the scenario: the steps after it run as far as they can, so that one run shows
//! every disagreement with the RTI. The exit status is 0 when every step passed.
//!
//! With `--probes` the program does not check anything: it joins the same two federates and prints one
//! line `PROBE <name> <what the RTI did>` for points the standard leaves to the RTI (management object
//! model, delivery order at equal timestamps), so that two RTIs can be compared.
//!
//! The scenario only uses services and callbacks of IEEE 1516.1-2025 and never looks into a handle. Where
//! the standard leaves the behaviour of the RTI open, the step reports what it saw in its detail instead
//! of failing.

use std::collections::VecDeque;
use std::process::ExitCode;
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail, ensure};
use clap::Parser;
use microrti_client::{
    AttributeHandle, AttributeHandleSet, AttributeHandleValueMap, Callback, CallbackFn, CallbackModel,
    DimensionHandle, DimensionHandleSet, ExceptionKind, FederateHandle, FomModule, InteractionClassHandle,
    LogicalTime, LogicalTimeInterval, ObjectClassHandle, ObjectInstanceHandle, OrderType, ParameterHandle,
    ParameterHandleValueMap, RangeBounds, RegionHandleSet, ResignAction, RtiAmbassador, TimeKind,
    decode_hla_unicode_string, encode_hla_unicode_string,
};
use microrti_examples::session::{ConnectOptions, hex};

/// The FOM module of the scenario (`fom/Interop.xml`).
const INTEROP_FOM: &str = include_str!("../fom/Interop.xml");

const TRACK: &str = "HLAobjectRoot.Track";
const NOTE: &str = "HLAinteractionRoot.Note";
const TICK: &str = "HLAinteractionRoot.Tick";
const ZONED: &str = "HLAinteractionRoot.Zoned";
const TRACK_NAME: &str = "interop-track";
const SYNC_LABEL: &str = "interop-sync";
const SAVE_LABEL: &str = "interop-save";

#[derive(Parser, Debug)]
#[command(about = "Plays a self-checking two-federate scenario against an HLA 4 RTI")]
struct Options {
    #[command(flatten)]
    connect: ConnectOptions,

    /// Name of the federation execution the scenario creates and destroys
    #[arg(long, default_value = "InteropScenario")]
    federation: String,

    /// FOM module file to use instead of the built-in one; it must define the same names
    #[arg(long, value_name = "FILE")]
    fom: Option<std::path::PathBuf>,

    /// How long to wait for a callback of the RTI, in seconds
    #[arg(long, default_value_t = 20.0)]
    timeout: f64,

    /// Steps to leave out, by name (may be repeated), for example --skip save --skip restore
    #[arg(long, value_name = "STEP")]
    skip: Vec<String>,

    /// Instead of the scenario, show what the RTI does where the standard leaves it a choice
    #[arg(long)]
    probes: bool,
}

/// One federate of the scenario: its RTI ambassador and the callbacks not consumed yet, in order.
struct Fed {
    name: &'static str,
    rti: RtiAmbassador,
    incoming: Receiver<Callback>,
    pending: VecDeque<Callback>,
    timeout: Duration,
}

impl Fed {
    fn connect(name: &'static str, options: &Options) -> Result<Fed> {
        let (sender, incoming) = mpsc::channel();
        let ambassador = CallbackFn::new(move |callback: Callback| {
            let _ = sender.send(callback);
            Ok(())
        });
        let rti = RtiAmbassador::new();
        rti.connect_with_configuration(ambassador, CallbackModel::Evoked, &options.connect.configuration())
            .with_context(|| format!("{name}: Connect"))?;
        let timeout = Duration::from_secs_f64(options.timeout);
        Ok(Fed { name, rti, incoming, pending: VecDeque::new(), timeout })
    }

    /// Moves what the RTI has sent into `pending`, waiting for at most `wait` when nothing is there.
    fn pump(&mut self, wait: Duration) -> Result<()> {
        self.rti.evoke_callback(wait).with_context(|| format!("{}: Evoke Callback", self.name))?;
        while let Ok(callback) = self.incoming.try_recv() {
            if let Callback::ConnectionLost { fault_description } = &callback {
                bail!("{}: connection lost: {fault_description}", self.name);
            }
            self.pending.push_back(callback);
        }
        Ok(())
    }

    /// The first callback `pick` accepts, in the order of arrival; the others stay for later steps.
    fn expect<T>(&mut self, what: &str, mut pick: impl FnMut(&Callback) -> Option<T>) -> Result<T> {
        let deadline = Instant::now() + self.timeout;
        let mut scanned = 0;
        loop {
            while scanned < self.pending.len() {
                if let Some(found) = pick(&self.pending[scanned]) {
                    self.pending.remove(scanned);
                    return Ok(found);
                }
                scanned += 1;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                bail!("{}: no {what} within {} s", self.name, self.timeout.as_secs_f32());
            }
            self.pump(left.min(Duration::from_millis(50)))?;
        }
    }

    /// Every callback `pick` accepts that is there or arrives within `window`, in the order of arrival.
    fn collect<T>(
        &mut self,
        window: Duration,
        mut pick: impl FnMut(&Callback) -> Option<T>,
    ) -> Result<Vec<T>> {
        let deadline = Instant::now() + window;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            self.pump(left.min(Duration::from_millis(50)))?;
        }
        let mut found = Vec::new();
        let mut index = 0;
        while index < self.pending.len() {
            match pick(&self.pending[index]) {
                Some(value) => {
                    self.pending.remove(index);
                    found.push(value);
                }
                None => index += 1,
            }
        }
        Ok(found)
    }

    /// Fails when a callback `pick` accepts is there or arrives within `quiet`.
    fn expect_none(&mut self, what: &str, quiet: Duration, pick: impl Fn(&Callback) -> bool) -> Result<()> {
        let deadline = Instant::now() + quiet;
        loop {
            ensure!(!self.pending.iter().any(&pick), "{}: unexpected {what}", self.name);
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(());
            }
            self.pump(left.min(Duration::from_millis(50)))?;
        }
    }
}

/// The handles both federates use. Handles of one federation execution are the same for every federate
/// of this client because both get them from the RTI by name: each federate still asks for its own.
#[derive(Clone)]
struct Handles {
    track: ObjectClassHandle,
    position: AttributeHandle,
    label: AttributeHandle,
    note: InteractionClassHandle,
    note_text: ParameterHandle,
    tick: InteractionClassHandle,
    tick_text: ParameterHandle,
    zoned: InteractionClassHandle,
    zoned_text: ParameterHandle,
    zone: DimensionHandle,
}

impl Handles {
    fn of(rti: &RtiAmbassador) -> Result<Handles> {
        let track = rti.get_object_class_handle(TRACK)?;
        let note = rti.get_interaction_class_handle(NOTE)?;
        let tick = rti.get_interaction_class_handle(TICK)?;
        let zoned = rti.get_interaction_class_handle(ZONED)?;
        Ok(Handles {
            position: rti.get_attribute_handle(&track, "Position")?,
            label: rti.get_attribute_handle(&track, "Label")?,
            note_text: rti.get_parameter_handle(&note, "Text")?,
            tick_text: rti.get_parameter_handle(&tick, "Text")?,
            zoned_text: rti.get_parameter_handle(&zoned, "Text")?,
            zone: rti.get_dimension_handle("Zone")?,
            track,
            note,
            tick,
            zoned,
        })
    }

    fn both_attributes(&self) -> AttributeHandleSet {
        AttributeHandleSet::from([self.position.clone(), self.label.clone()])
    }
}

/// Everything the steps share. A value a failed step could not produce stays `None`, and the steps
/// that need it fail with a message that says so.
#[derive(Default)]
struct State {
    a: Option<Fed>,
    b: Option<Fed>,
    a_handle: Option<FederateHandle>,
    b_handle: Option<FederateHandle>,
    a_handles: Option<Handles>,
    b_handles: Option<Handles>,
    /// The object instance as A and as B know it.
    a_track: Option<ObjectInstanceHandle>,
    b_track: Option<ObjectInstanceHandle>,
    saved: bool,
}

fn missing(what: &str) -> anyhow::Error {
    anyhow!("skipped: no {what} (an earlier step failed)")
}

impl State {
    fn feds(&mut self) -> Result<(&mut Fed, &mut Fed)> {
        match (self.a.as_mut(), self.b.as_mut()) {
            (Some(a), Some(b)) => Ok((a, b)),
            _ => Err(missing("connection")),
        }
    }

    fn handles(&self) -> Result<(Handles, Handles)> {
        match (&self.a_handles, &self.b_handles) {
            (Some(a), Some(b)) => Ok((a.clone(), b.clone())),
            _ => Err(missing("handles")),
        }
    }

    fn tracks(&self) -> Result<(ObjectInstanceHandle, ObjectInstanceHandle)> {
        match (&self.a_track, &self.b_track) {
            (Some(a), Some(b)) => Ok((a.clone(), b.clone())),
            _ => Err(missing("object instance")),
        }
    }
}

fn text(value: &str) -> microrti_client::Bytes {
    encode_hla_unicode_string(value)
}

fn read(value: Option<&microrti_client::Bytes>) -> String {
    match value.map(|octets| decode_hla_unicode_string(octets)) {
        Some(Ok(text)) => text,
        Some(Err(_)) => "<undecodable>".to_owned(),
        None => "<absent>".to_owned(),
    }
}

fn float(time: f64) -> LogicalTime {
    LogicalTime::Float64(time)
}

// ---- The steps ----

fn connect(state: &mut State, options: &Options) -> Result<String> {
    state.a = Some(Fed::connect("A", options)?);
    state.b = Some(Fed::connect("B", options)?);
    let (a, _) = state.feds()?;
    Ok(format!("two connections, {}", a.rti.hla_version()))
}

fn create(state: &mut State, options: &Options) -> Result<String> {
    let module = match &options.fom {
        Some(path) => FomModule::file(path),
        None => FomModule::content("Interop.xml", INTEROP_FOM),
    };
    let (a, _) = state.feds()?;
    // A federation execution left by an interrupted run is in the way: remove it when it is empty.
    let leftover = match a.rti.destroy_federation_execution(&options.federation) {
        Ok(()) => " (destroyed a leftover first)",
        Err(error) if error.kind == ExceptionKind::FederationExecutionDoesNotExist => "",
        Err(error) => return Err(anyhow!(error).context("Destroy Federation Execution of a leftover")),
    };
    a.rti.create_federation_execution_with_time(&options.federation, &module, "HLAfloat64Time")?;
    let again = a.rti.create_federation_execution_with_time(&options.federation, &module, "HLAfloat64Time");
    match again {
        Err(error) if error.kind == ExceptionKind::FederationExecutionAlreadyExists => {}
        Err(error) => {
            bail!("second create raised {} instead of FederationExecutionAlreadyExists", error.kind)
        }
        Ok(()) => bail!("second create of the same federation execution succeeded"),
    }
    Ok(format!("created, second create refused{leftover}"))
}

fn list(state: &mut State, options: &Options) -> Result<String> {
    let (_, b) = state.feds()?;
    b.rti.list_federation_executions()?;
    let federation = options.federation.clone();
    let time = b.expect("Report Federation Executions", |callback| match callback {
        Callback::ReportFederationExecutions { report } => Some(
            report
                .iter()
                .find(|entry| entry.federation_execution_name == federation)
                .map(|entry| entry.logical_time_implementation_name.clone()),
        ),
        _ => None,
    })?;
    let time = time.context("the federation execution is not in the report")?;
    ensure!(time == "HLAfloat64Time", "logical time implementation reported as '{time}'");
    Ok(format!("listed with {time}"))
}

fn join(state: &mut State, options: &Options) -> Result<String> {
    let (a, b) = state.feds()?;
    let joined_a =
        a.rti.join_federation_execution_with_name("interop-a", "InteropFederate", &options.federation)?;
    let joined_b =
        b.rti.join_federation_execution_with_name("interop-b", "InteropFederate", &options.federation)?;
    ensure!(joined_a.federate_handle != joined_b.federate_handle, "both federates got the same handle");
    ensure!(joined_a.time_kind == TimeKind::Float64, "time representation is {}", joined_a.time_kind);
    let seen = a.rti.get_federate_handle("interop-b")?;
    ensure!(seen == joined_b.federate_handle, "Get Federate Handle of B differs from B's join result");
    let name = b.rti.get_federate_name(&joined_a.federate_handle)?;
    ensure!(name == "interop-a", "Get Federate Name of A gives '{name}'");
    let detail = format!(
        "A={} B={} time={}",
        joined_a.federate_handle, joined_b.federate_handle, joined_a.logical_time_implementation_name
    );
    state.a_handle = Some(joined_a.federate_handle);
    state.b_handle = Some(joined_b.federate_handle);
    Ok(detail)
}

fn handles(state: &mut State, _: &Options) -> Result<String> {
    let (a, b) = state.feds()?;
    let of_a = Handles::of(&a.rti)?;
    let of_b = Handles::of(&b.rti)?;
    ensure!(
        of_a.track == of_b.track && of_a.position == of_b.position,
        "the federates got different handles"
    );
    let class_name = a.rti.get_object_class_name(&of_a.track)?;
    ensure!(class_name == TRACK, "Get Object Class Name gives '{class_name}'");
    let attribute_name = a.rti.get_attribute_name(&of_a.track, &of_a.label)?;
    ensure!(attribute_name == "Label", "Get Attribute Name gives '{attribute_name}'");
    let interaction_name = a.rti.get_interaction_class_name(&of_a.tick)?;
    ensure!(interaction_name == TICK, "Get Interaction Class Name gives '{interaction_name}'");
    let parameter_name = a.rti.get_parameter_name(&of_a.note, &of_a.note_text)?;
    ensure!(parameter_name == "Text", "Get Parameter Name gives '{parameter_name}'");
    let upper = a.rti.get_dimension_upper_bound(&of_a.zone)?;
    ensure!(upper == 100, "upper bound of dimension Zone is {upper}");
    match a.rti.get_object_class_handle("HLAobjectRoot.NoSuchClass") {
        Err(error) if error.kind == ExceptionKind::NameNotFound => {}
        other => bail!("an unknown class name gives {other:?} instead of NameNotFound"),
    }
    let detail = format!("class {} attribute {} interaction {}", of_a.track, of_a.position, of_a.note);
    state.a_handles = Some(of_a);
    state.b_handles = Some(of_b);
    Ok(detail)
}

fn declare(state: &mut State, _: &Options) -> Result<String> {
    let (ha, hb) = state.handles()?;
    let (a, b) = state.feds()?;
    for (fed, h) in [(&*a, &ha), (&*b, &hb)] {
        fed.rti.publish_object_class_attributes(&h.track, &h.both_attributes())?;
        fed.rti.subscribe_object_class_attributes(&h.track, &h.both_attributes())?;
        for class in [&h.note, &h.tick] {
            fed.rti.publish_interaction_class(class)?;
            fed.rti.subscribe_interaction_class(class)?;
        }
        fed.rti.publish_interaction_class(&h.zoned)?;
    }
    Ok("object class and three interaction classes published, two subscribed".to_owned())
}

fn reserve_name(state: &mut State, _: &Options) -> Result<String> {
    let (a, b) = state.feds()?;
    a.rti.reserve_object_instance_name(TRACK_NAME)?;
    a.expect("Object Instance Name Reservation Succeeded", |callback| match callback {
        Callback::ObjectInstanceNameReservationSucceeded { object_instance_name } => {
            (object_instance_name == TRACK_NAME).then_some(())
        }
        _ => None,
    })?;
    b.rti.reserve_object_instance_name(TRACK_NAME)?;
    b.expect("Object Instance Name Reservation Failed", |callback| match callback {
        Callback::ObjectInstanceNameReservationFailed { object_instance_name } => {
            (object_instance_name == TRACK_NAME).then_some(())
        }
        _ => None,
    })?;
    match a.rti.reserve_object_instance_name("HLAreserved") {
        Err(error) if error.kind == ExceptionKind::IllegalName => {}
        other => bail!("reserving a name that starts with HLA gives {other:?} instead of IllegalName"),
    }
    Ok("reserved by A, refused to B, HLA prefix illegal".to_owned())
}

fn register(state: &mut State, _: &Options) -> Result<String> {
    let (ha, hb) = state.handles()?;
    let a_handle = state.a_handle.clone();
    let (a, b) = state.feds()?;
    let track = a.rti.register_object_instance_with_name(&ha.track, TRACK_NAME)?;
    let (seen, producer) = b.expect("Discover Object Instance", |callback| match callback {
        Callback::DiscoverObjectInstance {
            object_instance,
            object_class,
            object_instance_name,
            producing_federate,
        } if object_instance_name == TRACK_NAME && *object_class == hb.track => {
            Some((object_instance.clone(), producing_federate.clone()))
        }
        _ => None,
    })?;
    let by_name = b.rti.get_object_instance_handle(TRACK_NAME)?;
    ensure!(by_name == seen, "Get Object Instance Handle differs from the discovered handle");
    let class = b.rti.get_known_object_class_handle(&seen)?;
    ensure!(class == hb.track, "known class of the discovered instance is not Track");
    let producer_known = Some(&producer) == a_handle.as_ref();
    let detail = format!(
        "instance {track} discovered by B, producing federate {}",
        if producer_known { "is A" } else { "is not A" }
    );
    state.a_track = Some(track);
    state.b_track = Some(seen);
    Ok(detail)
}

fn update(state: &mut State, _: &Options) -> Result<String> {
    let (ha, hb) = state.handles()?;
    let (a_track, b_track) = state.tracks()?;
    let (a, b) = state.feds()?;
    let values =
        AttributeHandleValueMap::from([(ha.position.clone(), text("p1")), (ha.label.clone(), text("l1"))]);
    a.rti.update_attribute_values(&a_track, &values, b"tag-update")?;
    let (position, label, tag) =
        b.expect("Reflect Attribute Values", |callback| match callback {
            Callback::ReflectAttributeValues {
                object_instance, attribute_values, user_supplied_tag, ..
            } if *object_instance == b_track => Some((
                read(attribute_values.get(&hb.position)),
                read(attribute_values.get(&hb.label)),
                user_supplied_tag.clone(),
            )),
            _ => None,
        })?;
    ensure!(position == "p1" && label == "l1", "reflected Position='{position}' Label='{label}'");
    ensure!(&tag[..] == b"tag-update", "reflected tag is {tag:?}");
    Ok("two attribute values and the tag reflected".to_owned())
}

fn provide(state: &mut State, _: &Options) -> Result<String> {
    let (ha, hb) = state.handles()?;
    let (a_track, b_track) = state.tracks()?;
    let (a, b) = state.feds()?;
    b.rti.request_instance_attribute_value_update(
        &b_track,
        &AttributeHandleSet::from([hb.label.clone()]),
        b"tag-request",
    )?;
    let tag = a.expect("Provide Attribute Value Update", |callback| match callback {
        Callback::ProvideAttributeValueUpdate { object_instance, attributes, user_supplied_tag }
            if *object_instance == a_track && attributes.contains(&ha.label) =>
        {
            Some(user_supplied_tag.clone())
        }
        _ => None,
    })?;
    ensure!(&tag[..] == b"tag-request", "tag of the request arrives as {tag:?}");
    a.rti.update_attribute_values(
        &a_track,
        &AttributeHandleValueMap::from([(ha.label.clone(), text("l2"))]),
        b"",
    )?;
    let label = b.expect("Reflect Attribute Values", |callback| match callback {
        Callback::ReflectAttributeValues { object_instance, attribute_values, .. }
            if *object_instance == b_track =>
        {
            Some(read(attribute_values.get(&hb.label)))
        }
        _ => None,
    })?;
    ensure!(label == "l2", "reflected Label='{label}'");
    Ok("request reached the owner, the answer reached the requester".to_owned())
}

fn receive_note(fed: &mut Fed, h: &Handles) -> Result<(String, microrti_client::Bytes)> {
    fed.expect("Receive Interaction", |callback| match callback {
        Callback::ReceiveInteraction { interaction_class, parameter_values, user_supplied_tag, .. }
            if *interaction_class == h.note =>
        {
            Some((read(parameter_values.get(&h.note_text)), user_supplied_tag.clone()))
        }
        _ => None,
    })
}

fn interaction(state: &mut State, _: &Options) -> Result<String> {
    let (ha, hb) = state.handles()?;
    let (a, b) = state.feds()?;
    a.rti.send_interaction(
        &ha.note,
        &ParameterHandleValueMap::from([(ha.note_text.clone(), text("from A"))]),
        b"tag-note",
    )?;
    let (said, tag) = receive_note(b, &hb)?;
    ensure!(said == "from A" && &tag[..] == b"tag-note", "B received '{said}' with tag {tag:?}");
    b.rti.send_interaction(
        &hb.note,
        &ParameterHandleValueMap::from([(hb.note_text.clone(), text("from B"))]),
        b"",
    )?;
    let (said, _) = receive_note(a, &ha)?;
    ensure!(said == "from B", "A received '{said}'");
    // 6.12: the sender does not receive its own interaction.
    a.expect_none("Receive Interaction of its own interaction", Duration::from_millis(300), |callback| {
        matches!(callback, Callback::ReceiveInteraction { interaction_class, .. } if *interaction_class == ha.note)
    })?;
    Ok("both directions, parameter and tag intact, no echo to the sender".to_owned())
}

fn acquired(fed: &mut Fed, track: &ObjectInstanceHandle, attribute: &AttributeHandle) -> Result<()> {
    fed.expect("Attribute Ownership Acquisition Notification", |callback| match callback {
        Callback::AttributeOwnershipAcquisitionNotification {
            object_instance, secured_attributes, ..
        } if object_instance == track && secured_attributes.contains(attribute) => Some(()),
        _ => None,
    })
}

fn ownership_divest(state: &mut State, _: &Options) -> Result<String> {
    let (ha, hb) = state.handles()?;
    let (a_track, b_track) = state.tracks()?;
    let (a, b) = state.feds()?;
    ensure!(
        a.rti.is_attribute_owned_by_federate(&a_track, &ha.position)?,
        "A does not own Position at first"
    );
    a.rti.unconditional_attribute_ownership_divestiture(
        &a_track,
        &AttributeHandleSet::from([ha.position.clone()]),
        b"",
    )?;
    b.rti.attribute_ownership_acquisition_if_available(
        &b_track,
        &AttributeHandleSet::from([hb.position.clone()]),
        b"",
    )?;
    acquired(b, &b_track, &hb.position)?;
    ensure!(
        b.rti.is_attribute_owned_by_federate(&b_track, &hb.position)?,
        "B does not own Position after acquiring it"
    );
    ensure!(!a.rti.is_attribute_owned_by_federate(&a_track, &ha.position)?, "A still owns Position");
    b.rti.update_attribute_values(
        &b_track,
        &AttributeHandleValueMap::from([(hb.position.clone(), text("p2"))]),
        b"",
    )?;
    let position = a.expect("Reflect Attribute Values", |callback| match callback {
        Callback::ReflectAttributeValues { object_instance, attribute_values, .. }
            if *object_instance == a_track =>
        {
            Some(read(attribute_values.get(&ha.position)))
        }
        _ => None,
    })?;
    ensure!(position == "p2", "A reflects Position='{position}' from the new owner");
    Ok("A divested, B acquired the unowned attribute and updates it".to_owned())
}

fn ownership_acquire(state: &mut State, _: &Options) -> Result<String> {
    let (ha, hb) = state.handles()?;
    let (a_track, b_track) = state.tracks()?;
    let a_handle = state.a_handle.clone().ok_or_else(|| missing("federate handle"))?;
    let (a, b) = state.feds()?;
    let wanted = AttributeHandleSet::from([ha.position.clone()]);
    a.rti.attribute_ownership_acquisition(&a_track, &wanted, b"tag-acquire")?;
    let tag = b.expect("Request Attribute Ownership Release", |callback| match callback {
        Callback::RequestAttributeOwnershipRelease {
            object_instance,
            candidate_attributes,
            user_supplied_tag,
        } if *object_instance == b_track && candidate_attributes.contains(&hb.position) => {
            Some(user_supplied_tag.clone())
        }
        _ => None,
    })?;
    ensure!(&tag[..] == b"tag-acquire", "tag of the acquisition arrives as {tag:?}");
    let released = b.rti.attribute_ownership_divestiture_if_wanted(
        &b_track,
        &AttributeHandleSet::from([hb.position.clone()]),
        b"",
    )?;
    ensure!(released.contains(&hb.position), "Divestiture If Wanted released {released:?}");
    acquired(a, &a_track, &ha.position)?;
    a.rti.query_attribute_ownership(&a_track, &wanted)?;
    let owner = a.expect("Inform Attribute Ownership", |callback| match callback {
        Callback::InformAttributeOwnership { object_instance, attributes, federate }
            if *object_instance == a_track && attributes.contains(&ha.position) =>
        {
            Some(federate.clone())
        }
        _ => None,
    })?;
    ensure!(owner == a_handle, "Inform Attribute Ownership names {owner} instead of A");
    Ok("A asked, B released on request, A owns the attribute again".to_owned())
}

fn time_enable(state: &mut State, _: &Options) -> Result<String> {
    let (a, b) = state.feds()?;
    a.rti.enable_time_regulation(LogicalTimeInterval::Float64(1.0))?;
    let regulating = a.expect("Time Regulation Enabled", |callback| match callback {
        Callback::TimeRegulationEnabled { time } => Some(*time),
        _ => None,
    })?;
    b.rti.enable_time_constrained()?;
    let constrained = b.expect("Time Constrained Enabled", |callback| match callback {
        Callback::TimeConstrainedEnabled { time } => Some(*time),
        _ => None,
    })?;
    let lookahead = a.rti.query_lookahead()?;
    ensure!(lookahead == LogicalTimeInterval::Float64(1.0), "Query Lookahead gives {lookahead}");
    Ok(format!("A regulating at {regulating} with lookahead {lookahead}, B constrained at {constrained}"))
}

/// What B may get while its time advance request is pending.
enum Timed {
    Tick { said: String, time: LogicalTime, received: OrderType },
    Grant(LogicalTime),
}

fn timed(fed: &mut Fed, h: &Handles) -> Result<Timed> {
    fed.expect("timestamped interaction or Time Advance Grant", |callback| match callback {
        Callback::ReceiveInteractionWithTime {
            interaction_class,
            parameter_values,
            time,
            received_order_type,
            ..
        } if *interaction_class == h.tick => Some(Timed::Tick {
            said: read(parameter_values.get(&h.tick_text)),
            time: *time,
            received: *received_order_type,
        }),
        Callback::ReceiveInteraction { interaction_class, parameter_values, .. }
            if *interaction_class == h.tick =>
        {
            Some(Timed::Tick {
                said: read(parameter_values.get(&h.tick_text)),
                time: float(f64::NAN),
                received: OrderType::Receive,
            })
        }
        Callback::TimeAdvanceGrant { time } => Some(Timed::Grant(*time)),
        _ => None,
    })
}

fn time_advance(state: &mut State, _: &Options) -> Result<String> {
    let (ha, hb) = state.handles()?;
    let (a, b) = state.feds()?;
    let sent = a.rti.send_interaction_with_time(
        &ha.tick,
        &ParameterHandleValueMap::from([(ha.tick_text.clone(), text("tso"))]),
        b"",
        float(5.0),
    )?;
    a.rti.time_advance_request(float(10.0))?;
    let granted = a.expect("Time Advance Grant", |callback| match callback {
        Callback::TimeAdvanceGrant { time } => Some(*time),
        _ => None,
    })?;
    ensure!(granted == float(10.0), "A is granted {granted} instead of 10");

    // B advances to 3: the message at 5 must stay in the queue.
    b.rti.time_advance_request(float(3.0))?;
    match timed(b, &hb)? {
        Timed::Grant(time) => ensure!(time == float(3.0), "B is granted {time} instead of 3"),
        Timed::Tick { time, .. } => {
            bail!("the message stamped 5 was delivered ({time}) before the grant to 3")
        }
    }
    // B advances to 8: the message comes first, in timestamp order, then the grant.
    b.rti.time_advance_request(float(8.0))?;
    match timed(b, &hb)? {
        Timed::Tick { said, time, received } => {
            ensure!(said == "tso", "B received '{said}'");
            ensure!(received == OrderType::Timestamp, "the message arrived in receive order");
            ensure!(time == float(5.0), "the message carries time {time} instead of 5");
        }
        Timed::Grant(time) => bail!("B was granted {time} before the message stamped 5 arrived"),
    }
    match timed(b, &hb)? {
        Timed::Grant(time) => ensure!(time == float(8.0), "B is granted {time} instead of 8"),
        Timed::Tick { said, .. } => bail!("B received a second message '{said}'"),
    }
    let now = b.rti.query_logical_time()?;
    ensure!(now == float(8.0), "Query Logical Time of B gives {now}");
    let galt = b.rti.query_galt()?;
    let galt = galt.time.context("GALT of B is undefined although A is regulating")?;
    ensure!(galt == float(11.0), "GALT of B is {galt}, expected 11 (A at 10 with lookahead 1)");
    let retraction = if sent.retraction_handle_is_valid() { "with" } else { "without" };
    Ok(format!(
        "A granted 10, B granted 3 then message at 5 then 8, GALT {galt}, sent {retraction} retraction handle"
    ))
}

fn time_disable(state: &mut State, _: &Options) -> Result<String> {
    let (a, b) = state.feds()?;
    a.rti.disable_time_regulation()?;
    b.rti.disable_time_constrained()?;
    // An RTI whose parts exchange messages may need a moment before B sees that nobody regulates any
    // more: the step says how long it took instead of asking for an immediate effect.
    let asked = Instant::now();
    let mut queries = 1;
    loop {
        let galt = b.rti.query_galt()?;
        if !galt.time_is_valid() {
            break;
        }
        ensure!(
            asked.elapsed() < b.timeout,
            "GALT of B is still defined ({:?}) {} s after the only regulating federate stopped regulating",
            galt.time,
            b.timeout.as_secs_f32()
        );
        b.pump(Duration::from_millis(10))?;
        queries += 1;
    }
    let delay = if queries == 1 {
        "at once".to_owned()
    } else {
        format!("after {} ms ({queries} queries)", asked.elapsed().as_millis())
    };
    Ok(format!("regulation and constraint switched off, GALT undefined again {delay}"))
}

fn synchronize(state: &mut State, _: &Options) -> Result<String> {
    let (a, b) = state.feds()?;
    a.rti.register_federation_synchronization_point(SYNC_LABEL, b"tag-sync")?;
    a.expect("Synchronization Point Registration Succeeded", |callback| match callback {
        Callback::SynchronizationPointRegistrationSucceeded { synchronization_point_label } => {
            (synchronization_point_label == SYNC_LABEL).then_some(())
        }
        _ => None,
    })?;
    for fed in [&mut *a, &mut *b] {
        let tag = fed.expect("Announce Synchronization Point", |callback| match callback {
            Callback::AnnounceSynchronizationPoint { synchronization_point_label, user_supplied_tag }
                if synchronization_point_label == SYNC_LABEL =>
            {
                Some(user_supplied_tag.clone())
            }
            _ => None,
        })?;
        ensure!(&tag[..] == b"tag-sync", "{}: announced with tag {tag:?}", fed.name);
    }
    a.rti.synchronization_point_achieved(SYNC_LABEL, true)?;
    b.expect_none(
        "Federation Synchronized before B achieved the point",
        Duration::from_millis(300),
        |callback| matches!(callback, Callback::FederationSynchronized { .. }),
    )?;
    b.rti.synchronization_point_achieved(SYNC_LABEL, true)?;
    for fed in [&mut *a, &mut *b] {
        let failed = fed.expect("Federation Synchronized", |callback| match callback {
            Callback::FederationSynchronized { synchronization_point_label, failed_to_sync_set }
                if synchronization_point_label == SYNC_LABEL =>
            {
                Some(failed_to_sync_set.len())
            }
            _ => None,
        })?;
        ensure!(failed == 0, "{}: {failed} federates reported as failed to synchronize", fed.name);
    }
    Ok("registered, announced to both, synchronized when both achieved it".to_owned())
}

fn save(state: &mut State, _: &Options) -> Result<String> {
    let (a, b) = state.feds()?;
    a.rti.request_federation_save(SAVE_LABEL)?;
    for fed in [&mut *a, &mut *b] {
        fed.expect("Initiate Federate Save", |callback| match callback {
            Callback::InitiateFederateSave { label } => (label == SAVE_LABEL).then_some(()),
            _ => None,
        })?;
    }
    a.rti.federate_save_begun()?;
    b.rti.federate_save_begun()?;
    // Not decided by the standard for every service: what a query answers while the save is in progress.
    let during = match b.rti.get_auto_provide_switch() {
        Ok(value) => format!("answered {value}"),
        Err(error) => format!("raised {}", error.kind),
    };
    match b.rti.send_interaction(
        &b.rti.get_interaction_class_handle(NOTE)?,
        &ParameterHandleValueMap::new(),
        b"",
    ) {
        Err(error) if error.kind == ExceptionKind::SaveInProgress => {}
        other => bail!("Send Interaction during the save gives {other:?} instead of SaveInProgress"),
    }
    a.rti.federate_save_complete()?;
    b.rti.federate_save_complete()?;
    for fed in [&mut *a, &mut *b] {
        fed.expect("Federation Saved", |callback| match callback {
            Callback::FederationSaved => Some(()),
            Callback::FederationNotSaved { .. } => None,
            _ => None,
        })?;
    }
    state.saved = true;
    Ok(format!("both saved; Get Auto Provide Switch during the save {during}"))
}

fn restore(state: &mut State, _: &Options) -> Result<String> {
    ensure!(state.saved, "skipped: no save to restore (an earlier step failed)");
    let (ha, hb) = state.handles()?;
    let (a_track, b_track) = state.tracks()?;
    let (a, b) = state.feds()?;
    // Changed after the save: the restore must bring the value of the save back to nobody's surprise,
    // and it must not replay this update.
    a.rti.update_attribute_values(
        &a_track,
        &AttributeHandleValueMap::from([(ha.label.clone(), text("after-save"))]),
        b"",
    )?;
    b.expect("Reflect Attribute Values", |callback| match callback {
        Callback::ReflectAttributeValues { object_instance, .. } if *object_instance == b_track => Some(()),
        _ => None,
    })?;
    a.rti.request_federation_restore(SAVE_LABEL)?;
    a.expect("Request Federation Restore Succeeded", |callback| match callback {
        Callback::RequestFederationRestoreSucceeded { label } => (label == SAVE_LABEL).then_some(Ok(())),
        Callback::RequestFederationRestoreFailed { label } => {
            (label == SAVE_LABEL).then_some(Err(anyhow!("Request Federation Restore Failed")))
        }
        _ => None,
    })??;
    let mut names = Vec::new();
    for fed in [&mut *a, &mut *b] {
        fed.expect("Federation Restore Begun", |callback| match callback {
            Callback::FederationRestoreBegun => Some(()),
            _ => None,
        })?;
        let name = fed.expect("Initiate Federate Restore", |callback| match callback {
            Callback::InitiateFederateRestore { label, federate_name, .. } if label == SAVE_LABEL => {
                Some(federate_name.clone())
            }
            _ => None,
        })?;
        names.push(name);
    }
    ensure!(names == ["interop-a", "interop-b"], "federates restored under the names {names:?}");
    a.rti.federate_restore_complete()?;
    b.rti.federate_restore_complete()?;
    for fed in [&mut *a, &mut *b] {
        fed.expect("Federation Restored", |callback| match callback {
            Callback::FederationRestored => Some(()),
            _ => None,
        })?;
    }
    let name = b.rti.get_object_instance_name(&b_track)?;
    ensure!(name == TRACK_NAME, "after the restore B knows the instance as '{name}'");
    ensure!(
        a.rti.is_attribute_owned_by_federate(&a_track, &ha.position)?,
        "after the restore A does not own Position"
    );
    ensure!(
        !b.rti.is_attribute_owned_by_federate(&b_track, &hb.position)?,
        "after the restore B owns Position"
    );
    Ok("both restored under their names, instance and ownership as saved".to_owned())
}

fn ddm(state: &mut State, _: &Options) -> Result<String> {
    let (ha, hb) = state.handles()?;
    let (a, b) = state.feds()?;
    let listening = b.rti.create_region(&DimensionHandleSet::from([hb.zone.clone()]))?;
    b.rti.set_range_bounds(&listening, &hb.zone, RangeBounds::new(10, 20))?;
    b.rti.commit_region_modifications(&RegionHandleSet::from([listening.clone()]))?;
    let bounds = b.rti.get_range_bounds(&listening, &hb.zone)?;
    ensure!(bounds == RangeBounds::new(10, 20), "Get Range Bounds gives {bounds:?}");
    b.rti.subscribe_interaction_class_with_regions(&hb.zoned, true, &RegionHandleSet::from([listening]))?;

    let sending = a.rti.create_region(&DimensionHandleSet::from([ha.zone.clone()]))?;
    let regions = RegionHandleSet::from([sending.clone()]);
    let say = |fed: &Fed, said: &str| {
        fed.rti.send_interaction_with_regions(
            &ha.zoned,
            &ParameterHandleValueMap::from([(ha.zoned_text.clone(), text(said))]),
            &regions,
            b"",
        )
    };
    a.rti.set_range_bounds(&sending, &ha.zone, RangeBounds::new(0, 5))?;
    a.rti.commit_region_modifications(&regions)?;
    say(a, "outside")?;
    a.rti.set_range_bounds(&sending, &ha.zone, RangeBounds::new(15, 16))?;
    a.rti.commit_region_modifications(&regions)?;
    say(a, "inside")?;
    let said = b.expect("Receive Interaction of class Zoned", |callback| match callback {
        Callback::ReceiveInteraction { interaction_class, parameter_values, .. }
            if *interaction_class == hb.zoned =>
        {
            Some(read(parameter_values.get(&hb.zoned_text)))
        }
        _ => None,
    })?;
    ensure!(
        said == "inside",
        "B received '{said}': the interaction sent outside its region was not filtered"
    );
    a.rti.delete_region(&sending)?;
    Ok("interaction outside the subscribed range filtered, inside delivered".to_owned())
}

fn delete(state: &mut State, _: &Options) -> Result<String> {
    let (a_track, b_track) = state.tracks()?;
    let (a, b) = state.feds()?;
    // Delete Object Instance needs HLAprivilegeToDeleteObject, which the registering federate A holds.
    a.rti.delete_object_instance(&a_track, b"tag-delete")?;
    let tag = b.expect("Remove Object Instance", |callback| match callback {
        Callback::RemoveObjectInstance { object_instance, user_supplied_tag, .. }
            if *object_instance == b_track =>
        {
            Some(user_supplied_tag.clone())
        }
        _ => None,
    })?;
    ensure!(&tag[..] == b"tag-delete", "removed with tag {tag:?}");
    match b.rti.get_object_instance_name(&b_track) {
        Err(error) if error.kind == ExceptionKind::ObjectInstanceNotKnown => {}
        other => bail!("the removed instance still answers {other:?} instead of ObjectInstanceNotKnown"),
    }
    Ok("deleted by A, removed at B with the tag".to_owned())
}

fn resign(state: &mut State, options: &Options) -> Result<String> {
    let (a, b) = state.feds()?;
    match a.rti.destroy_federation_execution(&options.federation) {
        Err(error) if error.kind == ExceptionKind::FederatesCurrentlyJoined => {}
        other => bail!("destroy with joined federates gives {other:?} instead of FederatesCurrentlyJoined"),
    }
    b.rti.resign_federation_execution(ResignAction::DeleteObjectsThenDivest)?;
    a.rti.resign_federation_execution(ResignAction::DeleteObjectsThenDivest)?;
    match a.rti.get_object_class_handle(TRACK) {
        Err(error) if error.kind == ExceptionKind::FederateNotExecutionMember => {}
        other => bail!("a service after resign gives {other:?} instead of FederateNotExecutionMember"),
    }
    Ok("both resigned; destroy refused while they were joined".to_owned())
}

fn destroy(state: &mut State, options: &Options) -> Result<String> {
    let (a, _) = state.feds()?;
    a.rti.destroy_federation_execution(&options.federation)?;
    match a.rti.destroy_federation_execution(&options.federation) {
        Err(error) if error.kind == ExceptionKind::FederationExecutionDoesNotExist => {}
        other => bail!("second destroy gives {other:?} instead of FederationExecutionDoesNotExist"),
    }
    Ok("destroyed, second destroy refused".to_owned())
}

fn disconnect(state: &mut State, _: &Options) -> Result<String> {
    let a = state.a.take().ok_or_else(|| missing("connection"))?;
    let b = state.b.take().ok_or_else(|| missing("connection"))?;
    a.rti.disconnect()?;
    b.rti.disconnect()?;
    ensure!(!a.rti.is_connected(), "A is still connected after Disconnect");
    Ok("both disconnected".to_owned())
}

// ---- The probes ----

/// How long a probe listens for callbacks whose number it cannot know.
const PROBE_WINDOW: Duration = Duration::from_secs(3);

const MOM_FEDERATE: &str = "HLAobjectRoot.HLAmanager.HLAfederate";
const MOM_FEDERATION: &str = "HLAobjectRoot.HLAmanager.HLAfederation";
const MOM_REQUEST_MODULE: &str =
    "HLAinteractionRoot.HLAmanager.HLAfederation.HLArequest.HLArequestFOMmoduleData";
const MOM_REPORT_MODULE: &str =
    "HLAinteractionRoot.HLAmanager.HLAfederation.HLAreport.HLAreportFOMmoduleData";
const MOM_EXCEPTION: &str = "HLAinteractionRoot.HLAmanager.HLAfederate.HLAreport.HLAreportMOMexception";

fn say(name: &str, value: impl std::fmt::Display) {
    println!("PROBE {name} {value}");
}

/// The elements of an HLA variable array of octets (a four-octet count, then the octets).
fn octet_array(value: Option<&microrti_client::Bytes>) -> Option<&[u8]> {
    let value = value?;
    let count = u32::from_be_bytes(value.get(..4)?.try_into().ok()?) as usize;
    value.get(4..4 + count)
}

fn one_line(text: &str, most: usize) -> String {
    let head: String = text.chars().take(most).map(|c| if c.is_control() { ' ' } else { c }).collect();
    if text.chars().count() > most { format!("{head}...") } else { head }
}

/// Clause 11: the object instances of class HLAfederate as federate B sees them.
fn probe_mom_federates(state: &mut State, _: &Options) -> Result<()> {
    let b_handle = state.b_handle.clone().ok_or_else(|| missing("federate handle"))?;
    let (_, b) = state.feds()?;
    let class = b.rti.get_object_class_handle(MOM_FEDERATE)?;
    let handle = b.rti.get_attribute_handle(&class, "HLAfederateHandle")?;
    let name = b.rti.get_attribute_handle(&class, "HLAfederateName")?;
    let host = b.rti.get_attribute_handle(&class, "HLAfederateHost")?;
    match b.rti.set_convey_region_designator_sets_switch(true) {
        Ok(()) => say("convey-region-designator-sets", "switched on"),
        Err(error) => say("convey-region-designator-sets", format!("cannot be switched on: {}", error.kind)),
    }
    let attributes = AttributeHandleSet::from([handle.clone(), name.clone(), host.clone()]);
    b.rti.subscribe_object_class_attributes(&class, &attributes)?;
    let discovered = b.collect(PROBE_WINDOW, |callback| match callback {
        Callback::DiscoverObjectInstance {
            object_instance,
            object_class,
            object_instance_name,
            producing_federate,
        } if *object_class == class => {
            Some((object_instance.clone(), object_instance_name.clone(), producing_federate.clone()))
        }
        _ => None,
    })?;
    let listed: Vec<String> = discovered
        .iter()
        .map(|(_, name, producer)| format!("'{name}' producing federate {}", hex(producer.as_bytes())))
        .collect();
    say("mom-federate-discovered", format!("{} instances: {}", discovered.len(), listed.join("; ")));

    b.rti.request_class_attribute_value_update(&class, &attributes, b"probe")?;
    let reflected = b.collect(PROBE_WINDOW, |callback| match callback {
        Callback::ReflectAttributeValues {
            object_instance,
            attribute_values,
            user_supplied_tag,
            producing_federate,
            sent_regions,
            ..
        } if discovered.iter().any(|(instance, ..)| instance == object_instance) => Some((
            attribute_values.clone(),
            user_supplied_tag.clone(),
            producing_federate.clone(),
            sent_regions.clone(),
        )),
        _ => None,
    })?;
    let mut own = false;
    for (values, tag, producer, regions) in &reflected {
        let who = read(values.get(&name));
        if octet_array(values.get(&handle)) == Some(b_handle.as_bytes()) {
            own = true;
        }
        if values.contains_key(&host) {
            say("mom-federate-host", format!("of {who}: '{}'", read(values.get(&host))));
        }
        say(
            "mom-reflect",
            format!(
                "of {who}: {} attributes, producing federate {}, tag '{}'",
                values.len(),
                hex(producer.as_bytes()),
                String::from_utf8_lossy(tag)
            ),
        );
        let mut shown = Vec::new();
        for region in regions.iter().flatten() {
            for (dimension, bounds) in region {
                let dimension = b.rti.get_dimension_name(dimension).unwrap_or_else(|_| dimension.to_string());
                shown.push(format!("{dimension} [{}, {})", bounds.lower, bounds.upper));
            }
        }
        let shown = match regions {
            None => "no region conveyed".to_owned(),
            Some(_) => format!("regions conveyed: {}", shown.join(", ")),
        };
        say("mom-region", format!("of {who}: {shown}"));
    }
    if reflected.is_empty() {
        say("mom-reflect", "nothing reflected after Request Attribute Value Update");
    }
    say("mom-own-federate-object", if own { "discovered and reflected" } else { "not seen" });
    Ok(())
}

/// Clause 11: the attribute HLAcurrentFDD of the object instance of class HLAfederation.
fn probe_current_fdd(state: &mut State, _: &Options) -> Result<()> {
    let (_, b) = state.feds()?;
    let class = b.rti.get_object_class_handle(MOM_FEDERATION)?;
    let fdd = b.rti.get_attribute_handle(&class, "HLAcurrentFDD")?;
    b.rti.subscribe_object_class_attributes(&class, &AttributeHandleSet::from([fdd.clone()]))?;
    let instance =
        b.expect("Discover Object Instance of class HLAfederation", |callback| match callback {
            Callback::DiscoverObjectInstance { object_instance, object_class, .. }
                if *object_class == class =>
            {
                Some(object_instance.clone())
            }
            _ => None,
        })?;
    b.rti.request_instance_attribute_value_update(
        &instance,
        &AttributeHandleSet::from([fdd.clone()]),
        b"",
    )?;
    let value = b.expect("Reflect Attribute Values with HLAcurrentFDD", |callback| match callback {
        Callback::ReflectAttributeValues { object_instance, attribute_values, .. }
            if *object_instance == instance =>
        {
            attribute_values.get(&fdd).cloned()
        }
        _ => None,
    })?;
    match decode_hla_unicode_string(&value) {
        Ok(text) => {
            let namespace =
                text.find("xmlns=\"").and_then(|at| text[at + 7..].split('"').next()).unwrap_or("<none>");
            say(
                "mom-current-fdd",
                format!(
                    "{} octets, {} characters, namespace {namespace}, {} objectClass elements, MOM classes {}, class Track {}, starts '{}'",
                    value.len(),
                    text.chars().count(),
                    text.matches("<objectClass").count(),
                    if text.contains("HLAmanager") { "included" } else { "left out" },
                    if text.contains("Track") { "included" } else { "left out" },
                    one_line(&text, 60)
                ),
            );
        }
        Err(_) => say(
            "mom-current-fdd",
            format!(
                "{} octets that are no HLAunicodeString, starts {}",
                value.len(),
                hex(&value[..value.len().min(24)])
            ),
        ),
    }
    Ok(())
}

/// Clause 11, Table 20: which order numbers HLArequestFOMmoduleData answers.
fn probe_module_indicator(state: &mut State, _: &Options) -> Result<()> {
    let (_, b) = state.feds()?;
    let request = b.rti.get_interaction_class_handle(MOM_REQUEST_MODULE)?;
    let asked = b.rti.get_parameter_handle(&request, "HLAFOMmoduleIndicator")?;
    let report = b.rti.get_interaction_class_handle(MOM_REPORT_MODULE)?;
    let answered = b.rti.get_parameter_handle(&report, "HLAFOMmoduleIndicator")?;
    let data = b.rti.get_parameter_handle(&report, "HLAFOMmoduleData")?;
    let exception = b.rti.get_interaction_class_handle(MOM_EXCEPTION)?;
    let exception_text = b.rti.get_parameter_handle(&exception, "HLAexception")?;
    b.rti.publish_interaction_class(&request)?;
    b.rti.subscribe_interaction_class(&report)?;
    b.rti.subscribe_interaction_class(&exception)?;
    for index in [0_i32, 1, 2] {
        let parameters = ParameterHandleValueMap::from([(
            asked.clone(),
            microrti_client::Bytes::copy_from_slice(&index.to_be_bytes()),
        )]);
        if let Err(error) = b.rti.send_interaction(&request, &parameters, b"") {
            say(&format!("mom-module-indicator-{index}"), format!("Send Interaction raised {}", error.kind));
            continue;
        }
        let answers = b.collect(PROBE_WINDOW, |callback| match callback {
            Callback::ReceiveInteraction { interaction_class, parameter_values, producing_federate, .. }
                if *interaction_class == report =>
            {
                let indicator = parameter_values
                    .get(&answered)
                    .and_then(|value| value.get(..4))
                    .and_then(|value| value.try_into().ok())
                    .map(i32::from_be_bytes);
                let module = read(parameter_values.get(&data));
                let named = module
                    .find("<name>")
                    .and_then(|at| module[at + 6..].split('<').next())
                    .unwrap_or("<no name>")
                    .to_owned();
                Some(format!(
                    "report with indicator {indicator:?}, {} characters, first name '{named}', producing federate {}",
                    module.chars().count(),
                    hex(producing_federate.as_bytes())
                ))
            }
            Callback::ReceiveInteraction { interaction_class, parameter_values, .. }
                if *interaction_class == exception =>
            {
                Some(format!("HLAreportMOMexception '{}'", one_line(&read(parameter_values.get(&exception_text)), 100)))
            }
            _ => None,
        })?;
        let answers = if answers.is_empty() { "no answer".to_owned() } else { answers.join(" | ") };
        say(&format!("mom-module-indicator-{index}"), answers);
    }
    Ok(())
}

/// Clause 8: the order in which B gets an update and a deletion of the same instance that A sent with
/// the same timestamp, in both sending orders.
fn probe_equal_timestamp(state: &mut State, _: &Options) -> Result<()> {
    let (ha, hb) = state.handles()?;
    let (a, b) = state.feds()?;
    let privilege = a.rti.get_attribute_handle(&ha.track, "HLAprivilegeToDeleteObject")?;
    a.rti.enable_time_regulation(LogicalTimeInterval::Float64(1.0))?;
    a.expect("Time Regulation Enabled", |callback| match callback {
        Callback::TimeRegulationEnabled { .. } => Some(()),
        _ => None,
    })?;
    b.rti.enable_time_constrained()?;
    b.expect("Time Constrained Enabled", |callback| match callback {
        Callback::TimeConstrainedEnabled { .. } => Some(()),
        _ => None,
    })?;
    let mut now = 0.0;
    for (probe, update_first) in [("update-then-delete", true), ("delete-then-update", false)] {
        let name = format!("equal-timestamp-{probe}");
        let stamp = float(now + 5.0);
        let track = a.rti.register_object_instance(&ha.track)?;
        let seen = b.expect("Discover Object Instance", |callback| match callback {
            Callback::DiscoverObjectInstance { object_instance, object_class, .. }
                if *object_class == hb.track =>
            {
                Some(object_instance.clone())
            }
            _ => None,
        })?;
        let ordered = AttributeHandleSet::from([ha.position.clone(), privilege.clone()]);
        if let Err(error) = a.rti.change_attribute_order_type(&track, &ordered, OrderType::Timestamp) {
            say(&name, format!("Change Attribute Order Type raised {}", error.kind));
        }
        let values = AttributeHandleValueMap::from([(ha.position.clone(), text("last"))]);
        let mut sent = Vec::new();
        for update in [update_first, !update_first] {
            let outcome = if update {
                a.rti.update_attribute_values_with_time(&track, &values, b"", stamp).map(|_| ())
            } else {
                a.rti.delete_object_instance_with_time(&track, b"", stamp).map(|_| ())
            };
            let what = if update { "update" } else { "delete" };
            sent.push(match outcome {
                Ok(()) => format!("{what} accepted"),
                Err(error) => format!("{what} raised {}", error.kind),
            });
        }
        a.rti.time_advance_request(float(now + 10.0))?;
        a.expect("Time Advance Grant", |callback| match callback {
            Callback::TimeAdvanceGrant { .. } => Some(()),
            _ => None,
        })?;
        b.rti.time_advance_request(float(now + 8.0))?;
        let mut delivered = Vec::new();
        loop {
            let (event, last) = b.expect("delivery or Time Advance Grant", |callback| match callback {
                Callback::ReflectAttributeValuesWithTime {
                    object_instance,
                    time,
                    received_order_type,
                    ..
                } if *object_instance == seen => {
                    Some((format!("reflect at {time} ({received_order_type:?})"), false))
                }
                Callback::ReflectAttributeValues { object_instance, .. } if *object_instance == seen => {
                    Some(("reflect without time".to_owned(), false))
                }
                Callback::RemoveObjectInstanceWithTime {
                    object_instance, time, received_order_type, ..
                } if *object_instance == seen => {
                    Some((format!("remove at {time} ({received_order_type:?})"), false))
                }
                Callback::RemoveObjectInstance { object_instance, .. } if *object_instance == seen => {
                    Some(("remove without time".to_owned(), false))
                }
                Callback::TimeAdvanceGrant { time } => Some((format!("grant {time}"), true)),
                _ => None,
            })?;
            delivered.push(event);
            if last {
                break;
            }
        }
        say(&name, format!("sent: {}; B got: {}", sent.join(", "), delivered.join(", ")));
        now += 10.0;
    }
    a.rti.disable_time_regulation()?;
    b.rti.disable_time_constrained()?;
    Ok(())
}

type Probe = fn(&mut State, &Options) -> Result<()>;

const PROBES: &[(&str, Probe)] = &[
    ("mom-federates", probe_mom_federates),
    ("mom-current-fdd", probe_current_fdd),
    ("mom-module-indicator", probe_module_indicator),
    ("equal-timestamp", probe_equal_timestamp),
];

/// The first steps of the scenario, then every probe. A probe that cannot run says why.
fn run_probes(state: &mut State, options: &Options) -> (u32, u32) {
    let (mut done, mut errors) = (0, 0);
    for (name, step) in &STEPS[..6] {
        if let Err(error) = step(state, options) {
            println!("STEP {name} FAIL {error:#}");
            return (done, errors + 1);
        }
    }
    for (name, probe) in PROBES {
        match probe(state, options) {
            Ok(()) => done += 1,
            Err(error) => {
                errors += 1;
                println!("PROBE {name} ERROR {error:#}");
            }
        }
    }
    (done, errors)
}

type Step = fn(&mut State, &Options) -> Result<String>;

const STEPS: &[(&str, Step)] = &[
    ("connect", connect),
    ("create", create),
    ("list", list),
    ("join", join),
    ("handles", handles),
    ("declare", declare),
    ("reserve-name", reserve_name),
    ("register-discover", register),
    ("update-reflect", update),
    ("request-update", provide),
    ("interaction", interaction),
    ("ownership-divest", ownership_divest),
    ("ownership-acquire", ownership_acquire),
    ("time-enable", time_enable),
    ("time-advance", time_advance),
    ("time-disable", time_disable),
    ("synchronize", synchronize),
    ("save", save),
    ("restore", restore),
    ("ddm", ddm),
    ("delete-remove", delete),
    ("resign", resign),
    ("destroy", destroy),
    ("disconnect", disconnect),
];

fn main() -> ExitCode {
    let options = Options::parse();
    let mut state = State::default();
    let (mut ok, mut failed, mut skipped) = (0, 0, 0);
    let (mut probed, mut probe_errors) = (0, 0);
    if options.probes {
        (probed, probe_errors) = run_probes(&mut state, &options);
    }
    for (name, step) in if options.probes { &[][..] } else { STEPS } {
        if options.skip.iter().any(|skip| skip == name) {
            println!("STEP {name} SKIP left out on the command line");
            skipped += 1;
            continue;
        }
        match step(&mut state, &options) {
            Ok(detail) => {
                ok += 1;
                println!("STEP {name} OK {detail}");
            }
            Err(error) => {
                failed += 1;
                println!("STEP {name} FAIL {error:#}");
            }
        }
    }
    // Whatever failed, do not leave federates joined to an RTI that limits their number.
    for fed in [state.a.take(), state.b.take()].into_iter().flatten() {
        let _ = fed.rti.resign_federation_execution(ResignAction::DeleteObjectsThenDivest);
        let _ = fed.rti.destroy_federation_execution(&options.federation);
        let _ = fed.rti.disconnect();
    }
    if options.probes {
        println!("RESULT PROBES done={probed} errors={probe_errors}");
        return if probe_errors == 0 { ExitCode::SUCCESS } else { ExitCode::FAILURE };
    }
    let verdict = if failed == 0 { "PASS" } else { "FAIL" };
    println!("RESULT {verdict} ok={ok} failed={failed} skipped={skipped}");
    if failed == 0 { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}

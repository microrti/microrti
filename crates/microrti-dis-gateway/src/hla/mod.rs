//! The federate: the gateway's side of the federation, on `microrti-client`.
//!
//! [`Federate::start`] connects, creates the federation execution if asked to, joins, resolves the
//! handles of the RPR FOM classes ([`HandleTable`]), publishes and subscribes. From then on:
//!
//! * the callbacks of the RTI arrive on a thread of the RTI ambassador (immediate callback model); they
//!   are turned into [`HlaEvent`]s named by the RPR FOM and sent to the gateway's loop. Callbacks produced
//!   by this federate itself are dropped (third layer of the anti-echo defence, whatever the RTI does);
//! * the core's [`HlaCommand`]s are carried out in order by a worker thread, because services block until
//!   the RTI answers. When the RTI is slower than DIS, the worker merges the pending updates of each
//!   object (the latest value of each attribute wins) instead of queueing them without end.

use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use microrti_client::{
    AttributeHandle, AttributeHandleSet, AttributeHandleValueMap, Bytes, Callback, CallbackFn, CallbackModel,
    Credentials, ExceptionKind, FederateHandle, FomModule, InteractionClassHandle, ObjectClassHandle,
    ObjectInstanceHandle, ParameterHandle, ParameterHandleValueMap, ResignAction, RtiAmbassador,
    RtiConfiguration, RtiError,
};
use tracing::{debug, info, warn};

use crate::bridge::{HlaCommand, HlaEvent, ObjectKey};
use crate::rpr::names::attributes_of;
use crate::rpr::{AttributeName, AttributeValues, InteractionClass, ObjectClass, ParameterValues, attr};

/// What the federate tells the gateway's loop.
#[derive(Clone, Debug, PartialEq)]
pub enum FromHla {
    /// An event for the core.
    Event(HlaEvent),
    /// The federate is no longer joined: connection lost, or resigned by the RTI.
    Lost(String),
}

/// Where the federate sends what it hears.
pub type EventSender = tokio::sync::mpsc::UnboundedSender<FromHla>;

/// The handles of the RPR FOM classes, attributes and parameters in the joined federation execution.
#[derive(Debug, Default)]
pub struct HandleTable {
    classes: BTreeMap<ObjectClass, ObjectClassHandle>,
    class_of_handle: BTreeMap<ObjectClassHandle, ObjectClass>,
    /// Attribute handles by object class and attribute (inherited attributes under each class).
    attributes: BTreeMap<(ObjectClass, AttributeName), AttributeHandle>,
    attribute_of_handle: BTreeMap<(ObjectClass, AttributeHandle), AttributeName>,
    interactions: BTreeMap<InteractionClass, InteractionClassHandle>,
    interaction_of_handle: BTreeMap<InteractionClassHandle, InteractionClass>,
    parameters: BTreeMap<(InteractionClass, &'static str), ParameterHandle>,
    parameter_of_handle: BTreeMap<(InteractionClass, ParameterHandle), &'static str>,
    /// What the FOM does not have.
    pub missing: Vec<String>,
}

impl HandleTable {
    /// Asks the RTI for every handle. What the FOM lacks is listed in `missing`.
    pub fn resolve(rti: &RtiAmbassador) -> Self {
        let mut table = HandleTable::default();
        for class in ObjectClass::ALL {
            let Ok(handle) = rti.get_object_class_handle(&class.name()) else {
                table.missing.push(class.name());
                continue;
            };
            for attribute in attributes_of(class) {
                match rti.get_attribute_handle(&handle, attribute.name) {
                    Ok(attribute_handle) => {
                        table.attribute_of_handle.insert((class, attribute_handle.clone()), attribute);
                        table.attributes.insert((class, attribute), attribute_handle);
                    }
                    Err(_) if class == attribute.class => {
                        table.missing.push(format!("{}.{}", class.name(), attribute.name))
                    }
                    Err(_) => {}
                }
            }
            table.class_of_handle.insert(handle.clone(), class);
            table.classes.insert(class, handle);
        }
        for class in InteractionClass::ALL {
            let Ok(handle) = rti.get_interaction_class_handle(class.name()) else {
                table.missing.push(class.name().to_owned());
                continue;
            };
            for parameter in class.parameters() {
                match rti.get_parameter_handle(&handle, parameter) {
                    Ok(parameter_handle) => {
                        table.parameter_of_handle.insert((class, parameter_handle.clone()), parameter);
                        table.parameters.insert((class, parameter), parameter_handle);
                    }
                    Err(_) => table.missing.push(format!("{}.{parameter}", class.name())),
                }
            }
            table.interaction_of_handle.insert(handle.clone(), class);
            table.interactions.insert(class, handle);
        }
        table
    }

    /// Whether the classes the gateway cannot work without are there.
    pub fn check_essentials(&self) -> Result<()> {
        for class in [ObjectClass::BaseEntity, ObjectClass::PhysicalEntity] {
            if !self.classes.contains_key(&class) {
                bail!(
                    "the FOM has no object class {}: give the gateway the RPR FOM 2.0 modules",
                    class.name()
                );
            }
        }
        for attribute in [attr::ENTITY_TYPE, attr::ENTITY_IDENTIFIER, attr::SPATIAL] {
            if !self.attributes.contains_key(&(ObjectClass::BaseEntity, attribute)) {
                bail!("the FOM has no attribute {attribute}: give the gateway the RPR FOM 2.0 modules");
            }
        }
        Ok(())
    }

    /// The handle of a class.
    pub fn class(&self, class: ObjectClass) -> Option<&ObjectClassHandle> {
        self.classes.get(&class)
    }

    /// The class of a handle: the class itself, or the closest known ancestor is not looked for (the
    /// gateway subscribes to every class it knows, so the RTI discovers objects as one of them).
    pub fn class_of(&self, handle: &ObjectClassHandle) -> Option<ObjectClass> {
        self.class_of_handle.get(handle).copied()
    }

    /// The handles of the attributes of a class the FOM has.
    pub fn attributes_of_class(&self, class: ObjectClass) -> AttributeHandleSet {
        self.attributes.iter().filter(|((c, _), _)| *c == class).map(|(_, handle)| handle.clone()).collect()
    }

    /// Values by attribute to values by handle, for an object of `class`; attributes the FOM lacks are
    /// dropped.
    pub fn to_handles(&self, class: ObjectClass, values: &AttributeValues) -> AttributeHandleValueMap {
        values
            .iter()
            .filter_map(|(name, value)| {
                self.attributes.get(&(class, *name)).map(|handle| (handle.clone(), value.clone()))
            })
            .collect()
    }

    /// Values by handle to values by attribute, for an object of `class`; unknown handles are dropped.
    pub fn to_names(&self, class: ObjectClass, values: &AttributeHandleValueMap) -> AttributeValues {
        values
            .iter()
            .filter_map(|(handle, value)| {
                self.attribute_of_handle.get(&(class, handle.clone())).map(|name| (*name, value.clone()))
            })
            .collect()
    }

    /// Attribute handles to attributes, for an object of `class`.
    pub fn attribute_names(&self, class: ObjectClass, handles: &AttributeHandleSet) -> Vec<AttributeName> {
        handles
            .iter()
            .filter_map(|handle| self.attribute_of_handle.get(&(class, handle.clone())).copied())
            .collect()
    }

    /// The handle of an interaction class.
    pub fn interaction(&self, class: InteractionClass) -> Option<&InteractionClassHandle> {
        self.interactions.get(&class)
    }

    /// The interaction class of a handle.
    pub fn interaction_of(&self, handle: &InteractionClassHandle) -> Option<InteractionClass> {
        self.interaction_of_handle.get(handle).copied()
    }

    /// Parameter values by name to values by handle.
    pub fn parameters_to_handles(
        &self,
        class: InteractionClass,
        values: &ParameterValues,
    ) -> ParameterHandleValueMap {
        values
            .iter()
            .filter_map(|(name, value)| {
                self.parameters.get(&(class, *name)).map(|handle| (handle.clone(), value.clone()))
            })
            .collect()
    }

    /// Parameter values by handle to values by name.
    pub fn parameters_to_names(
        &self,
        class: InteractionClass,
        values: &ParameterHandleValueMap,
    ) -> ParameterValues {
        values
            .iter()
            .filter_map(|(handle, value)| {
                self.parameter_of_handle.get(&(class, handle.clone())).map(|name| (*name, value.clone()))
            })
            .collect()
    }
}

/// How to connect and join.
#[derive(Clone, Debug)]
pub struct JoinOptions {
    /// The RTI configuration (address, settings); `None`: the ambassador's default.
    pub configuration: Option<RtiConfiguration>,
    /// Credentials, if the RTI requires them.
    pub credentials: Option<Credentials>,
    /// The federation execution.
    pub federation: String,
    /// The federate name.
    pub federate_name: String,
    /// The federate type.
    pub federate_type: String,
    /// The FOM modules.
    pub fom_modules: Vec<FomModule>,
    /// Whether to create the federation execution when it does not exist.
    pub create: bool,
    /// How long to wait for the reservation of an object instance name.
    pub name_reservation_timeout: Duration,
    /// How long a service may wait for the RTI.
    pub call_timeout: Duration,
}

/// A FOM module named in the configuration: a URL (`file:`, `http:`, `https:`) or a file path.
pub fn fom_module(reference: &str) -> FomModule {
    let lower = reference.to_ascii_lowercase();
    if ["file:", "http:", "https:"].iter().any(|scheme| lower.starts_with(scheme)) {
        FomModule::url(reference)
    } else {
        FomModule::file(reference)
    }
}

/// What the callbacks and the worker share.
struct Shared {
    table: OnceLock<HandleTable>,
    own: OnceLock<microrti_client::FederateHandle>,
    events: EventSender,
    /// Classes of the objects discovered.
    discovered: Mutex<BTreeMap<ObjectInstanceHandle, ObjectClass>>,
    /// Classes of the objects this federate registered.
    registered: Mutex<BTreeMap<ObjectInstanceHandle, ObjectClass>>,
    reservations: Mutex<Sender<(String, bool)>>,
    lost: AtomicBool,
    /// The federate is stopping: the worker drops the commands left (resigning deletes the objects).
    stopping: AtomicBool,
    /// Commands waiting for the worker.
    backlog: AtomicUsize,
}

impl Shared {
    fn send(&self, event: HlaEvent) {
        // The loop only goes away when the gateway is ending: nobody is left to tell.
        let _ = self.events.send(FromHla::Event(event));
    }

    fn lose(&self, reason: String) {
        if !self.lost.swap(true, Ordering::SeqCst) {
            let _ = self.events.send(FromHla::Lost(reason));
        }
    }

    fn is_own(&self, producer: &FederateHandle) -> bool {
        self.own.get() == Some(producer)
    }

    fn on_callback(&self, callback: Callback) {
        let Some(table) = self.table.get() else { return };
        let class_in = |map: &Mutex<BTreeMap<ObjectInstanceHandle, ObjectClass>>,
                        object: &ObjectInstanceHandle| {
            map.lock().unwrap_or_else(PoisonError::into_inner).get(object).copied()
        };
        match callback {
            Callback::DiscoverObjectInstance {
                object_instance, object_class, object_instance_name, ..
            } => {
                let Some(class) = table.class_of(&object_class) else { return };
                self.discovered
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .insert(object_instance.clone(), class);
                self.send(HlaEvent::Discovered {
                    object: object_instance,
                    class,
                    name: object_instance_name,
                });
            }
            Callback::ReflectAttributeValues {
                object_instance,
                attribute_values,
                user_supplied_tag,
                producing_federate,
                ..
            }
            | Callback::ReflectAttributeValuesWithTime {
                object_instance,
                attribute_values,
                user_supplied_tag,
                producing_federate,
                ..
            } => {
                if self.is_own(&producing_federate) {
                    return;
                }
                let class = class_in(&self.discovered, &object_instance);
                let Some(class) = class else { return };
                let values = table.to_names(class, &attribute_values);
                self.send(HlaEvent::Reflected { object: object_instance, values, tag: user_supplied_tag });
            }
            Callback::RemoveObjectInstance { object_instance, .. }
            | Callback::RemoveObjectInstanceWithTime { object_instance, .. } => {
                self.discovered.lock().unwrap_or_else(PoisonError::into_inner).remove(&object_instance);
                self.send(HlaEvent::Removed { object: object_instance });
            }
            Callback::ReceiveInteraction {
                interaction_class,
                parameter_values,
                user_supplied_tag,
                producing_federate,
                ..
            }
            | Callback::ReceiveInteractionWithTime {
                interaction_class,
                parameter_values,
                user_supplied_tag,
                producing_federate,
                ..
            } => {
                if self.is_own(&producing_federate) {
                    return;
                }
                let Some(class) = table.interaction_of(&interaction_class) else { return };
                let values = table.parameters_to_names(class, &parameter_values);
                self.send(HlaEvent::Received { class, values, tag: user_supplied_tag });
            }
            Callback::ProvideAttributeValueUpdate { object_instance, attributes, .. } => {
                let class = class_in(&self.registered, &object_instance);
                let Some(class) = class else { return };
                let attributes = table.attribute_names(class, &attributes);
                self.send(HlaEvent::ProvideUpdate { object: object_instance, attributes });
            }
            Callback::ObjectInstanceNameReservationSucceeded { object_instance_name } => {
                let _ = self
                    .reservations
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .send((object_instance_name, true));
            }
            Callback::ObjectInstanceNameReservationFailed { object_instance_name } => {
                let _ = self
                    .reservations
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .send((object_instance_name, false));
            }
            Callback::ConnectionLost { fault_description } => {
                self.lose(format!("connection lost: {fault_description}"))
            }
            Callback::FederateResigned { reason_for_resign_description } => {
                self.lose(format!("resigned by the RTI: {reason_for_resign_description}"))
            }
            _ => {}
        }
    }
}

/// The joined federate.
pub struct Federate {
    rti: RtiAmbassador,
    shared: Arc<Shared>,
    commands: Option<Sender<HlaCommand>>,
    worker: Option<JoinHandle<()>>,
    federation: String,
}

impl std::fmt::Debug for Federate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Federate").field("federation", &self.federation).finish_non_exhaustive()
    }
}

impl Federate {
    /// Connects `rti`, creates the federation execution if asked to, joins, publishes, subscribes and
    /// starts the worker. Events go to `events`.
    pub fn start(rti: RtiAmbassador, options: &JoinOptions, events: EventSender) -> Result<Federate> {
        let (reservation_sender, reservations) = mpsc::channel();
        let shared = Arc::new(Shared {
            table: OnceLock::new(),
            own: OnceLock::new(),
            events,
            discovered: Mutex::new(BTreeMap::new()),
            registered: Mutex::new(BTreeMap::new()),
            reservations: Mutex::new(reservation_sender),
            lost: AtomicBool::new(false),
            stopping: AtomicBool::new(false),
            backlog: AtomicUsize::new(0),
        });
        let callbacks = Arc::clone(&shared);
        let federate = CallbackFn::new(move |callback: Callback| {
            callbacks.on_callback(callback);
            Ok(())
        });
        let connected = match (&options.configuration, &options.credentials) {
            (Some(configuration), Some(credentials)) => rti.connect_with_configuration_and_credentials(
                federate,
                CallbackModel::Immediate,
                configuration,
                credentials,
            ),
            (Some(configuration), None) => {
                rti.connect_with_configuration(federate, CallbackModel::Immediate, configuration)
            }
            (None, Some(credentials)) => {
                rti.connect_with_credentials(federate, CallbackModel::Immediate, credentials)
            }
            (None, None) => rti.connect(federate, CallbackModel::Immediate),
        };
        connected.context("cannot connect to the RTI")?;
        match Self::join(&rti, &shared, options) {
            Ok(()) => {}
            Err(error) => {
                let _ = rti.disconnect();
                return Err(error);
            }
        }
        let (commands, queue) = mpsc::channel();
        let worker_rti = rti.clone();
        let worker_shared = Arc::clone(&shared);
        let timeout = options.name_reservation_timeout;
        let worker = std::thread::Builder::new()
            .name("hla-worker".to_owned())
            .spawn(move || Worker::new(worker_rti, worker_shared, reservations, timeout).run(&queue))
            .context("cannot start the worker thread")?;
        Ok(Federate {
            rti,
            shared,
            commands: Some(commands),
            worker: Some(worker),
            federation: options.federation.clone(),
        })
    }

    fn join(rti: &RtiAmbassador, shared: &Shared, options: &JoinOptions) -> Result<()> {
        let mut created = false;
        if options.create {
            match rti.create_federation_execution_with_modules(&options.federation, &options.fom_modules) {
                Ok(()) => {
                    created = true;
                    info!(federation = options.federation, "federation execution created");
                }
                Err(error) if error.kind == ExceptionKind::FederationExecutionAlreadyExists => {}
                Err(error) => {
                    return Err(anyhow!(error))
                        .context(format!("cannot create federation execution {}", options.federation));
                }
            }
        }
        let modules: &[FomModule] = if created { &[] } else { &options.fom_modules };
        let joined = rti
            .join_federation_execution_with_name_and_modules(
                &options.federate_name,
                &options.federate_type,
                &options.federation,
                modules,
            )
            .with_context(|| {
                format!(
                    "cannot join federation execution {} as {}",
                    options.federation, options.federate_name
                )
            })?;
        let _ = shared.own.set(joined.federate_handle);
        let table = HandleTable::resolve(rti);
        table.check_essentials()?;
        if !table.missing.is_empty() {
            warn!(missing = ?table.missing, "the FOM lacks parts of the RPR FOM 2.0: they are not translated");
        }
        // Before subscribing: the RTI discovers the objects that exist already as soon as the subscription
        // is made, on the callback thread, and the callbacks need the table.
        let _ = shared.table.set(table);
        let Some(table) = shared.table.get() else { bail!("the handle table is not set") };
        for class in ObjectClass::ALL {
            let Some(handle) = table.class(class) else { continue };
            let attributes = table.attributes_of_class(class);
            if attributes.is_empty() || class == ObjectClass::EmbeddedSystem {
                continue;
            }
            rti.publish_object_class_attributes(handle, &attributes)
                .with_context(|| format!("cannot publish {}", class.name()))?;
            rti.subscribe_object_class_attributes(handle, &attributes)
                .with_context(|| format!("cannot subscribe to {}", class.name()))?;
        }
        for class in InteractionClass::ALL {
            let Some(handle) = table.interaction(class) else { continue };
            rti.publish_interaction_class(handle)
                .with_context(|| format!("cannot publish {}", class.name()))?;
            rti.subscribe_interaction_class(handle)
                .with_context(|| format!("cannot subscribe to {}", class.name()))?;
        }
        Ok(())
    }

    /// Hands a command to the worker.
    pub fn send(&self, command: HlaCommand) {
        if let Some(commands) = &self.commands {
            self.shared.backlog.fetch_add(1, Ordering::SeqCst);
            if commands.send(command).is_err() {
                self.shared.backlog.fetch_sub(1, Ordering::SeqCst);
            }
        }
    }

    /// Commands waiting for the worker.
    pub fn backlog(&self) -> usize {
        self.shared.backlog.load(Ordering::SeqCst)
    }

    /// Lets the worker finish, resigns (deleting the gateway's objects), destroys the federation
    /// execution if `destroy` and nobody else is joined, and disconnects. Whatever fails is reported but
    /// does not stop the rest.
    pub fn stop(mut self, destroy: bool) -> Result<()> {
        self.shared.stopping.store(true, Ordering::SeqCst);
        self.commands.take();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        if self.shared.lost.load(Ordering::SeqCst) {
            self.rti.close();
            return Ok(());
        }
        let resigned = self.rti.resign_federation_execution(ResignAction::DeleteObjectsThenDivest);
        if destroy && resigned.is_ok() {
            match self.rti.destroy_federation_execution(&self.federation) {
                Ok(()) => info!(federation = self.federation, "federation execution destroyed"),
                Err(error) if error.kind == ExceptionKind::FederatesCurrentlyJoined => {}
                Err(error) => debug!("federation execution not destroyed: {error}"),
            }
        }
        let disconnected = self.rti.disconnect();
        resigned.context("Resign Federation Execution")?;
        disconnected.context("Disconnect")?;
        Ok(())
    }
}

/// The objects the worker registered.
struct Registered {
    object: ObjectInstanceHandle,
    class: ObjectClass,
}

/// Carries out the core's commands.
struct Worker {
    rti: RtiAmbassador,
    shared: Arc<Shared>,
    reservations: Receiver<(String, bool)>,
    reservation_timeout: Duration,
    objects: BTreeMap<ObjectKey, Registered>,
    failures: u64,
}

/// At most this many interactions wait in one batch; those that come after them are dropped.
const MAX_PENDING_INTERACTIONS: usize = 10_000;

/// A step of a batch: a command, or the merged update of an object.
enum Step {
    Command(HlaCommand),
    Update(ObjectKey),
}

impl Worker {
    fn new(
        rti: RtiAmbassador,
        shared: Arc<Shared>,
        reservations: Receiver<(String, bool)>,
        timeout: Duration,
    ) -> Self {
        Worker {
            rti,
            shared,
            reservations,
            reservation_timeout: timeout,
            objects: BTreeMap::new(),
            failures: 0,
        }
    }

    fn table(&self) -> Option<&HandleTable> {
        self.shared.table.get()
    }

    fn run(mut self, queue: &Receiver<HlaCommand>) {
        while let Ok(first) = queue.recv() {
            let mut commands = vec![first];
            commands.extend(queue.try_iter());
            self.shared.backlog.fetch_sub(commands.len(), Ordering::SeqCst);
            if self.shared.stopping.load(Ordering::SeqCst) {
                continue;
            }
            let (steps, mut pending) = self.batch(commands);
            for step in steps {
                if self.shared.stopping.load(Ordering::SeqCst) {
                    break;
                }
                match step {
                    Step::Command(command) => self.command(command),
                    Step::Update(key) => {
                        if let Some((values, tag)) = pending.remove(&key) {
                            self.update(key, &values, &tag);
                        }
                    }
                }
            }
        }
    }

    /// Merges the updates of each object in a batch, keeping the order of everything else.
    fn batch(
        &mut self,
        commands: Vec<HlaCommand>,
    ) -> (VecDeque<Step>, BTreeMap<ObjectKey, (AttributeValues, Bytes)>) {
        let mut steps = VecDeque::new();
        let mut pending: BTreeMap<ObjectKey, (AttributeValues, Bytes)> = BTreeMap::new();
        let mut interactions = 0usize;
        for command in commands {
            match command {
                HlaCommand::Update { key, values, tag } => match pending.get_mut(&key) {
                    Some((merged, merged_tag)) => {
                        merged.extend(values);
                        *merged_tag = tag;
                    }
                    None => {
                        pending.insert(key, (values, tag));
                        steps.push_back(Step::Update(key));
                    }
                },
                HlaCommand::Delete { key } => {
                    pending.remove(&key);
                    steps.push_back(Step::Command(HlaCommand::Delete { key }));
                }
                send @ HlaCommand::Send { .. } => {
                    interactions += 1;
                    if interactions <= MAX_PENDING_INTERACTIONS {
                        steps.push_back(Step::Command(send));
                    }
                }
                other => steps.push_back(Step::Command(other)),
            }
        }
        if interactions > MAX_PENDING_INTERACTIONS {
            warn!(
                dropped = interactions - MAX_PENDING_INTERACTIONS,
                "the RTI is too slow: interactions dropped"
            );
        }
        (steps, pending)
    }

    /// Reports a failed service: a lost connection ends the session, anything else is logged (the first
    /// ten, then one in a thousand).
    fn fail(&mut self, what: &str, error: &RtiError) {
        if error.kind == ExceptionKind::NotConnected {
            self.shared.lose(format!("{what}: {error}"));
            return;
        }
        self.failures += 1;
        if self.failures <= 10 || self.failures.is_multiple_of(1000) {
            warn!(failures = self.failures, "{what} failed: {error}");
        }
    }

    fn command(&mut self, command: HlaCommand) {
        match command {
            HlaCommand::Register { key, class, name, values, tag } => {
                self.register(key, class, &name, &values, &tag)
            }
            HlaCommand::Update { key, values, tag } => self.update(key, &values, &tag),
            HlaCommand::Delete { key } => {
                let Some(registered) = self.objects.remove(&key) else { return };
                self.shared
                    .registered
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .remove(&registered.object);
                if let Err(error) = self.rti.delete_object_instance(&registered.object, b"") {
                    self.fail("Delete Object Instance", &error);
                }
            }
            HlaCommand::Send { class, values, tag } => {
                let Some(table) = self.table() else { return };
                let Some(handle) = table.interaction(class).cloned() else { return };
                let values = table.parameters_to_handles(class, &values);
                if let Err(error) = self.rti.send_interaction(&handle, &values, &tag) {
                    self.fail(&format!("Send Interaction {class}"), &error);
                }
            }
            HlaCommand::RequestUpdate { object, class } => {
                let Some(table) = self.table() else { return };
                let attributes = table.attributes_of_class(class);
                if attributes.is_empty() {
                    return;
                }
                if let Err(error) =
                    self.rti.request_instance_attribute_value_update(&object, &attributes, b"")
                {
                    self.fail("Request Attribute Value Update", &error);
                }
            }
        }
    }

    /// Reserves `name`, waiting for the answer of the RTI; false when refused or not answered in time.
    fn reserve(&mut self, name: &str) -> bool {
        // Answers to earlier reservations given up on are stale.
        while self.reservations.try_recv().is_ok() {}
        if let Err(error) = self.rti.reserve_object_instance_name(name) {
            debug!(name, "name not reserved: {error}");
            return false;
        }
        let deadline = Instant::now() + self.reservation_timeout;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.reservations.recv_timeout(left) {
                Ok((answered, success)) if answered == name => return success,
                Ok(_) => continue,
                Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => return false,
            }
        }
    }

    fn register(
        &mut self,
        key: ObjectKey,
        class: ObjectClass,
        name: &str,
        values: &AttributeValues,
        tag: &[u8],
    ) {
        let Some(class_handle) = self.table().and_then(|table| table.class(class)).cloned() else {
            self.report_failure(key, format!("the FOM has no class {}", class.name()));
            return;
        };
        let reserved = self.reserve(name);
        // A name reserved earlier by this federate (an object deleted and heard again) can be used
        // without a new reservation.
        let registered = match self.rti.register_object_instance_with_name(&class_handle, name) {
            Ok(object) => Ok((object, name.to_owned())),
            Err(error) => {
                if reserved {
                    debug!(name, "registration with the reserved name failed: {error}");
                }
                self.rti.register_object_instance(&class_handle).and_then(|object| {
                    let given = self.rti.get_object_instance_name(&object)?;
                    Ok((object, given))
                })
            }
        };
        let (object, given) = match registered {
            Ok(registered) => registered,
            Err(error) => {
                self.fail(&format!("Register Object Instance {name}"), &error);
                self.report_failure(key, error.to_string());
                return;
            }
        };
        self.shared.registered.lock().unwrap_or_else(PoisonError::into_inner).insert(object.clone(), class);
        self.objects.insert(key, Registered { object: object.clone(), class });
        self.shared.send(HlaEvent::Registered { key, object, name: given });
        self.update(key, values, tag);
    }

    fn report_failure(&self, key: ObjectKey, reason: String) {
        self.shared.send(HlaEvent::RegistrationFailed { key, reason });
    }

    fn update(&mut self, key: ObjectKey, values: &AttributeValues, tag: &[u8]) {
        let Some(registered) = self.objects.get(&key) else { return };
        let Some(table) = self.table() else { return };
        let handles = table.to_handles(registered.class, values);
        if handles.is_empty() {
            return;
        }
        let object = registered.object.clone();
        if let Err(error) = self.rti.update_attribute_values(&object, &handles, tag) {
            self.fail("Update Attribute Values", &error);
        }
    }
}

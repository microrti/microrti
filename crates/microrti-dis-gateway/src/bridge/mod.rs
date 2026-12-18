//! The core of the gateway: a deterministic state machine without input or output of its own.
//!
//! It is fed DIS datagrams ([`Bridge::on_datagram`]), events of the federation ([`Bridge::on_hla`]) and
//! the passing of time ([`Bridge::on_tick`]); it answers with [`Output`]s: PDUs to send on DIS, commands
//! for the federation. The network and the RTI are elsewhere (`crate::net`, `crate::hla`), so every rule
//! below is tested without either.
//!
//! # Who owns what
//!
//! Every object belongs to one side. An object heard first on DIS is a *DIS object*: the gateway
//! registers it in the federation and keeps it updated. An object discovered in the federation is a
//! *federation object*: the gateway sends it to DIS. The anti-echo rules follow from that, in three
//! layers:
//!
//! 1. every PDU sent is fingerprinted ([`echo::EchoFilter`]); the same octets coming back are dropped;
//! 2. a DIS PDU about a federation object (its entity, its transmitter, an event it fired) is dropped,
//!    whatever its octets: a late echo, or another simulator using the same identifier;
//! 3. a federation object whose DIS identifier is used by a DIS object is not sent to DIS (a conflict,
//!    logged), and interactions about DIS objects are not sent back to DIS. The gateway never receives
//!    reflections of its own objects nor its own interactions (the RTI does not deliver them, and the
//!    federate adapter drops any callback produced by this federate).
//!
//! # Life cycle
//!
//! A DIS object silent for longer than its timeout is deleted from the federation, and so is an entity
//! whose appearance says it is deactivated. A federation object is sent to DIS at each reflection and at
//! least once per heartbeat, its position extrapolated by its dead reckoning algorithm; when it is
//! removed, a last Entity State says it is deactivated. When the link to the federation is lost, every
//! federation object is deactivated on DIS; when it comes back, every DIS object is registered again.

pub mod echo;
pub mod stats;

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::time::{Duration, Instant, SystemTime};

use microrti_client::{Bytes, ObjectInstanceHandle};
use tracing::{debug, info, warn};

use crate::config::{Config, TranslateConfig, seconds};
use crate::dis::frame::{Frame, FrameIssue, PduHeader, SplitOptions, split};
use crate::dis::legacy::Legacy;
use crate::dis::mapping;
use crate::dis::names::pdu_type_name;
use crate::dis::pdu::{
    self, Body, Detonation, EntityState, EntityStateUpdate, Fire, Receiver, Signal, Transmitter,
};
use crate::dis::timestamp::timestamp_at;
use crate::dis::wire::EntityId;
use crate::geo::{DeadReckoning, EulerAngles, KinematicState, Vector3, extrapolate};
use crate::rpr::datatypes::{Spatial, Vector32, WorldLocation};
use crate::rpr::encoding::RtiObjectId;
use crate::rpr::radio::{RadioSignal, ReceiverAttributes, TransmitterAttributes};
use crate::rpr::{
    AttributeName, AttributeValues, EntityAttributes, InteractionClass, MunitionDetonation, ObjectClass,
    ParameterValues, WeaponFire, class_of,
};

pub use echo::EchoFilter;
pub use stats::Stats;

/// The settings of the core.
#[derive(Clone, Debug)]
pub struct BridgeConfig {
    /// The exercise.
    pub exercise: u8,
    /// The DIS version of the PDUs sent.
    pub output_version: u8,
    /// Whether timestamps are marked absolute.
    pub absolute_timestamps: bool,
    /// The cutting of datagrams.
    pub split: SplitOptions,
    /// The tolerance for older simulators.
    pub legacy: Legacy,
    /// What is translated.
    pub translate: TranslateConfig,
    /// Silence after which a DIS entity is deleted.
    pub entity_timeout: Duration,
    /// Silence after which a DIS transmitter or receiver is deleted.
    pub radio_timeout: Duration,
    /// Heartbeat of federation entities on DIS.
    pub heartbeat: Duration,
    /// Heartbeat of federation transmitters and receivers on DIS.
    pub radio_heartbeat: Duration,
    /// How long the PDUs sent are remembered.
    pub echo_window: Duration,
}

impl BridgeConfig {
    /// The settings of a configuration.
    pub fn from_config(config: &Config) -> Self {
        BridgeConfig {
            exercise: config.dis.exercise_id,
            output_version: config.dis.output_version,
            absolute_timestamps: config.dis.timestamp == crate::config::TimestampKind::Absolute,
            split: SplitOptions {
                accept_versions: config.legacy.accept_versions.clone(),
                lenient_length: config.legacy.lenient_length,
                realign_bundles: config.legacy.realign_bundles,
            },
            legacy: Legacy::new(config.legacy.clean_marking, &config.legacy.senders),
            translate: config.translate.clone(),
            entity_timeout: seconds(config.timing.entity_timeout),
            radio_timeout: seconds(config.timing.radio_timeout),
            heartbeat: seconds(config.timing.heartbeat),
            radio_heartbeat: seconds(config.timing.radio_heartbeat),
            echo_window: seconds(config.timing.echo_window),
        }
    }
}

impl Default for BridgeConfig {
    fn default() -> Self {
        BridgeConfig::from_config(&Config::default())
    }
}

/// A moment: the monotonic clock for durations, the wall clock for DIS timestamps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Moment {
    /// Monotonic time.
    pub now: Instant,
    /// Wall-clock time.
    pub wall: SystemTime,
}

impl Moment {
    /// The current moment.
    pub fn current() -> Self {
        Moment { now: Instant::now(), wall: SystemTime::now() }
    }

    /// The moment `duration` later.
    pub fn after(self, duration: Duration) -> Self {
        Moment { now: self.now + duration, wall: self.wall + duration }
    }
}

/// The gateway's own identifier of an object it registers in the federation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ObjectKey(pub u64);

/// What the core asks of the federation.
#[derive(Clone, Debug, PartialEq)]
pub enum HlaCommand {
    /// Register an object, preferably under `name`, and give it its first values.
    Register {
        /// The gateway's key.
        key: ObjectKey,
        /// The class.
        class: ObjectClass,
        /// The preferred object instance name.
        name: String,
        /// The values.
        values: AttributeValues,
        /// The user-supplied tag.
        tag: Bytes,
    },
    /// Update attributes of a registered object.
    Update {
        /// The gateway's key.
        key: ObjectKey,
        /// The values.
        values: AttributeValues,
        /// The user-supplied tag.
        tag: Bytes,
    },
    /// Delete a registered object.
    Delete {
        /// The gateway's key.
        key: ObjectKey,
    },
    /// Send an interaction.
    Send {
        /// The class.
        class: InteractionClass,
        /// The values.
        values: ParameterValues,
        /// The user-supplied tag.
        tag: Bytes,
    },
    /// Ask the owner of a discovered object for its current values.
    RequestUpdate {
        /// The object.
        object: ObjectInstanceHandle,
        /// Its class.
        class: ObjectClass,
    },
}

/// What the federation tells the core.
#[derive(Clone, Debug, PartialEq)]
pub enum HlaEvent {
    /// An object the gateway asked to register is registered.
    Registered {
        /// The gateway's key.
        key: ObjectKey,
        /// The object.
        object: ObjectInstanceHandle,
        /// Its name, which may differ from the one asked for.
        name: String,
    },
    /// An object could not be registered.
    RegistrationFailed {
        /// The gateway's key.
        key: ObjectKey,
        /// Why.
        reason: String,
    },
    /// An object of another federate is discovered.
    Discovered {
        /// The object.
        object: ObjectInstanceHandle,
        /// Its class as known to the gateway.
        class: ObjectClass,
        /// Its name.
        name: String,
    },
    /// Attribute values of a discovered object.
    Reflected {
        /// The object.
        object: ObjectInstanceHandle,
        /// The values.
        values: AttributeValues,
        /// The user-supplied tag.
        tag: Bytes,
    },
    /// A discovered object is removed.
    Removed {
        /// The object.
        object: ObjectInstanceHandle,
    },
    /// An interaction of another federate.
    Received {
        /// The class.
        class: InteractionClass,
        /// The values.
        values: ParameterValues,
        /// The user-supplied tag.
        tag: Bytes,
    },
    /// Another federate asks for the values of an object of the gateway.
    ProvideUpdate {
        /// The object.
        object: ObjectInstanceHandle,
        /// The attributes asked for.
        attributes: Vec<AttributeName>,
    },
}

/// What the core produces.
#[derive(Clone, Debug, PartialEq)]
pub enum Output {
    /// A PDU to send on DIS.
    Dis(Vec<u8>),
    /// A command for the federation.
    Hla(HlaCommand),
}

/// The DIS identity of an object.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DisKey {
    /// An entity.
    Entity(EntityId),
    /// A transmitter: its entity and radio number.
    Transmitter(EntityId, u16),
    /// A receiver: its entity and radio number.
    Receiver(EntityId, u16),
}

impl DisKey {
    /// The object instance name the gateway asks for: `dis.<site>.<application>.<entity>`, with `.tx<n>`
    /// or `.rx<n>` for radios.
    pub fn object_name(&self) -> String {
        let entity =
            |id: &EntityId| format!("dis.{}.{}.{}", id.address.site, id.address.application, id.number);
        match self {
            DisKey::Entity(id) => entity(id),
            DisKey::Transmitter(id, radio) => format!("{}.tx{radio}", entity(id)),
            DisKey::Receiver(id, radio) => format!("{}.rx{radio}", entity(id)),
        }
    }

    /// The key of a name made by [`DisKey::object_name`].
    pub fn from_object_name(name: &str) -> Option<DisKey> {
        let rest = name.strip_prefix("dis.")?;
        let mut parts = rest.split('.');
        let mut number = || parts.next().and_then(|part| part.parse::<u16>().ok());
        let id = EntityId::new(number()?, number()?, number()?);
        match parts.next() {
            None => Some(DisKey::Entity(id)),
            Some(radio) => {
                let (transmitter, number) = if let Some(n) = radio.strip_prefix("tx") {
                    (true, n)
                } else {
                    (false, radio.strip_prefix("rx")?)
                };
                let number = number.parse().ok()?;
                if parts.next().is_some() {
                    return None;
                }
                Some(if transmitter { DisKey::Transmitter(id, number) } else { DisKey::Receiver(id, number) })
            }
        }
    }

    fn entity(&self) -> EntityId {
        match self {
            DisKey::Entity(id) | DisKey::Transmitter(id, _) | DisKey::Receiver(id, _) => *id,
        }
    }

    fn is_radio(&self) -> bool {
        !matches!(self, DisKey::Entity(_))
    }
}

/// What follows the timestamp in the tag of everything a gateway brings from DIS into the federation.
pub const GATEWAY_MARK: &str = "/DIS";

/// The user-supplied tag of an update or interaction from DIS: the DIS timestamp as eight hexadecimal
/// ASCII digits, as the RPR FOM asks, then [`GATEWAY_MARK`], by which other gateways know that it came
/// from DIS.
pub fn timestamp_tag(timestamp: u32) -> Bytes {
    Bytes::from(format!("{timestamp:08X}{GATEWAY_MARK}"))
}

/// Whether a tag says that a gateway brought the value from DIS.
pub fn is_gateway_tag(tag: &[u8]) -> bool {
    tag.get(8..).is_some_and(|rest| rest.starts_with(GATEWAY_MARK.as_bytes()))
}

/// The DIS timestamp of a tag made by [`timestamp_tag`] (the first eight octets).
pub fn tag_timestamp(tag: &[u8]) -> Option<u32> {
    let digits = std::str::from_utf8(tag.get(..8)?).ok()?;
    u32::from_str_radix(digits, 16).ok()
}

/// A DIS object registered (or being registered) in the federation.
#[derive(Debug)]
struct DisObject {
    key: ObjectKey,
    class: ObjectClass,
    name: String,
    last_heard: Instant,
    /// The values the federation has.
    sent: AttributeValues,
    /// Whether it is registered in the current session with the federation.
    registered: bool,
    /// Whether the last registration was refused (logged once).
    refused: bool,
    object: Option<ObjectInstanceHandle>,
}

/// The kind of a federation object.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Entity,
    Transmitter,
    Receiver,
}

/// An object of the federation.
#[derive(Debug)]
struct HlaObject {
    kind: Kind,
    name: String,
    values: AttributeValues,
    /// Its DIS identity, once its values give one.
    dis: Option<DisKey>,
    conflict: bool,
    /// A transmitter's stream tag.
    stream_tag: Option<u64>,
    /// Whether another gateway brought it from DIS (its updates carry [`GATEWAY_MARK`]).
    from_gateway: bool,
    /// When its `Spatial` last came: where dead reckoning starts.
    spatial_at: Option<Instant>,
    /// When it was last sent to DIS.
    sent_at: Option<Instant>,
}

/// The core of the gateway.
#[derive(Debug)]
pub struct Bridge {
    config: BridgeConfig,
    echo: EchoFilter,
    dis_objects: BTreeMap<DisKey, DisObject>,
    dis_by_key: BTreeMap<ObjectKey, DisKey>,
    dis_by_name: BTreeMap<String, DisKey>,
    dis_by_object: BTreeMap<ObjectInstanceHandle, DisKey>,
    hla_objects: BTreeMap<ObjectInstanceHandle, HlaObject>,
    hla_by_dis: BTreeMap<DisKey, ObjectInstanceHandle>,
    hla_by_name: BTreeMap<String, ObjectInstanceHandle>,
    /// Federation transmitters by stream tag: how encoded audio names its transmitter.
    hla_by_stream: BTreeMap<u64, ObjectInstanceHandle>,
    next_key: u64,
    hla_up: bool,
    outputs: Vec<Output>,
    stats: Stats,
}

/// How many PDUs the echo filter remembers at most.
const ECHO_CAPACITY: usize = 1 << 16;

impl Bridge {
    /// A core with no object, the federation not connected yet.
    pub fn new(config: BridgeConfig) -> Self {
        Bridge {
            echo: EchoFilter::new(config.echo_window, ECHO_CAPACITY),
            config,
            dis_objects: BTreeMap::new(),
            dis_by_key: BTreeMap::new(),
            dis_by_name: BTreeMap::new(),
            dis_by_object: BTreeMap::new(),
            hla_objects: BTreeMap::new(),
            hla_by_dis: BTreeMap::new(),
            hla_by_name: BTreeMap::new(),
            hla_by_stream: BTreeMap::new(),
            next_key: 1,
            hla_up: false,
            outputs: Vec::new(),
            stats: Stats::default(),
        }
    }

    /// The outputs produced since the last call.
    pub fn drain(&mut self) -> Vec<Output> {
        std::mem::take(&mut self.outputs)
    }

    /// The counters.
    pub fn stats(&self) -> &Stats {
        &self.stats
    }

    /// How many DIS objects are in the federation, and how many federation objects are on DIS.
    pub fn object_counts(&self) -> (usize, usize) {
        (self.dis_objects.len(), self.hla_objects.len())
    }

    /// Whether the link to the federation is up.
    pub fn is_hla_up(&self) -> bool {
        self.hla_up
    }

    // ---- the federation link ----

    /// The link to the federation is up: every DIS object is registered (again).
    pub fn hla_connected(&mut self, at: Moment) {
        self.hla_up = true;
        let tag = timestamp_tag(self.now_timestamp(at));
        let keys: Vec<DisKey> = self.dis_objects.keys().copied().collect();
        for key in keys {
            self.register(key, tag.clone());
        }
    }

    /// The link to the federation is lost: every federation object leaves DIS, every DIS object will be
    /// registered again.
    pub fn hla_lost(&mut self, at: Moment) {
        self.hla_up = false;
        self.deactivate_federation_objects(at);
        self.dis_by_name.clear();
        for (key, object) in &mut self.dis_objects {
            object.registered = false;
            object.object = None;
            // A name the RTI chose in the lost session is of no use in the next one.
            object.name = key.object_name();
            self.dis_by_name.insert(object.name.clone(), *key);
        }
        self.dis_by_object.clear();
    }

    /// The gateway stops: every federation object leaves DIS. The DIS objects leave the federation when
    /// the gateway resigns.
    pub fn shutdown(&mut self, at: Moment) {
        self.deactivate_federation_objects(at);
    }

    fn deactivate_federation_objects(&mut self, at: Moment) {
        let objects: Vec<ObjectInstanceHandle> = self.hla_objects.keys().cloned().collect();
        for object in objects {
            self.leave_dis(&object, at);
        }
        self.hla_objects.clear();
        self.hla_by_dis.clear();
        self.hla_by_name.clear();
        self.hla_by_stream.clear();
    }

    // ---- DIS in ----

    /// A datagram from the DIS network.
    pub fn on_datagram(&mut self, datagram: &[u8], source: SocketAddr, at: Moment) {
        self.stats.datagrams_in += 1;
        let cut = split(datagram, &self.config.split);
        for issue in &cut.issues {
            self.stats.frame_issues += 1;
            match issue {
                FrameIssue::Garbage { offset, len, reason } => {
                    debug!(%source, offset, len, "dropped octets of a datagram: {reason}");
                }
                FrameIssue::BadLength { offset, length, available } => {
                    debug!(%source, offset, length, available, "dropped the end of a datagram: bad length field");
                }
            }
        }
        for frame in &cut.frames {
            self.on_frame(frame, source, at);
        }
    }

    fn on_frame(&mut self, frame: &Frame<'_>, source: SocketAddr, at: Moment) {
        let header = frame.header;
        *self.stats.pdus_in.entry(header.pdu_type).or_insert(0) += 1;
        if header.exercise != self.config.exercise {
            self.stats.other_exercise += 1;
            return;
        }
        if self.echo.is_echo(frame.octets, at.now) {
            self.stats.echoes += 1;
            return;
        }
        if frame.length_repaired {
            self.stats.length_repaired += 1;
        }
        if !pdu::is_translated(header.pdu_type) {
            self.not_translated(frame, source);
            return;
        }
        let decoded = match pdu::decode(frame) {
            Ok(Some(decoded)) => decoded,
            Ok(None) => return,
            Err(error) => {
                self.stats.malformed += 1;
                debug!(%source, pdu = pdu_type_name(header.pdu_type), version = header.version, "malformed PDU: {error}");
                return;
            }
        };
        if !self.config.translate.dis_to_hla {
            self.stats.switched_off += 1;
            return;
        }
        let tag = timestamp_tag(header.timestamp);
        match decoded.body {
            Body::EntityState(pdu) if self.config.translate.entities => self.entity_state(&pdu, tag, at),
            Body::EntityStateUpdate(pdu) if self.config.translate.entities => {
                self.entity_state_update(&pdu, tag, at)
            }
            Body::Fire(pdu) if self.config.translate.warfare => self.fire(&pdu, tag),
            Body::Detonation(pdu) if self.config.translate.warfare => self.detonation(&pdu, tag),
            Body::Transmitter(pdu) if self.config.translate.radio => self.transmitter(&pdu, tag, at),
            Body::Signal(pdu) if self.config.translate.radio => self.signal(&pdu, tag),
            Body::Receiver(pdu) if self.config.translate.radio => self.receiver(&pdu, tag, at),
            _ => self.stats.switched_off += 1,
        }
    }

    fn not_translated(&mut self, frame: &Frame<'_>, source: SocketAddr) {
        let header = frame.header;
        let count = self.stats.not_translated.entry(header.pdu_type).or_insert(0);
        *count += 1;
        if *count == 1 {
            let preview: String = frame
                .octets
                .iter()
                .take(48)
                .map(|octet| format!("{octet:02x}"))
                .collect::<Vec<_>>()
                .join(" ");
            let name = pdu_type_name(header.pdu_type);
            if name == "unknown" {
                warn!(%source, pdu_type = header.pdu_type, version = header.version, family = header.family,
                    length = frame.octets.len(), "first PDU of an unknown type, passed over (not translated): {preview}");
            } else {
                info!(%source, pdu = name, pdu_type = header.pdu_type, version = header.version,
                    length = frame.octets.len(), "first PDU of a type the gateway does not translate, passed over: {preview}");
            }
        }
    }

    /// Whether a DIS PDU about `key` concerns a federation object (layer 2 of the anti-echo).
    fn owned_by_federation(&mut self, key: &DisKey) -> bool {
        let owned = self.hla_by_dis.contains_key(key);
        if owned {
            self.stats.owned_by_federation += 1;
        }
        owned
    }

    fn allocate_key(&mut self) -> ObjectKey {
        let key = ObjectKey(self.next_key);
        self.next_key += 1;
        key
    }

    /// Records a new DIS object and registers it.
    fn new_dis_object(
        &mut self,
        dis: DisKey,
        class: ObjectClass,
        values: AttributeValues,
        tag: Bytes,
        at: Moment,
    ) {
        let key = self.allocate_key();
        let name = dis.object_name();
        debug!(dis = ?dis, class = %class, name, "new DIS object");
        self.dis_by_key.insert(key, dis);
        self.dis_by_name.insert(name.clone(), dis);
        self.dis_objects.insert(
            dis,
            DisObject {
                key,
                class,
                name,
                last_heard: at.now,
                sent: values,
                registered: false,
                refused: false,
                object: None,
            },
        );
        self.register(dis, tag);
    }

    /// Asks the federation to register a DIS object with every value it has, when the link is up.
    fn register(&mut self, dis: DisKey, tag: Bytes) {
        if !self.hla_up {
            return;
        }
        let Some(object) = self.dis_objects.get_mut(&dis) else { return };
        object.registered = true;
        self.stats.registered += 1;
        let command = HlaCommand::Register {
            key: object.key,
            class: object.class,
            name: object.name.clone(),
            values: object.sent.clone(),
            tag,
        };
        self.outputs.push(Output::Hla(command));
    }

    /// Sends the values of a known DIS object that changed.
    fn update_dis_object(&mut self, dis: DisKey, values: AttributeValues, tag: Bytes, at: Moment) {
        let hla_up = self.hla_up;
        let Some(object) = self.dis_objects.get_mut(&dis) else { return };
        object.last_heard = at.now;
        let changed: AttributeValues =
            values.into_iter().filter(|(name, value)| object.sent.get(name) != Some(value)).collect();
        object.sent.extend(changed.clone());
        if !object.registered {
            // Not registered in this session (the federation was away, or refused it): try again, with
            // every value.
            self.register(dis, tag);
            return;
        }
        if changed.is_empty() {
            return;
        }
        if hla_up {
            self.stats.updates += 1;
            self.outputs.push(Output::Hla(HlaCommand::Update { key: object.key, values: changed, tag }));
        }
    }

    /// Deletes a DIS object from the federation; a federation object that used its DIS identifier may now
    /// go to DIS.
    fn delete_dis_object(&mut self, dis: DisKey, at: Moment) {
        let Some(object) = self.dis_objects.remove(&dis) else { return };
        self.dis_by_key.remove(&object.key);
        self.dis_by_name.remove(&object.name);
        if let Some(handle) = &object.object {
            self.dis_by_object.remove(handle);
        }
        if object.registered && self.hla_up {
            self.outputs.push(Output::Hla(HlaCommand::Delete { key: object.key }));
        }
        self.settle_conflict(dis, at);
    }

    /// Gives a DIS identifier that nobody uses any more to the first federation object that wanted it.
    fn settle_conflict(&mut self, dis: DisKey, at: Moment) {
        if self.dis_objects.contains_key(&dis) || self.hla_by_dis.contains_key(&dis) {
            return;
        }
        let waiting = self
            .hla_objects
            .iter()
            .find(|(_, object)| object.conflict && object.dis == Some(dis))
            .map(|(handle, _)| handle.clone());
        let Some(handle) = waiting else { return };
        if let Some(object) = self.hla_objects.get_mut(&handle) {
            info!(name = object.name, dis = ?dis, "conflict settled: the federation object now goes to DIS");
            object.conflict = false;
        }
        self.hla_by_dis.insert(dis, handle.clone());
        let timestamp = self.now_timestamp(at);
        self.send_federation_object(&handle, timestamp, at);
    }

    fn entity_state(&mut self, pdu: &EntityState, tag: Bytes, at: Moment) {
        let dis = DisKey::Entity(pdu.entity_id);
        if self.owned_by_federation(&dis) {
            return;
        }
        if pdu.appearance & crate::dis::appearance::DEACTIVATED != 0 {
            if self.dis_objects.contains_key(&dis) {
                debug!(entity = %pdu.entity_id, "DIS entity deactivated");
                self.stats.deactivated += 1;
                self.delete_dis_object(dis, at);
            }
            return;
        }
        let attributes = mapping::entity_attributes(pdu, &self.config.legacy);
        let class = class_of(&pdu.entity_type.into());
        let known_class = self.dis_objects.get(&dis).map(|object| object.class);
        if known_class.is_some_and(|known| known != class) {
            // The entity changed type to another class: a new object of the right class.
            self.delete_dis_object(dis, at);
        }
        let values = attributes.encode(class);
        if self.dis_objects.contains_key(&dis) {
            self.update_dis_object(dis, values, tag, at);
        } else {
            self.new_dis_object(dis, class, values, tag, at);
        }
    }

    fn entity_state_update(&mut self, pdu: &EntityStateUpdate, tag: Bytes, at: Moment) {
        let dis = DisKey::Entity(pdu.entity_id);
        if self.owned_by_federation(&dis) {
            return;
        }
        let Some(object) = self.dis_objects.get(&dis) else {
            // Without the type, the entity cannot be registered: wait for its Entity State.
            self.stats.switched_off += 1;
            return;
        };
        if pdu.appearance & crate::dis::appearance::DEACTIVATED != 0 {
            debug!(entity = %pdu.entity_id, "DIS entity deactivated");
            self.stats.deactivated += 1;
            self.delete_dis_object(dis, at);
            return;
        }
        let class = object.class;
        let (previous, _) = EntityAttributes::decode(&object.sent);
        let attributes = mapping::entity_update_attributes(pdu, &previous, &self.config.legacy);
        let values = attributes.encode(class);
        self.update_dis_object(dis, values, tag, at);
    }

    /// The name of an entity in the federation: a DIS object's, a federation object's, or none.
    fn name_of(&self, id: EntityId) -> RtiObjectId {
        if id.is_none() {
            return RtiObjectId::default();
        }
        let key = DisKey::Entity(id);
        if let Some(object) = self.dis_objects.get(&key) {
            return RtiObjectId::new(&object.name);
        }
        if let Some(object) = self.hla_by_dis.get(&key).and_then(|handle| self.hla_objects.get(handle)) {
            return RtiObjectId::new(&object.name);
        }
        RtiObjectId::default()
    }

    /// The DIS identity of a named object of the federation (or of the gateway).
    fn key_of_name(&self, name: &RtiObjectId) -> Option<DisKey> {
        if name.is_empty() {
            return None;
        }
        if let Some(object) =
            self.hla_by_name.get(name.as_str()).and_then(|handle| self.hla_objects.get(handle))
        {
            // An object in conflict (or brought from DIS by another gateway) does not speak for its DIS
            // identifier.
            return if object.conflict || object.from_gateway { None } else { object.dis };
        }
        if let Some(key) = self.dis_by_name.get(name.as_str()) {
            return Some(*key);
        }
        DisKey::from_object_name(name.as_str())
    }

    fn id_of(&self, name: &RtiObjectId) -> EntityId {
        self.key_of_name(name).map(|key| key.entity()).unwrap_or(EntityId::NONE)
    }

    fn send_interaction(&mut self, class: InteractionClass, values: ParameterValues, tag: Bytes) {
        if self.hla_up {
            self.stats.interactions_out += 1;
            self.outputs.push(Output::Hla(HlaCommand::Send { class, values, tag }));
        }
    }

    fn fire(&mut self, pdu: &Fire, tag: Bytes) {
        if self.owned_by_federation(&DisKey::Entity(pdu.firing)) {
            return;
        }
        let interaction = mapping::weapon_fire(pdu, &|id| self.name_of(id));
        self.send_interaction(InteractionClass::WeaponFire, interaction.encode(), tag);
    }

    fn detonation(&mut self, pdu: &Detonation, tag: Bytes) {
        if self.owned_by_federation(&DisKey::Entity(pdu.firing)) {
            return;
        }
        let interaction = mapping::munition_detonation(pdu, &|id| self.name_of(id));
        self.send_interaction(InteractionClass::MunitionDetonation, interaction.encode(), tag);
    }

    fn transmitter(&mut self, pdu: &Transmitter, tag: Bytes, at: Moment) {
        let dis = DisKey::Transmitter(pdu.entity_id, pdu.radio_number);
        if self.owned_by_federation(&dis) {
            return;
        }
        let values = mapping::transmitter_attributes(pdu, self.name_of(pdu.entity_id)).encode();
        if self.dis_objects.contains_key(&dis) {
            self.update_dis_object(dis, values, tag, at);
        } else {
            self.new_dis_object(dis, ObjectClass::RadioTransmitter, values, tag, at);
        }
    }

    fn receiver(&mut self, pdu: &Receiver, tag: Bytes, at: Moment) {
        let dis = DisKey::Receiver(pdu.entity_id, pdu.radio_number);
        if self.owned_by_federation(&dis) {
            return;
        }
        let heard = DisKey::Transmitter(pdu.transmitter_entity_id, pdu.transmitter_radio_number);
        let transmitter = if pdu.transmitter_entity_id.is_none() {
            RtiObjectId::default()
        } else if let Some(object) = self.dis_objects.get(&heard) {
            RtiObjectId::new(&object.name)
        } else if let Some(object) =
            self.hla_by_dis.get(&heard).and_then(|handle| self.hla_objects.get(handle))
        {
            RtiObjectId::new(&object.name)
        } else {
            RtiObjectId::default()
        };
        let values = mapping::receiver_attributes(pdu, self.name_of(pdu.entity_id), transmitter).encode();
        if self.dis_objects.contains_key(&dis) {
            self.update_dis_object(dis, values, tag, at);
        } else {
            self.new_dis_object(dis, ObjectClass::RadioReceiver, values, tag, at);
        }
    }

    fn signal(&mut self, pdu: &Signal, tag: Bytes) {
        let dis = DisKey::Transmitter(pdu.entity_id, pdu.radio_number);
        if self.owned_by_federation(&dis) {
            return;
        }
        let transmitter =
            self.dis_objects.get(&dis).map(|object| object.name.clone()).unwrap_or_else(|| dis.object_name());
        match mapping::radio_signal(pdu, RtiObjectId::new(&transmitter)) {
            Ok(signal) => self.send_interaction(signal.class(), signal.encode(), tag),
            Err(error) => {
                self.stats.malformed += 1;
                debug!(transmitter, "signal not translated: {error}");
            }
        }
    }

    // ---- the federation in ----

    /// An event of the federation. Events that arrive while the link is down belong to a lost session and
    /// are dropped.
    pub fn on_hla(&mut self, event: HlaEvent, at: Moment) {
        if !self.hla_up {
            return;
        }
        match event {
            HlaEvent::Registered { key, object, name } => self.registered(key, object, name),
            HlaEvent::RegistrationFailed { key, reason } => {
                let Some(dis) = self.dis_by_key.get(&key).copied() else { return };
                let Some(object) = self.dis_objects.get_mut(&dis) else { return };
                if !object.refused {
                    warn!(dis = ?dis, "the federation refused to register a DIS object (tried again at its next PDU): {reason}");
                }
                object.refused = true;
                object.registered = false;
            }
            HlaEvent::Discovered { object, class, name } => self.discovered(object, class, name),
            HlaEvent::Reflected { object, values, tag } => self.reflected(object, values, &tag, at),
            HlaEvent::Removed { object } => {
                if self.hla_objects.contains_key(&object) {
                    self.stats.removed += 1;
                    self.leave_dis(&object, at);
                    self.forget_federation_object(&object, at);
                }
            }
            HlaEvent::Received { class, values, tag } => self.received(class, &values, &tag, at),
            HlaEvent::ProvideUpdate { object, attributes } => self.provide_update(&object, &attributes, at),
        }
    }

    fn registered(&mut self, key: ObjectKey, handle: ObjectInstanceHandle, name: String) {
        let Some(dis) = self.dis_by_key.get(&key).copied() else { return };
        let Some(object) = self.dis_objects.get_mut(&dis) else { return };
        if !object.registered {
            // The answer to a registration of a session that is gone.
            return;
        }
        object.refused = false;
        if object.name != name {
            self.dis_by_name.remove(&object.name);
            self.dis_by_name.insert(name.clone(), dis);
            object.name = name;
        }
        object.object = Some(handle.clone());
        self.dis_by_object.insert(handle, dis);
    }

    fn discovered(&mut self, object: ObjectInstanceHandle, class: ObjectClass, name: String) {
        if self.dis_by_object.contains_key(&object) {
            return;
        }
        let kind = if class.is_a(ObjectClass::RadioTransmitter) {
            Kind::Transmitter
        } else if class.is_a(ObjectClass::RadioReceiver) {
            Kind::Receiver
        } else if class.is_entity() {
            Kind::Entity
        } else {
            return;
        };
        let wanted = match kind {
            Kind::Entity => self.config.translate.entities,
            Kind::Transmitter | Kind::Receiver => self.config.translate.radio,
        };
        if !wanted || !self.config.translate.hla_to_dis {
            return;
        }
        self.stats.discovered += 1;
        debug!(object = ?object, class = %class, name, "federation object discovered");
        self.hla_by_name.insert(name.clone(), object.clone());
        self.hla_objects.insert(
            object.clone(),
            HlaObject {
                kind,
                name,
                values: AttributeValues::new(),
                dis: None,
                conflict: false,
                stream_tag: None,
                from_gateway: false,
                spatial_at: None,
                sent_at: None,
            },
        );
        self.outputs.push(Output::Hla(HlaCommand::RequestUpdate { object, class }));
    }

    fn reflected(&mut self, handle: ObjectInstanceHandle, values: AttributeValues, tag: &[u8], at: Moment) {
        let relay = self.config.translate.relay_other_gateways;
        let Some(object) = self.hla_objects.get_mut(&handle) else { return };
        if is_gateway_tag(tag) && !relay {
            // A gateway brought it from DIS (perhaps this very network): never sent back to DIS.
            if !object.from_gateway {
                debug!(
                    name = object.name,
                    "federation object brought from DIS by a gateway: not sent to DIS"
                );
                self.stats.from_other_gateways += 1;
                object.from_gateway = true;
            }
            return;
        }
        if values.contains_key(&crate::rpr::attr::SPATIAL) {
            object.spatial_at = Some(at.now);
        }
        object.values.extend(values);
        let kind = object.kind;
        let dis = match kind {
            Kind::Entity => {
                let (attributes, _) = EntityAttributes::decode(&object.values);
                attributes.entity_identifier.map(|id| DisKey::Entity(id.into()))
            }
            Kind::Transmitter => {
                let (attributes, _) = TransmitterAttributes::decode(&object.values);
                if let Some(tag) = attributes.stream_tag
                    && object.stream_tag != Some(tag)
                {
                    if let Some(previous) = object.stream_tag.replace(tag) {
                        self.hla_by_stream.remove(&previous);
                    }
                    self.hla_by_stream.insert(tag, handle.clone());
                }
                attributes
                    .host_entity
                    .zip(attributes.radio_index)
                    .map(|(id, radio)| DisKey::Transmitter(id.into(), radio))
            }
            Kind::Receiver => {
                let (attributes, _) = ReceiverAttributes::decode(&object.values);
                attributes
                    .host_entity
                    .zip(attributes.radio_index)
                    .map(|(id, radio)| DisKey::Receiver(id.into(), radio))
            }
        };
        let Some(dis) = dis else { return };
        let mut released = None;
        if object.dis != Some(dis)
            && let Some(previous) = object.dis.replace(dis)
            && self.hla_by_dis.get(&previous) == Some(&handle)
        {
            self.hla_by_dis.remove(&previous);
            released = Some(previous);
        }
        let taken_by_other = self.hla_by_dis.get(&dis).is_some_and(|owner| owner != &handle);
        let conflict = self.dis_objects.contains_key(&dis) || taken_by_other;
        let Some(object) = self.hla_objects.get_mut(&handle) else { return };
        if conflict {
            if !object.conflict {
                warn!(name = object.name, dis = ?dis, "a federation object uses the DIS identifier of another object: \
                    not sent to DIS while the other one lives");
                self.stats.conflicts += 1;
                object.conflict = true;
            }
        } else {
            object.conflict = false;
            self.hla_by_dis.insert(dis, handle.clone());
            let timestamp = tag_timestamp(tag).unwrap_or_else(|| self.now_timestamp(at));
            self.send_federation_object(&handle, timestamp, at);
        }
        if let Some(previous) = released {
            self.settle_conflict(previous, at);
        }
    }

    fn forget_federation_object(&mut self, handle: &ObjectInstanceHandle, at: Moment) {
        let Some(object) = self.hla_objects.remove(handle) else { return };
        if self.hla_by_name.get(&object.name) == Some(handle) {
            self.hla_by_name.remove(&object.name);
        }
        if let Some(tag) = object.stream_tag
            && self.hla_by_stream.get(&tag) == Some(handle)
        {
            self.hla_by_stream.remove(&tag);
        }
        if let Some(dis) = object.dis
            && self.hla_by_dis.get(&dis) == Some(handle)
        {
            self.hla_by_dis.remove(&dis);
            self.settle_conflict(dis, at);
        }
    }

    /// The PDU of a federation object at `at`: its position extrapolated from the last `Spatial` it
    /// reported.
    fn federation_pdu(&self, object: &HlaObject, at: Moment, leaving: bool) -> Option<Body> {
        match object.kind {
            Kind::Entity => {
                let (mut attributes, issues) = EntityAttributes::decode(&object.values);
                if !issues.is_empty() {
                    debug!(name = object.name, ?issues, "unreadable attribute values");
                }
                if let (Some(spatial), Some(since)) = (attributes.spatial, object.spatial_at) {
                    attributes.spatial =
                        Some(extrapolated(&spatial, at.now.saturating_duration_since(since)));
                }
                mapping::entity_state(&attributes, leaving).map(Body::EntityState)
            }
            Kind::Transmitter => {
                let (mut attributes, _) = TransmitterAttributes::decode(&object.values);
                if leaving {
                    attributes.status = Some(0);
                }
                mapping::transmitter_pdu(&attributes).map(Body::Transmitter)
            }
            Kind::Receiver => {
                let (mut attributes, _) = ReceiverAttributes::decode(&object.values);
                if leaving {
                    attributes.status = Some(0);
                }
                let heard = attributes.transmitter.as_ref().and_then(|name| self.key_of_name(name));
                let heard = match heard {
                    Some(DisKey::Transmitter(entity, radio)) => (entity, radio),
                    _ => (EntityId::NONE, 0),
                };
                mapping::receiver_pdu(&attributes, heard).map(Body::Receiver)
            }
        }
    }

    /// Sends a federation object to DIS; whether a PDU went.
    fn send_federation_object(&mut self, handle: &ObjectInstanceHandle, timestamp: u32, at: Moment) -> bool {
        let Some(object) = self.hla_objects.get(handle) else { return false };
        if object.conflict || object.from_gateway || object.dis.is_none() {
            return false;
        }
        let Some(body) = self.federation_pdu(object, at, false) else { return false };
        self.send_pdu(&body, timestamp, at);
        if let Some(object) = self.hla_objects.get_mut(handle) {
            object.sent_at = Some(at.now);
        }
        true
    }

    /// A federation object leaves DIS: a last PDU says so, if it was ever sent.
    fn leave_dis(&mut self, handle: &ObjectInstanceHandle, at: Moment) {
        let Some(object) = self.hla_objects.get(handle) else { return };
        if object.sent_at.is_none() || object.conflict || object.from_gateway {
            return;
        }
        if let Some(body) = self.federation_pdu(object, at, true) {
            let timestamp = self.now_timestamp(at);
            self.send_pdu(&body, timestamp, at);
        }
    }

    fn received(&mut self, class: InteractionClass, values: &ParameterValues, tag: &[u8], at: Moment) {
        self.stats.interactions_in += 1;
        let translate = &self.config.translate;
        let wanted = translate.hla_to_dis
            && match class {
                InteractionClass::WeaponFire | InteractionClass::MunitionDetonation => translate.warfare,
                _ => translate.radio,
            };
        if !wanted {
            return;
        }
        if is_gateway_tag(tag) && !self.config.translate.relay_other_gateways {
            // A gateway brought it from DIS: it is on DIS already (perhaps this very network).
            self.stats.from_other_gateways += 1;
            return;
        }
        let timestamp = tag_timestamp(tag).unwrap_or_else(|| self.now_timestamp(at));
        // An event of a DIS entity (or of a federation object that cannot speak for its DIS identifier)
        // is not sent: it is on DIS already, or would be sent under another simulator's identifier.
        let is_dis_object = |bridge: &Bridge, name: &RtiObjectId| {
            if name.is_empty() {
                return false;
            }
            if let Some(object) =
                bridge.hla_by_name.get(name.as_str()).and_then(|h| bridge.hla_objects.get(h))
            {
                return object.conflict || object.from_gateway;
            }
            bridge.dis_by_name.contains_key(name.as_str())
                || DisKey::from_object_name(name.as_str())
                    .is_some_and(|key| bridge.dis_objects.contains_key(&key))
        };
        let body = match class {
            InteractionClass::WeaponFire => {
                let (fire, issues) = WeaponFire::decode(values);
                self.stats.unreadable_values += issues.len() as u64;
                if is_dis_object(self, &fire.firing_object) {
                    // An event of a DIS entity: it is on DIS already.
                    self.stats.owned_by_federation += 1;
                    return;
                }
                Body::Fire(mapping::fire_pdu(&fire, &|name| self.id_of(name)))
            }
            InteractionClass::MunitionDetonation => {
                let (detonation, issues) = MunitionDetonation::decode(values);
                self.stats.unreadable_values += issues.len() as u64;
                if is_dis_object(self, &detonation.firing_object) {
                    self.stats.owned_by_federation += 1;
                    return;
                }
                Body::Detonation(mapping::detonation_pdu(&detonation, &|name| self.id_of(name)))
            }
            _ => {
                let Some((signal, issues)) = RadioSignal::decode(class, values) else { return };
                self.stats.unreadable_values += issues.len() as u64;
                let Some(transmitter) = self.signal_transmitter(&signal) else {
                    debug!(class = %class, "radio signal of an unknown transmitter, not sent to DIS");
                    return;
                };
                match mapping::signal_pdu(&signal, transmitter) {
                    Ok(pdu) => Body::Signal(pdu),
                    Err(error) => {
                        self.stats.encode_errors += 1;
                        debug!("radio signal not sent to DIS: {error}");
                        return;
                    }
                }
            }
        };
        self.send_pdu(&body, timestamp, at);
    }

    /// The DIS transmitter of a federation signal, `None` when unknown or when it is a DIS transmitter
    /// (whose signals are on DIS already).
    fn signal_transmitter(&mut self, signal: &RadioSignal) -> Option<(EntityId, u16)> {
        let key = match signal {
            RadioSignal::EncodedAudio(audio) => {
                let tag = audio.stream_tag;
                match self.hla_by_stream.get(&tag).and_then(|handle| self.hla_objects.get(handle)) {
                    Some(object) => object.dis?,
                    None => {
                        let (entity, radio) = mapping::from_stream_tag(tag);
                        DisKey::Transmitter(entity, radio)
                    }
                }
            }
            RadioSignal::RawBinary(binary) | RadioSignal::ApplicationSpecific(binary, _) => {
                self.key_of_name(&binary.transmitter)?
            }
            RadioSignal::DatabaseIndex(index) => self.key_of_name(&index.transmitter)?,
        };
        if self.dis_objects.contains_key(&key) {
            self.stats.owned_by_federation += 1;
            return None;
        }
        match key {
            DisKey::Transmitter(entity, radio) => Some((entity, radio)),
            _ => None,
        }
    }

    fn provide_update(&mut self, handle: &ObjectInstanceHandle, attributes: &[AttributeName], at: Moment) {
        let Some(dis) = self.dis_by_object.get(handle) else { return };
        let Some(object) = self.dis_objects.get(dis) else { return };
        let values: AttributeValues = object
            .sent
            .iter()
            .filter(|(name, _)| attributes.contains(name))
            .map(|(name, value)| (*name, value.clone()))
            .collect();
        if !values.is_empty() && self.hla_up {
            self.stats.updates += 1;
            let tag = timestamp_tag(timestamp_at(at.wall, self.config.absolute_timestamps));
            self.outputs.push(Output::Hla(HlaCommand::Update { key: object.key, values, tag }));
        }
    }

    // ---- time ----

    /// The passing of time: timeouts of DIS objects, heartbeats of federation objects.
    pub fn on_tick(&mut self, at: Moment) {
        let expired: Vec<DisKey> = self
            .dis_objects
            .iter()
            .filter(|(key, object)| {
                let timeout =
                    if key.is_radio() { self.config.radio_timeout } else { self.config.entity_timeout };
                at.now.saturating_duration_since(object.last_heard) > timeout
            })
            .map(|(key, _)| *key)
            .collect();
        for key in expired {
            info!(dis = ?key, "DIS object silent for too long: deleted from the federation");
            self.stats.timed_out += 1;
            self.delete_dis_object(key, at);
        }
        let due: Vec<ObjectInstanceHandle> = self
            .hla_objects
            .iter()
            .filter(|(_, object)| {
                let period = if object.kind == Kind::Entity {
                    self.config.heartbeat
                } else {
                    self.config.radio_heartbeat
                };
                object.sent_at.is_some_and(|sent| at.now.saturating_duration_since(sent) >= period)
            })
            .map(|(handle, _)| handle.clone())
            .collect();
        let timestamp = self.now_timestamp(at);
        for handle in due {
            if self.send_federation_object(&handle, timestamp, at) {
                self.stats.heartbeats += 1;
            }
        }
    }

    // ---- DIS out ----

    fn now_timestamp(&self, at: Moment) -> u32 {
        timestamp_at(at.wall, self.config.absolute_timestamps)
    }

    fn send_pdu(&mut self, body: &Body, timestamp: u32, at: Moment) {
        let header = PduHeader {
            version: self.config.output_version,
            exercise: self.config.exercise,
            pdu_type: body.pdu_type(),
            family: body.family(),
            timestamp,
            length: 0,
            status: 0,
        };
        match pdu::encode(&header, body) {
            Ok(octets) => {
                self.echo.remember(&octets, at.now);
                *self.stats.pdus_out.entry(body.pdu_type()).or_insert(0) += 1;
                self.outputs.push(Output::Dis(octets));
            }
            Err(error) => {
                self.stats.encode_errors += 1;
                debug!(pdu = pdu_type_name(body.pdu_type()), "PDU not sent: {error}");
            }
        }
    }
}

/// `Spatial` extrapolated by its dead reckoning algorithm.
fn extrapolated(spatial: &Spatial, elapsed: Duration) -> Spatial {
    let algorithm = DeadReckoning::from_number(spatial.algorithm);
    if !algorithm.moves() || spatial.is_frozen {
        return *spatial;
    }
    let vector = |v: Vector32| Vector3::new(f64::from(v.x), f64::from(v.y), f64::from(v.z));
    let state = KinematicState {
        position: Vector3::new(spatial.world_location.x, spatial.world_location.y, spatial.world_location.z),
        orientation: EulerAngles {
            psi: f64::from(spatial.orientation.x),
            theta: f64::from(spatial.orientation.y),
            phi: f64::from(spatial.orientation.z),
        },
        velocity: vector(spatial.velocity),
        acceleration: vector(spatial.acceleration),
        angular_velocity: vector(spatial.angular_velocity),
    };
    let later = extrapolate(&state, algorithm, elapsed.as_secs_f64());
    let narrow = |v: Vector3| Vector32 { x: v.x as f32, y: v.y as f32, z: v.z as f32 };
    Spatial {
        world_location: WorldLocation { x: later.position.x, y: later.position.y, z: later.position.z },
        orientation: Vector32 {
            x: later.orientation.psi as f32,
            y: later.orientation.theta as f32,
            z: later.orientation.phi as f32,
        },
        velocity: narrow(later.velocity),
        ..*spatial
    }
}

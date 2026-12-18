//! DIS PDUs to the RPR FOM views and back, field by field.
//!
//! The conversions are direct: a decoded PDU gives the typed RPR view, which `crate::rpr` encodes into
//! attribute and parameter values; no intermediate model sits between. Entities are named in the RPR FOM
//! by their object instance names: the caller gives the functions that turn a DIS entity identifier into
//! a name and back, because only the gateway's state knows which objects exist.
//!
//! What the RPR FOM 2.0 cannot carry is lost on the way, in both directions: the dead reckoning "other
//! parameters", appearance bits without an attribute, capabilities above bit 3, variable parameter records
//! other than articulated and attached parts, a transmitter's modulation parameters, spread spectrum bits
//! and antenna patterns other than omnidirectional and beam, the DIS 7 variable transmitter parameters.

use crate::rpr::datatypes::{
    AntennaPattern, ArticulatedParameter, AudioData, BeamAntenna, EntityIdentifier, EntityTypeStruct,
    EventIdentifier, LengthlessOctets, MarkingStruct, ParameterValue, RadioTypeStruct, RfModulationType,
    Spatial, SpreadSpectrum, Vector32, WorldLocation,
};
use crate::rpr::encoding::RtiObjectId;
use crate::rpr::radio::{
    BinarySignal, DatabaseIndexSignal, RadioSignal, ReceiverAttributes, TransmitterAttributes,
};
use crate::rpr::{EntityAttributes, MunitionDetonation, WeaponFire};

use super::appearance::{self, DEACTIVATED, FROZEN};
use super::legacy::{AppearanceLayout, Legacy};
use super::pdu::{
    DeadReckoningParameters, Detonation, EntityState, EntityStateUpdate, Fire, Marking, ModulationType,
    RadioType, Receiver, Signal, Transmitter,
};
use super::wire::{
    EntityId, EntityType, MunitionDescriptor, Orientation, Reader, VariableParameter, Vec3f32, Vec3f64,
    Writer,
};

impl From<EntityId> for EntityIdentifier {
    fn from(id: EntityId) -> Self {
        EntityIdentifier { site: id.address.site, application: id.address.application, number: id.number }
    }
}

impl From<EntityIdentifier> for EntityId {
    fn from(id: EntityIdentifier) -> Self {
        EntityId::new(id.site, id.application, id.number)
    }
}

impl From<EntityType> for EntityTypeStruct {
    fn from(t: EntityType) -> Self {
        EntityTypeStruct {
            kind: t.kind,
            domain: t.domain,
            country: t.country,
            category: t.category,
            subcategory: t.subcategory,
            specific: t.specific,
            extra: t.extra,
        }
    }
}

impl From<EntityTypeStruct> for EntityType {
    fn from(t: EntityTypeStruct) -> Self {
        EntityType {
            kind: t.kind,
            domain: t.domain,
            country: t.country,
            category: t.category,
            subcategory: t.subcategory,
            specific: t.specific,
            extra: t.extra,
        }
    }
}

impl From<Vec3f32> for Vector32 {
    fn from(v: Vec3f32) -> Self {
        Vector32 { x: v.x, y: v.y, z: v.z }
    }
}

impl From<Vector32> for Vec3f32 {
    fn from(v: Vector32) -> Self {
        Vec3f32 { x: v.x, y: v.y, z: v.z }
    }
}

impl From<Orientation> for Vector32 {
    fn from(o: Orientation) -> Self {
        Vector32 { x: o.psi, y: o.theta, z: o.phi }
    }
}

impl From<Vector32> for Orientation {
    fn from(v: Vector32) -> Self {
        Orientation { psi: v.x, theta: v.y, phi: v.z }
    }
}

impl From<Vec3f64> for WorldLocation {
    fn from(v: Vec3f64) -> Self {
        WorldLocation { x: v.x, y: v.y, z: v.z }
    }
}

impl From<WorldLocation> for Vec3f64 {
    fn from(v: WorldLocation) -> Self {
        Vec3f64 { x: v.x, y: v.y, z: v.z }
    }
}

impl From<RadioType> for RadioTypeStruct {
    fn from(t: RadioType) -> Self {
        RadioTypeStruct {
            kind: t.kind,
            domain: t.domain,
            country: t.country,
            category: t.category,
            nomenclature_version: t.nomenclature_version,
            nomenclature: t.nomenclature,
        }
    }
}

impl From<RadioTypeStruct> for RadioType {
    fn from(t: RadioTypeStruct) -> Self {
        RadioType {
            kind: t.kind,
            domain: t.domain,
            country: t.country,
            category: t.category,
            nomenclature_version: t.nomenclature_version,
            nomenclature: t.nomenclature,
        }
    }
}

/// The articulated and attached parts of variable parameter records; other records are dropped.
pub fn articulated_parameters(records: &[VariableParameter]) -> Vec<ArticulatedParameter> {
    records
        .iter()
        .filter_map(|record| {
            if let Some(part) = record.articulated() {
                Some(ArticulatedParameter {
                    change: part.change,
                    attached_to: part.attached_to,
                    value: ParameterValue::ArticulatedPart {
                        class: part.parameter_type & !0x1F,
                        metric: part.parameter_type & 0x1F,
                        value: part.value,
                    },
                })
            } else {
                record.attached().map(|part| ArticulatedParameter {
                    change: part.detached,
                    attached_to: part.attached_to,
                    value: ParameterValue::AttachedPart {
                        station: part.station,
                        store_type: part.part_type.into(),
                    },
                })
            }
        })
        .collect()
}

/// The variable parameter records of articulated and attached parts; other values are dropped.
pub fn variable_parameters(parts: &[ArticulatedParameter]) -> Vec<VariableParameter> {
    parts
        .iter()
        .filter_map(|part| match part.value {
            ParameterValue::ArticulatedPart { class, metric, value } => {
                Some(VariableParameter::from_articulated(super::wire::ArticulatedPart {
                    change: part.change,
                    attached_to: part.attached_to,
                    parameter_type: class.wrapping_add(metric),
                    value,
                }))
            }
            ParameterValue::AttachedPart { station, store_type } => {
                Some(VariableParameter::from_attached(super::wire::AttachedPart {
                    detached: part.change,
                    attached_to: part.attached_to,
                    station,
                    part_type: store_type.into(),
                }))
            }
            ParameterValue::Other(_) => None,
        })
        .collect()
}

fn spatial(
    algorithm: u8,
    location: Vec3f64,
    frozen: bool,
    orientation: Orientation,
    velocity: Vec3f32,
    dead_reckoning: Option<&DeadReckoningParameters>,
) -> Spatial {
    Spatial {
        algorithm,
        world_location: location.into(),
        is_frozen: frozen,
        orientation: orientation.into(),
        velocity: velocity.into(),
        acceleration: dead_reckoning.map(|dr| dr.acceleration.into()).unwrap_or_default(),
        angular_velocity: dead_reckoning.map(|dr| dr.angular_velocity.into()).unwrap_or_default(),
    }
}

/// The attributes of an Entity State.
pub fn entity_attributes(pdu: &EntityState, legacy: &Legacy) -> EntityAttributes {
    let sender = pdu.entity_id.address;
    let layout = legacy.layout(sender, &pdu.entity_type);
    let marking = legacy.marking(sender, &pdu.marking);
    let mut attributes = EntityAttributes {
        entity_type: Some(pdu.entity_type.into()),
        entity_identifier: Some(pdu.entity_id.into()),
        spatial: Some(spatial(
            legacy.dead_reckoning(sender, pdu.dead_reckoning.algorithm),
            pdu.location,
            pdu.appearance & FROZEN != 0,
            pdu.orientation,
            pdu.velocity,
            Some(&pdu.dead_reckoning),
        )),
        alternate_entity_type: Some(pdu.alternative_type.into()),
        force_identifier: Some(pdu.force_id),
        marking: Some(MarkingStruct { encoding: marking.character_set, data: marking.octets }),
        articulated_parameters: Some(articulated_parameters(&pdu.variable_parameters)),
        ..EntityAttributes::default()
    };
    appearance::split(layout, pdu.appearance, &mut attributes);
    appearance::split_capabilities(pdu.entity_type.kind, pdu.capabilities, &mut attributes);
    attributes
}

/// The attributes an Entity State Update changes, given the full attributes the entity had (its type,
/// dead reckoning algorithm, acceleration and angular velocity come from there).
pub fn entity_update_attributes(
    pdu: &EntityStateUpdate,
    previous: &EntityAttributes,
    legacy: &Legacy,
) -> EntityAttributes {
    let entity_type: EntityType = previous.entity_type.unwrap_or_default().into();
    let layout = legacy.layout(pdu.entity_id.address, &entity_type);
    let before = previous.spatial.unwrap_or_default();
    let mut attributes = EntityAttributes {
        spatial: Some(Spatial {
            world_location: pdu.location.into(),
            is_frozen: pdu.appearance & FROZEN != 0,
            orientation: pdu.orientation.into(),
            velocity: pdu.velocity.into(),
            ..before
        }),
        articulated_parameters: Some(articulated_parameters(&pdu.variable_parameters)),
        ..EntityAttributes::default()
    };
    appearance::split(layout, pdu.appearance, &mut attributes);
    attributes
}

/// The Entity State of entity attributes, `None` without an identifier, a type and a location. With
/// `deactivated` the appearance says the entity leaves.
pub fn entity_state(attributes: &EntityAttributes, deactivated: bool) -> Option<EntityState> {
    let entity_id: EntityId = attributes.entity_identifier?.into();
    let entity_type: EntityType = attributes.entity_type?.into();
    let spatial = attributes.spatial.filter(Spatial::has_location)?;
    let layout = AppearanceLayout::of(&entity_type);
    let mut appearance_bits = appearance::join(layout, attributes);
    if spatial.is_frozen {
        appearance_bits |= FROZEN;
    }
    if deactivated {
        appearance_bits |= DEACTIVATED;
    }
    let marking = attributes.marking.unwrap_or_default();
    Some(EntityState {
        entity_id,
        force_id: attributes.force_identifier.unwrap_or(0),
        entity_type,
        alternative_type: attributes.alternate_entity_type.map(Into::into).unwrap_or(entity_type),
        velocity: spatial.velocity.into(),
        location: spatial.world_location.into(),
        orientation: spatial.orientation.into(),
        appearance: appearance_bits,
        dead_reckoning: DeadReckoningParameters {
            algorithm: spatial.algorithm,
            other: [0; 15],
            acceleration: spatial.acceleration.into(),
            angular_velocity: spatial.angular_velocity.into(),
        },
        marking: Marking { character_set: marking.encoding, octets: marking.data },
        capabilities: appearance::join_capabilities(entity_type.kind, attributes),
        variable_parameters: attributes
            .articulated_parameters
            .as_deref()
            .map(variable_parameters)
            .unwrap_or_default(),
    })
}

/// `WeaponFire` of a Fire PDU; `name_of` names the entities.
pub fn weapon_fire(pdu: &Fire, name_of: &dyn Fn(EntityId) -> RtiObjectId) -> WeaponFire {
    let firing = name_of(pdu.firing);
    WeaponFire {
        event_identifier: EventIdentifier { count: pdu.event.number, issuing_object: firing.clone() },
        fire_control_solution_range: pdu.range,
        fire_mission_index: pdu.fire_mission_index,
        firing_location: pdu.location.into(),
        firing_object: firing,
        fuse_type: pdu.descriptor.fuse,
        initial_velocity: pdu.velocity.into(),
        munition_object: name_of(pdu.munition),
        munition_type: pdu.descriptor.munition_type.into(),
        quantity_fired: pdu.descriptor.quantity,
        rate_of_fire: pdu.descriptor.rate,
        target_object: name_of(pdu.target),
        warhead_type: pdu.descriptor.warhead,
    }
}

/// The event identifier of DIS: the firing entity's simulation and the event count.
fn event_id(firing: EntityId, count: u16) -> EntityId {
    EntityId { address: firing.address, number: count }
}

/// The Fire PDU of `WeaponFire`; `id_of` identifies the named entities.
pub fn fire_pdu(fire: &WeaponFire, id_of: &dyn Fn(&RtiObjectId) -> EntityId) -> Fire {
    let firing = id_of(&fire.firing_object);
    Fire {
        firing,
        target: id_of(&fire.target_object),
        munition: id_of(&fire.munition_object),
        event: event_id(firing, fire.event_identifier.count),
        fire_mission_index: fire.fire_mission_index,
        location: fire.firing_location.into(),
        descriptor: MunitionDescriptor {
            munition_type: fire.munition_type.into(),
            warhead: fire.warhead_type,
            fuse: fire.fuse_type,
            quantity: fire.quantity_fired,
            rate: fire.rate_of_fire,
        },
        velocity: fire.initial_velocity.into(),
        range: fire.fire_control_solution_range,
    }
}

/// `MunitionDetonation` of a Detonation PDU; `name_of` names the entities.
pub fn munition_detonation(
    pdu: &Detonation,
    name_of: &dyn Fn(EntityId) -> RtiObjectId,
) -> MunitionDetonation {
    let firing = name_of(pdu.firing);
    MunitionDetonation {
        articulated_part_data: articulated_parameters(&pdu.variable_parameters),
        detonation_location: pdu.location.into(),
        detonation_result_code: pdu.result,
        event_identifier: EventIdentifier { count: pdu.event.number, issuing_object: firing.clone() },
        firing_object: firing,
        final_velocity: pdu.velocity.into(),
        fuse_type: pdu.descriptor.fuse,
        munition_object: name_of(pdu.munition),
        munition_type: pdu.descriptor.munition_type.into(),
        quantity_fired: pdu.descriptor.quantity,
        rate_of_fire: pdu.descriptor.rate,
        relative_detonation_location: pdu.relative_location.into(),
        target_object: name_of(pdu.target),
        warhead_type: pdu.descriptor.warhead,
    }
}

/// The Detonation PDU of `MunitionDetonation`; `id_of` identifies the named entities.
pub fn detonation_pdu(
    detonation: &MunitionDetonation,
    id_of: &dyn Fn(&RtiObjectId) -> EntityId,
) -> Detonation {
    let firing = id_of(&detonation.firing_object);
    Detonation {
        firing,
        target: id_of(&detonation.target_object),
        munition: id_of(&detonation.munition_object),
        event: event_id(firing, detonation.event_identifier.count),
        velocity: detonation.final_velocity.into(),
        location: detonation.detonation_location.into(),
        descriptor: MunitionDescriptor {
            munition_type: detonation.munition_type.into(),
            warhead: detonation.warhead_type,
            fuse: detonation.fuse_type,
            quantity: detonation.quantity_fired,
            rate: detonation.rate_of_fire,
        },
        relative_location: detonation.relative_detonation_location.into(),
        result: detonation.detonation_result_code,
        variable_parameters: variable_parameters(&detonation.articulated_part_data),
    }
}

/// The stream tag the gateway gives a transmitter heard on DIS: site, application, entity and radio
/// numbers, 16 bits each. Unique as long as the DIS identifiers are.
pub fn stream_tag(entity: EntityId, radio: u16) -> u64 {
    (u64::from(entity.address.site) << 48)
        | (u64::from(entity.address.application) << 32)
        | (u64::from(entity.number) << 16)
        | u64::from(radio)
}

/// The entity and radio of a stream tag made by [`stream_tag`].
pub fn from_stream_tag(tag: u64) -> (EntityId, u16) {
    let part = |shift: u32| ((tag >> shift) & 0xFFFF) as u16;
    (EntityId::new(part(48), part(32), part(16)), part(0))
}

/// Length of a DIS beam antenna pattern record.
const BEAM_PATTERN_LEN: usize = 40;

fn beam_from_dis(octets: &[u8]) -> Option<BeamAntenna> {
    if octets.len() < BEAM_PATTERN_LEN {
        return None;
    }
    let mut reader = Reader::new(octets);
    let orientation = Orientation::read(&mut reader).ok()?;
    let azimuth_beamwidth = reader.f32().ok()?;
    let elevation_beamwidth = reader.f32().ok()?;
    let reference_system = reader.u8().ok()?;
    reader.skip(3).ok()?;
    Some(BeamAntenna {
        orientation: orientation.into(),
        azimuth_beamwidth,
        elevation_beamwidth,
        reference_system,
        ez: reader.f32().ok()?,
        ex: reader.f32().ok()?,
        phase: reader.f32().ok()?,
    })
}

fn beam_to_dis(beam: &BeamAntenna) -> Vec<u8> {
    let mut writer = Writer::with_capacity(BEAM_PATTERN_LEN);
    Orientation::from(beam.orientation).write(&mut writer);
    writer.f32(beam.azimuth_beamwidth);
    writer.f32(beam.elevation_beamwidth);
    writer.u8(beam.reference_system);
    writer.zeros(3);
    writer.f32(beam.ez);
    writer.f32(beam.ex);
    writer.f32(beam.phase);
    writer.zeros(4);
    writer.into_bytes()
}

/// The `RadioTransmitter` attributes of a Transmitter PDU; `host` is the name of the entity it belongs to.
pub fn transmitter_attributes(pdu: &Transmitter, host: RtiObjectId) -> TransmitterAttributes {
    let antenna_patterns = match pdu.antenna_pattern_type {
        1 => beam_from_dis(&pdu.antenna_pattern).map(|beam| vec![AntennaPattern::Beam(beam)]),
        _ => Some(Vec::new()),
    };
    TransmitterAttributes {
        host_entity: Some(pdu.entity_id.into()),
        host_object: Some(host),
        relative_position: Some(pdu.relative_antenna_location.into()),
        antenna_patterns,
        cryptographic_mode: Some(u32::from(pdu.crypto_key >> 15)),
        crypto_system: Some(pdu.crypto_system),
        encryption_key: Some(pdu.crypto_key & 0x7FFF),
        frequency: Some(pdu.frequency),
        bandwidth: Some(pdu.bandwidth),
        radio_index: Some(pdu.radio_number),
        input_source: Some(pdu.input_source),
        radio_type: Some(pdu.radio_type.into()),
        modulation_system: Some(pdu.modulation.radio_system),
        modulation: Some(RfModulationType { major: pdu.modulation.major, detail: pdu.modulation.detail }),
        // Only "no spread spectrum" is known for sure; any other value is not carried.
        spread_spectrum: (pdu.modulation.spread_spectrum == 0).then_some(SpreadSpectrum::None),
        stream_tag: Some(stream_tag(pdu.entity_id, pdu.radio_number)),
        time_hop: None,
        power: Some(pdu.power),
        status: Some(pdu.transmit_state),
        world_location: Some(pdu.antenna_location.into()),
    }
}

/// The Transmitter PDU of `RadioTransmitter` attributes, `None` without the host entity and radio index.
pub fn transmitter_pdu(attributes: &TransmitterAttributes) -> Option<Transmitter> {
    let beam =
        attributes.antenna_patterns.as_deref().unwrap_or_default().iter().find_map(|pattern| match pattern {
            AntennaPattern::Beam(beam) => Some(*beam),
            _ => None,
        });
    let modulation = attributes.modulation.unwrap_or_default();
    Some(Transmitter {
        entity_id: attributes.host_entity?.into(),
        radio_number: attributes.radio_index?,
        radio_type: attributes.radio_type.unwrap_or_default().into(),
        transmit_state: attributes.status.unwrap_or(0),
        input_source: attributes.input_source.unwrap_or(0),
        antenna_location: attributes.world_location.unwrap_or_default().into(),
        relative_antenna_location: attributes.relative_position.unwrap_or_default().into(),
        antenna_pattern_type: u16::from(beam.is_some()),
        frequency: attributes.frequency.unwrap_or(0),
        bandwidth: attributes.bandwidth.unwrap_or(0.0),
        power: attributes.power.unwrap_or(0.0),
        modulation: ModulationType {
            spread_spectrum: 0,
            major: modulation.major,
            detail: modulation.detail,
            radio_system: attributes.modulation_system.unwrap_or(0),
        },
        crypto_system: attributes.crypto_system.unwrap_or(0),
        crypto_key: (attributes.encryption_key.unwrap_or(0) & 0x7FFF)
            | (u16::from(attributes.cryptographic_mode.unwrap_or(0) != 0) << 15),
        modulation_parameters: Vec::new(),
        antenna_pattern: beam.as_ref().map(beam_to_dis).unwrap_or_default(),
        variable_parameters: Vec::new(),
    })
}

/// The `RadioReceiver` attributes of a Receiver PDU; `host` names the entity it belongs to, `transmitter`
/// the transmitter heard.
pub fn receiver_attributes(
    pdu: &Receiver,
    host: RtiObjectId,
    transmitter: RtiObjectId,
) -> ReceiverAttributes {
    ReceiverAttributes {
        host_entity: Some(pdu.entity_id.into()),
        host_object: Some(host),
        relative_position: None,
        radio_index: Some(pdu.radio_number),
        received_power: Some(pdu.received_power),
        transmitter: Some(transmitter),
        status: Some(pdu.receiver_state),
    }
}

/// The Receiver PDU of `RadioReceiver` attributes, `None` without the host entity and radio index;
/// `transmitter` is the entity and radio heard.
pub fn receiver_pdu(attributes: &ReceiverAttributes, transmitter: (EntityId, u16)) -> Option<Receiver> {
    Some(Receiver {
        entity_id: attributes.host_entity?.into(),
        radio_number: attributes.radio_index?,
        receiver_state: attributes.status.unwrap_or(0),
        received_power: attributes.received_power.unwrap_or(0.0),
        transmitter_entity_id: transmitter.0,
        transmitter_radio_number: transmitter.1,
    })
}

/// A Signal PDU that the RPR FOM cannot carry.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("signal of encoding class {class}: {detail}")]
pub struct SignalError {
    /// The encoding class.
    pub class: u16,
    /// What is wrong.
    pub detail: String,
}

/// The radio signal of a Signal PDU; `transmitter` names the transmitter object.
pub fn radio_signal(pdu: &Signal, transmitter: RtiObjectId) -> Result<RadioSignal, SignalError> {
    let class = pdu.encoding_scheme >> 14;
    let low = pdu.encoding_scheme & 0x3FFF;
    let too_short = |needed: usize| SignalError {
        class,
        detail: format!("{} bits of data, at least {needed} needed", pdu.data_length),
    };
    let word = |index: usize| -> u32 {
        let start = index * 4;
        pdu.data.get(start..start + 4).map_or(0, |o| u32::from_be_bytes([o[0], o[1], o[2], o[3]]))
    };
    match class {
        0 => Ok(RadioSignal::EncodedAudio(AudioData {
            stream_tag: stream_tag(pdu.entity_id, pdu.radio_number),
            encoding_type: u32::from(low),
            sample_rate: pdu.sample_rate,
            data_length: pdu.data_length,
            sample_count: u32::from(pdu.samples),
            data: LengthlessOctets(pdu.data.clone()),
        })),
        1 => Ok(RadioSignal::RawBinary(BinarySignal {
            transmitter,
            data_rate: pdu.sample_rate,
            data_length: pdu.data_length,
            data: pdu.data.clone(),
            tdl_type: pdu.tdl_type,
            tdl_message_count: low,
        })),
        2 => {
            if pdu.data_length < 32 || pdu.data.len() < 4 {
                return Err(too_short(32));
            }
            let signal = BinarySignal {
                transmitter,
                data_rate: pdu.sample_rate,
                data_length: pdu.data_length - 32,
                data: pdu.data[4..].to_vec(),
                tdl_type: pdu.tdl_type,
                tdl_message_count: low,
            };
            Ok(RadioSignal::ApplicationSpecific(signal, word(0)))
        }
        _ => {
            if pdu.data_length < 96 || pdu.data.len() < 12 {
                return Err(too_short(96));
            }
            Ok(RadioSignal::DatabaseIndex(DatabaseIndexSignal {
                transmitter,
                index: word(0),
                start_offset: word(1),
                duration: word(2),
                tdl_type: pdu.tdl_type,
                tdl_message_count: low,
            }))
        }
    }
}

/// The Signal PDU of a radio signal; `transmitter` is the entity and radio that sends it.
pub fn signal_pdu(signal: &RadioSignal, transmitter: (EntityId, u16)) -> Result<Signal, SignalError> {
    let (entity_id, radio_number) = transmitter;
    let scheme = |class: u16, low: u32| (class << 14) | (low.min(0x3FFF) as u16);
    let checked_length = |class: u16, bits: usize, octets: usize| -> Result<u16, SignalError> {
        let length = u16::try_from(bits).map_err(|_| SignalError {
            class,
            detail: format!("{bits} bits do not fit the 16-bit data length of DIS"),
        })?;
        if usize::from(length).div_ceil(8) != octets {
            return Err(SignalError { class, detail: format!("{bits} bits announced for {octets} octets") });
        }
        Ok(length)
    };
    match signal {
        RadioSignal::EncodedAudio(audio) => Ok(Signal {
            entity_id,
            radio_number,
            encoding_scheme: scheme(0, audio.encoding_type),
            tdl_type: 0,
            sample_rate: audio.sample_rate,
            data_length: checked_length(0, usize::from(audio.data_length), audio.data.0.len())?,
            samples: audio.sample_count.min(u32::from(u16::MAX)) as u16,
            data: audio.data.0.clone(),
        }),
        RadioSignal::RawBinary(binary) => Ok(Signal {
            entity_id,
            radio_number,
            encoding_scheme: scheme(1, u32::from(binary.tdl_message_count)),
            tdl_type: binary.tdl_type,
            sample_rate: binary.data_rate,
            data_length: checked_length(1, usize::from(binary.data_length), binary.data.len())?,
            samples: 0,
            data: binary.data.clone(),
        }),
        RadioSignal::ApplicationSpecific(binary, protocol) => {
            let mut data = protocol.to_be_bytes().to_vec();
            data.extend_from_slice(&binary.data);
            Ok(Signal {
                entity_id,
                radio_number,
                encoding_scheme: scheme(2, u32::from(binary.tdl_message_count)),
                tdl_type: binary.tdl_type,
                sample_rate: binary.data_rate,
                data_length: checked_length(2, usize::from(binary.data_length) + 32, data.len())?,
                samples: 0,
                data,
            })
        }
        RadioSignal::DatabaseIndex(index) => {
            let mut data = Vec::with_capacity(12);
            for word in [index.index, index.start_offset, index.duration] {
                data.extend_from_slice(&word.to_be_bytes());
            }
            Ok(Signal {
                entity_id,
                radio_number,
                encoding_scheme: scheme(3, u32::from(index.tdl_message_count)),
                tdl_type: index.tdl_type,
                sample_rate: 0,
                data_length: 96,
                samples: 0,
                data,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rpr::{ObjectClass, class_of};

    fn tank() -> EntityState {
        EntityState {
            entity_id: EntityId::new(1, 3101, 42),
            force_id: 1,
            entity_type: EntityType {
                kind: 1,
                domain: 1,
                country: 225,
                category: 1,
                subcategory: 1,
                specific: 3,
                extra: 0,
            },
            alternative_type: EntityType {
                kind: 1,
                domain: 1,
                country: 225,
                category: 1,
                ..EntityType::default()
            },
            velocity: Vec3f32::new(10.0, -2.0, 0.5),
            location: Vec3f64::new(4_006_739.4, -3_362_053.6, 3_637_866.9),
            orientation: Orientation { psi: 0.5, theta: -0.1, phi: 1.2 },
            appearance: 1 | (1 << 3) | (3 << 9) | (1 << 12) | (2 << 17) | (1 << 22),
            dead_reckoning: DeadReckoningParameters {
                algorithm: 4,
                other: [0; 15],
                acceleration: Vec3f32::new(0.1, 0.2, 0.3),
                angular_velocity: Vec3f32::new(0.0, 0.0, 0.05),
            },
            marking: Marking::ascii("T-72 A21"),
            capabilities: 0b0101,
            variable_parameters: vec![
                VariableParameter::from_articulated(super::super::wire::ArticulatedPart {
                    change: 1,
                    attached_to: 0,
                    parameter_type: 4096 + 11,
                    value: 0.75,
                }),
                VariableParameter { record_type: 2, data: [9; 15] },
            ],
        }
    }

    #[test]
    fn an_entity_state_crosses_to_the_rpr_fom_and_back() {
        let pdu = tank();
        let attributes = entity_attributes(&pdu, &Legacy::new(true, &[]));
        assert_eq!(class_of(&attributes.entity_type.unwrap()), ObjectClass::GroundVehicle);
        assert_eq!(attributes.damage_state, Some(1));
        assert_eq!(attributes.camouflage_type, Some(3), "forest");
        let back = entity_state(&attributes, false).unwrap();
        // What the RPR FOM carries comes back exactly; the separation record does not.
        let expected = EntityState { variable_parameters: vec![pdu.variable_parameters[0]], ..pdu.clone() };
        assert_eq!(back, expected);
    }

    #[test]
    fn an_entity_without_location_or_identity_gives_no_pdu() {
        let mut attributes = entity_attributes(&tank(), &Legacy::default());
        attributes.spatial = Some(Spatial { algorithm: 0, ..Spatial::default() });
        assert!(entity_state(&attributes, false).is_none());
        let mut attributes = entity_attributes(&tank(), &Legacy::default());
        attributes.entity_identifier = None;
        assert!(entity_state(&attributes, false).is_none());
    }

    #[test]
    fn deactivation_and_frozen_use_the_shared_bits() {
        let mut pdu = tank();
        pdu.appearance |= FROZEN;
        let attributes = entity_attributes(&pdu, &Legacy::default());
        assert!(attributes.spatial.unwrap().is_frozen);
        let back = entity_state(&attributes, true).unwrap();
        assert_eq!(back.appearance & (FROZEN | DEACTIVATED), FROZEN | DEACTIVATED);
    }

    #[test]
    fn an_entity_state_update_keeps_the_dead_reckoning_of_the_entity() {
        let legacy = Legacy::default();
        let previous = entity_attributes(&tank(), &legacy);
        let update = EntityStateUpdate {
            entity_id: tank().entity_id,
            velocity: Vec3f32::new(1.0, 1.0, 1.0),
            location: Vec3f64::new(1.0, 2.0, 3.0),
            orientation: Orientation::default(),
            appearance: 0,
            variable_parameters: Vec::new(),
        };
        let changed = entity_update_attributes(&update, &previous, &legacy);
        let spatial = changed.spatial.unwrap();
        assert_eq!(spatial.algorithm, 4);
        assert_eq!(spatial.acceleration, previous.spatial.unwrap().acceleration);
        assert_eq!(spatial.world_location, WorldLocation { x: 1.0, y: 2.0, z: 3.0 });
        assert_eq!(changed.entity_type, None, "an update does not repeat the type");
    }

    #[test]
    fn fire_and_detonation_cross_with_their_names() {
        let firing = EntityId::new(1, 2, 3);
        let target = EntityId::new(4, 5, 6);
        let name_of = |id: EntityId| {
            if id.is_none() { RtiObjectId::default() } else { RtiObjectId::new(&format!("e{id}")) }
        };
        let id_of = |name: &RtiObjectId| {
            let numbers: Vec<u16> =
                name.as_str().trim_start_matches('e').split(':').filter_map(|n| n.parse().ok()).collect();
            match numbers[..] {
                [site, application, number] => EntityId::new(site, application, number),
                _ => EntityId::NONE,
            }
        };
        let fire = Fire {
            firing,
            target,
            munition: EntityId::NONE,
            event: EntityId::new(1, 2, 77),
            fire_mission_index: 5,
            location: Vec3f64::new(1.0, 2.0, 3.0),
            descriptor: MunitionDescriptor {
                warhead: 1000,
                fuse: 1000,
                quantity: 1,
                rate: 0,
                ..Default::default()
            },
            velocity: Vec3f32::new(300.0, 0.0, 0.0),
            range: 1000.0,
        };
        let interaction = weapon_fire(&fire, &name_of);
        assert_eq!(interaction.firing_object.as_str(), "e1:2:3");
        assert_eq!(interaction.munition_object, RtiObjectId::default());
        assert_eq!(fire_pdu(&interaction, &id_of), fire);

        let detonation = Detonation {
            firing,
            target,
            munition: EntityId::NONE,
            event: EntityId::new(1, 2, 77),
            velocity: Vec3f32::new(1.0, 0.0, 0.0),
            location: Vec3f64::new(5.0, 6.0, 7.0),
            descriptor: fire.descriptor,
            relative_location: Vec3f32::new(0.5, 0.0, -1.0),
            result: 1,
            variable_parameters: vec![tank().variable_parameters[0]],
        };
        assert_eq!(detonation_pdu(&munition_detonation(&detonation, &name_of), &id_of), detonation);
    }

    fn radio() -> Transmitter {
        let mut beam = Writer::default();
        for value in [0.1f32, 0.2, 0.3, 0.5, 0.25] {
            beam.f32(value);
        }
        beam.u8(1);
        beam.zeros(3);
        for value in [1.0f32, 2.0, 3.0] {
            beam.f32(value);
        }
        beam.zeros(4);
        Transmitter {
            entity_id: EntityId::new(1, 3101, 42),
            radio_number: 2,
            radio_type: RadioType {
                kind: 7,
                domain: 1,
                country: 225,
                category: 1,
                nomenclature_version: 1,
                nomenclature: 3,
            },
            transmit_state: 2,
            input_source: 1,
            antenna_location: Vec3f64::new(1.0, 2.0, 3.0),
            relative_antenna_location: Vec3f32::new(0.0, 0.0, -2.0),
            antenna_pattern_type: 1,
            frequency: 30_000_000,
            bandwidth: 25_000.0,
            power: 40.0,
            modulation: ModulationType { spread_spectrum: 0, major: 3, detail: 2, radio_system: 1 },
            crypto_system: 2,
            crypto_key: 0x8000 | 77,
            modulation_parameters: Vec::new(),
            antenna_pattern: beam.into_bytes(),
            variable_parameters: Vec::new(),
        }
    }

    #[test]
    fn a_transmitter_crosses_with_its_beam_and_crypto() {
        let pdu = radio();
        let attributes = transmitter_attributes(&pdu, RtiObjectId::new("dis.1.3101.42"));
        assert_eq!(attributes.cryptographic_mode, Some(1));
        assert_eq!(attributes.encryption_key, Some(77));
        assert_eq!(attributes.stream_tag, Some(stream_tag(pdu.entity_id, 2)));
        assert_eq!(transmitter_pdu(&attributes).unwrap(), pdu);
    }

    #[test]
    fn stream_tags_give_back_the_transmitter() {
        let entity = EntityId::new(65535, 1, 300);
        assert_eq!(from_stream_tag(stream_tag(entity, 9)), (entity, 9));
    }

    #[test]
    fn a_receiver_crosses() {
        let pdu = Receiver {
            entity_id: EntityId::new(1, 2, 3),
            radio_number: 1,
            receiver_state: 2,
            received_power: -72.0,
            transmitter_entity_id: EntityId::new(1, 3101, 42),
            transmitter_radio_number: 2,
        };
        let attributes = receiver_attributes(&pdu, RtiObjectId::default(), RtiObjectId::new("tx"));
        assert_eq!(receiver_pdu(&attributes, (EntityId::new(1, 3101, 42), 2)).unwrap(), pdu);
    }

    #[test]
    fn every_signal_class_crosses_and_short_ones_are_refused() {
        let base = Signal {
            entity_id: EntityId::new(1, 3101, 42),
            radio_number: 2,
            encoding_scheme: 4,
            tdl_type: 0,
            sample_rate: 8000,
            data_length: 32,
            samples: 2,
            data: vec![1, 2, 3, 4],
        };
        let transmitter = (base.entity_id, base.radio_number);
        let mut database = base.clone();
        database.encoding_scheme = 3 << 14;
        database.data_length = 96;
        database.data = (0..12).collect();
        database.sample_rate = 0;
        database.samples = 0;
        let raw = Signal { encoding_scheme: (1 << 14) | 3, tdl_type: 5, samples: 0, ..base.clone() };
        let application = Signal {
            encoding_scheme: (2 << 14) | 1,
            data_length: 40,
            data: vec![0, 0, 0, 9, 0xAB],
            samples: 0,
            ..base.clone()
        };
        for pdu in [base.clone(), raw, application, database] {
            let signal = radio_signal(&pdu, RtiObjectId::new("tx")).unwrap();
            assert_eq!(signal_pdu(&signal, transmitter).unwrap(), pdu, "{signal:?}");
        }
        let short = Signal { encoding_scheme: 2 << 14, data_length: 16, data: vec![1, 2], ..base.clone() };
        assert!(radio_signal(&short, RtiObjectId::default()).is_err());
        let short = Signal { encoding_scheme: 3 << 14, data_length: 32, data: vec![1, 2, 3, 4], ..base };
        assert!(radio_signal(&short, RtiObjectId::default()).is_err());
    }
}

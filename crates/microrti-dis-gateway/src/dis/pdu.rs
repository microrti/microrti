//! The PDUs the gateway translates, decoded field by field and encoded back without loss.
//!
//! Layouts are those of IEEE 1278.1-2012 (DIS 7) and IEEE 1278.1a-1998 (DIS 6), which agree for these
//! PDUs except where noted: the header status octet and the variable transmitter parameters exist only in
//! DIS 7. Versions 4 and 5 share the layouts of version 6. Every field is kept as it came, enumerations and
//! bit fields included, so that a value this gateway does not understand still crosses it unchanged.
//! Padding is read whatever it holds and written as zeros.

use super::frame::{Frame, HEADER_LEN, PduHeader, finish_length};
use super::wire::{
    EntityId, EntityType, MunitionDescriptor, Orientation, Reader, VariableParameter, Vec3f32, Vec3f64,
    WireError, Writer,
};

/// PDU type numbers.
pub mod pdu_type {
    /// Entity State.
    pub const ENTITY_STATE: u8 = 1;
    /// Fire.
    pub const FIRE: u8 = 2;
    /// Detonation.
    pub const DETONATION: u8 = 3;
    /// Transmitter.
    pub const TRANSMITTER: u8 = 25;
    /// Signal.
    pub const SIGNAL: u8 = 26;
    /// Receiver.
    pub const RECEIVER: u8 = 27;
    /// Entity State Update (DIS 7).
    pub const ENTITY_STATE_UPDATE: u8 = 67;
}

/// Protocol family numbers.
pub mod family {
    /// Entity information and interaction.
    pub const ENTITY_INFORMATION: u8 = 1;
    /// Warfare.
    pub const WARFARE: u8 = 2;
    /// Radio communications.
    pub const RADIO_COMMUNICATIONS: u8 = 4;
}

/// The dead reckoning parameters of an Entity State.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct DeadReckoningParameters {
    /// The algorithm (see [`crate::geo::DeadReckoning`]).
    pub algorithm: u8,
    /// The 15 octets of other parameters, as they came.
    pub other: [u8; 15],
    /// Linear acceleration.
    pub acceleration: Vec3f32,
    /// Angular velocity about the body axes, radians per second.
    pub angular_velocity: Vec3f32,
}

/// The marking of an entity: a character set and 11 octets.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Marking {
    /// The character set: 1 ASCII.
    pub character_set: u8,
    /// The 11 octets, as they came.
    pub octets: [u8; 11],
}

impl Marking {
    /// The character set ASCII.
    pub const ASCII: u8 = 1;

    /// An ASCII marking from text: characters that are not printable ASCII become `?`, the text is cut
    /// at 11 characters and padded with NULs.
    pub fn ascii(text: &str) -> Self {
        let mut octets = [0; 11];
        for (slot, character) in octets.iter_mut().zip(text.chars()) {
            *slot = if character.is_ascii_graphic() || character == ' ' { character as u8 } else { b'?' };
        }
        Marking { character_set: Self::ASCII, octets }
    }

    /// The text: the octets before the first NUL, unprintable octets shown as `?`, trailing spaces
    /// removed.
    pub fn text(&self) -> String {
        let end = self.octets.iter().position(|&octet| octet == 0).unwrap_or(self.octets.len());
        let text: String = self.octets[..end]
            .iter()
            .map(|&octet| if octet.is_ascii_graphic() || octet == b' ' { octet as char } else { '?' })
            .collect();
        text.trim_end().to_owned()
    }
}

/// Entity State PDU (type 1).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct EntityState {
    /// The entity.
    pub entity_id: EntityId,
    /// The force.
    pub force_id: u8,
    /// The entity type.
    pub entity_type: EntityType,
    /// The type shown to other forces.
    pub alternative_type: EntityType,
    /// Linear velocity, ECEF metres per second.
    pub velocity: Vec3f32,
    /// Location, ECEF metres.
    pub location: Vec3f64,
    /// Orientation from ECEF.
    pub orientation: Orientation,
    /// The appearance bit field, whose layout depends on kind and domain.
    pub appearance: u32,
    /// Dead reckoning.
    pub dead_reckoning: DeadReckoningParameters,
    /// Marking.
    pub marking: Marking,
    /// The capabilities bit field.
    pub capabilities: u32,
    /// Articulated and attached parts and other records.
    pub variable_parameters: Vec<VariableParameter>,
}

/// Entity State Update PDU (type 67, DIS 7): the changing part of an Entity State.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct EntityStateUpdate {
    /// The entity.
    pub entity_id: EntityId,
    /// Linear velocity, ECEF metres per second.
    pub velocity: Vec3f32,
    /// Location, ECEF metres.
    pub location: Vec3f64,
    /// Orientation from ECEF.
    pub orientation: Orientation,
    /// The appearance bit field.
    pub appearance: u32,
    /// Articulated and attached parts and other records.
    pub variable_parameters: Vec<VariableParameter>,
}

/// Fire PDU (type 2).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Fire {
    /// The firing entity.
    pub firing: EntityId,
    /// The target ([`EntityId::NONE`] when unknown).
    pub target: EntityId,
    /// The munition, when it is an entity of its own.
    pub munition: EntityId,
    /// The event, shared with the Detonation that follows.
    pub event: EntityId,
    /// Fire mission index.
    pub fire_mission_index: u32,
    /// Where the munition leaves the firing entity, ECEF metres.
    pub location: Vec3f64,
    /// What was fired.
    pub descriptor: MunitionDescriptor,
    /// Initial velocity, ECEF metres per second.
    pub velocity: Vec3f32,
    /// Range, metres.
    pub range: f32,
}

/// Detonation PDU (type 3).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Detonation {
    /// The firing entity.
    pub firing: EntityId,
    /// The target ([`EntityId::NONE`] when none).
    pub target: EntityId,
    /// The munition, when it is an entity of its own.
    pub munition: EntityId,
    /// The event of the Fire.
    pub event: EntityId,
    /// Velocity at detonation, ECEF metres per second.
    pub velocity: Vec3f32,
    /// Location, ECEF metres.
    pub location: Vec3f64,
    /// What detonated.
    pub descriptor: MunitionDescriptor,
    /// Location relative to the target, in its body axes, metres.
    pub relative_location: Vec3f32,
    /// Detonation result.
    pub result: u8,
    /// Articulated and attached parts of the target.
    pub variable_parameters: Vec<VariableParameter>,
}

/// The type of a radio: kind, domain, country, category, nomenclature version, nomenclature.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RadioType {
    /// Kind (7, radio).
    pub kind: u8,
    /// Domain.
    pub domain: u8,
    /// Country.
    pub country: u16,
    /// Category.
    pub category: u8,
    /// Nomenclature version.
    pub nomenclature_version: u8,
    /// Nomenclature.
    pub nomenclature: u16,
}

/// The modulation type of a transmitter.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ModulationType {
    /// Spread spectrum bit field.
    pub spread_spectrum: u16,
    /// Major modulation.
    pub major: u16,
    /// Detail, by major modulation.
    pub detail: u16,
    /// Radio system.
    pub radio_system: u16,
}

/// A variable transmitter parameter record (DIS 7), kept as it came.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TransmitterParameter {
    /// The record type.
    pub record_type: u32,
    /// The octets after the type and the length, padding included.
    pub data: Vec<u8>,
}

/// Transmitter PDU (type 25).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Transmitter {
    /// The entity the radio belongs to (or the radio itself).
    pub entity_id: EntityId,
    /// The radio's number on that entity.
    pub radio_number: u16,
    /// The radio type.
    pub radio_type: RadioType,
    /// Transmit state: 0 off, 1 on but not transmitting, 2 on and transmitting.
    pub transmit_state: u8,
    /// Input source.
    pub input_source: u8,
    /// Antenna location, ECEF metres.
    pub antenna_location: Vec3f64,
    /// Antenna location relative to the entity, body axes, metres.
    pub relative_antenna_location: Vec3f32,
    /// Antenna pattern type.
    pub antenna_pattern_type: u16,
    /// Frequency, hertz.
    pub frequency: u64,
    /// Bandwidth, hertz.
    pub bandwidth: f32,
    /// Power, decibel-milliwatts.
    pub power: f32,
    /// Modulation type.
    pub modulation: ModulationType,
    /// Crypto system.
    pub crypto_system: u16,
    /// Crypto key identifier (15 bits) and the baseband encryption mode (bit 15).
    pub crypto_key: u16,
    /// Modulation parameters, as they came.
    pub modulation_parameters: Vec<u8>,
    /// Antenna pattern, as it came.
    pub antenna_pattern: Vec<u8>,
    /// Variable transmitter parameters (DIS 7 only).
    pub variable_parameters: Vec<TransmitterParameter>,
}

/// Signal PDU (type 26).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Signal {
    /// The entity the radio belongs to.
    pub entity_id: EntityId,
    /// The radio's number on that entity.
    pub radio_number: u16,
    /// Encoding scheme: class in the two upper bits, type (or number of TDL messages) below.
    pub encoding_scheme: u16,
    /// Tactical data link type.
    pub tdl_type: u16,
    /// Sample rate, samples per second.
    pub sample_rate: u32,
    /// Data length in bits.
    pub data_length: u16,
    /// Number of samples.
    pub samples: u16,
    /// The data: `data_length` bits, rounded up to whole octets.
    pub data: Vec<u8>,
}

/// Receiver PDU (type 27).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Receiver {
    /// The entity the radio belongs to.
    pub entity_id: EntityId,
    /// The radio's number on that entity.
    pub radio_number: u16,
    /// Receiver state: 0 off, 1 on but not receiving, 2 on and receiving.
    pub receiver_state: u16,
    /// Received power, decibel-milliwatts.
    pub received_power: f32,
    /// The transmitter heard.
    pub transmitter_entity_id: EntityId,
    /// The transmitter's radio number.
    pub transmitter_radio_number: u16,
}

/// The body of a translated PDU.
#[derive(Clone, Debug, PartialEq)]
pub enum Body {
    /// Entity State.
    EntityState(EntityState),
    /// Entity State Update.
    EntityStateUpdate(EntityStateUpdate),
    /// Fire.
    Fire(Fire),
    /// Detonation.
    Detonation(Detonation),
    /// Transmitter.
    Transmitter(Transmitter),
    /// Signal.
    Signal(Signal),
    /// Receiver.
    Receiver(Receiver),
}

impl Body {
    /// The PDU type of this body.
    pub fn pdu_type(&self) -> u8 {
        match self {
            Body::EntityState(_) => pdu_type::ENTITY_STATE,
            Body::EntityStateUpdate(_) => pdu_type::ENTITY_STATE_UPDATE,
            Body::Fire(_) => pdu_type::FIRE,
            Body::Detonation(_) => pdu_type::DETONATION,
            Body::Transmitter(_) => pdu_type::TRANSMITTER,
            Body::Signal(_) => pdu_type::SIGNAL,
            Body::Receiver(_) => pdu_type::RECEIVER,
        }
    }

    /// The protocol family of this body.
    pub fn family(&self) -> u8 {
        match self {
            Body::EntityState(_) | Body::EntityStateUpdate(_) => family::ENTITY_INFORMATION,
            Body::Fire(_) | Body::Detonation(_) => family::WARFARE,
            Body::Transmitter(_) | Body::Signal(_) | Body::Receiver(_) => family::RADIO_COMMUNICATIONS,
        }
    }
}

/// A decoded PDU.
#[derive(Clone, Debug, PartialEq)]
pub struct Pdu {
    /// The header.
    pub header: PduHeader,
    /// The body.
    pub body: Body,
}

/// Whether the gateway decodes PDUs of this type.
pub fn is_translated(pdu_type: u8) -> bool {
    matches!(
        pdu_type,
        pdu_type::ENTITY_STATE
            | pdu_type::ENTITY_STATE_UPDATE
            | pdu_type::FIRE
            | pdu_type::DETONATION
            | pdu_type::TRANSMITTER
            | pdu_type::SIGNAL
            | pdu_type::RECEIVER
    )
}

/// Decodes a PDU of a translated type; `Ok(None)` for the other types.
pub fn decode(frame: &Frame<'_>) -> Result<Option<Pdu>, WireError> {
    let header = frame.header;
    let mut reader = Reader::new(frame.octets);
    reader.skip(HEADER_LEN)?;
    let body = match header.pdu_type {
        pdu_type::ENTITY_STATE => Body::EntityState(read_entity_state(&mut reader)?),
        pdu_type::ENTITY_STATE_UPDATE => Body::EntityStateUpdate(read_entity_state_update(&mut reader)?),
        pdu_type::FIRE => Body::Fire(read_fire(&mut reader)?),
        pdu_type::DETONATION => Body::Detonation(read_detonation(&mut reader)?),
        pdu_type::TRANSMITTER => Body::Transmitter(read_transmitter(&mut reader, header.version)?),
        pdu_type::SIGNAL => Body::Signal(read_signal(&mut reader)?),
        pdu_type::RECEIVER => Body::Receiver(read_receiver(&mut reader)?),
        _ => return Ok(None),
    };
    Ok(Some(Pdu { header, body }))
}

/// Encodes a PDU. The header's type, family and length come from the body; its status octet is written
/// for version 7 only. Fails when a variable part is too long for its count or length field.
pub fn encode(header: &PduHeader, body: &Body) -> Result<Vec<u8>, WireError> {
    let mut writer = Writer::with_capacity(160);
    let header = PduHeader { pdu_type: body.pdu_type(), family: body.family(), ..*header };
    header.write(&mut writer);
    match body {
        Body::EntityState(pdu) => write_entity_state(pdu, &mut writer)?,
        Body::EntityStateUpdate(pdu) => write_entity_state_update(pdu, &mut writer)?,
        Body::Fire(pdu) => write_fire(pdu, &mut writer),
        Body::Detonation(pdu) => write_detonation(pdu, &mut writer)?,
        Body::Transmitter(pdu) => write_transmitter(pdu, header.version, &mut writer)?,
        Body::Signal(pdu) => write_signal(pdu, &mut writer)?,
        Body::Receiver(pdu) => write_receiver(pdu, &mut writer),
    }
    if writer.len() > usize::from(u16::MAX) {
        return Err(too_long("PDU length", writer.len(), usize::from(u16::MAX)));
    }
    let mut octets = writer.into_bytes();
    finish_length(&mut octets);
    Ok(octets)
}

fn too_long(field: &'static str, length: usize, limit: usize) -> WireError {
    WireError::Invalid { field, detail: format!("{length} does not fit (at most {limit})") }
}

fn count_u8(field: &'static str, length: usize) -> Result<u8, WireError> {
    u8::try_from(length).map_err(|_| too_long(field, length, 255))
}

fn read_parameters(reader: &mut Reader<'_>, count: usize) -> Result<Vec<VariableParameter>, WireError> {
    if reader.remaining() < count * VariableParameter::LEN {
        return Err(WireError::Truncated {
            offset: reader.offset(),
            needed: count * VariableParameter::LEN,
            available: reader.remaining(),
        });
    }
    (0..count).map(|_| VariableParameter::read(reader)).collect()
}

fn read_entity_state(reader: &mut Reader<'_>) -> Result<EntityState, WireError> {
    let entity_id = EntityId::read(reader)?;
    let force_id = reader.u8()?;
    let count = usize::from(reader.u8()?);
    let entity_type = EntityType::read(reader)?;
    let alternative_type = EntityType::read(reader)?;
    let velocity = Vec3f32::read(reader)?;
    let location = Vec3f64::read(reader)?;
    let orientation = Orientation::read(reader)?;
    let appearance = reader.u32()?;
    let dead_reckoning = DeadReckoningParameters {
        algorithm: reader.u8()?,
        other: reader.array()?,
        acceleration: Vec3f32::read(reader)?,
        angular_velocity: Vec3f32::read(reader)?,
    };
    let marking = Marking { character_set: reader.u8()?, octets: reader.array()? };
    let capabilities = reader.u32()?;
    let variable_parameters = read_parameters(reader, count)?;
    Ok(EntityState {
        entity_id,
        force_id,
        entity_type,
        alternative_type,
        velocity,
        location,
        orientation,
        appearance,
        dead_reckoning,
        marking,
        capabilities,
        variable_parameters,
    })
}

fn write_entity_state(pdu: &EntityState, writer: &mut Writer) -> Result<(), WireError> {
    pdu.entity_id.write(writer);
    writer.u8(pdu.force_id);
    writer.u8(count_u8("number of variable parameters", pdu.variable_parameters.len())?);
    pdu.entity_type.write(writer);
    pdu.alternative_type.write(writer);
    pdu.velocity.write(writer);
    pdu.location.write(writer);
    pdu.orientation.write(writer);
    writer.u32(pdu.appearance);
    writer.u8(pdu.dead_reckoning.algorithm);
    writer.put(&pdu.dead_reckoning.other);
    pdu.dead_reckoning.acceleration.write(writer);
    pdu.dead_reckoning.angular_velocity.write(writer);
    writer.u8(pdu.marking.character_set);
    writer.put(&pdu.marking.octets);
    writer.u32(pdu.capabilities);
    pdu.variable_parameters.iter().for_each(|parameter| parameter.write(writer));
    Ok(())
}

fn read_entity_state_update(reader: &mut Reader<'_>) -> Result<EntityStateUpdate, WireError> {
    let entity_id = EntityId::read(reader)?;
    reader.skip(1)?;
    let count = usize::from(reader.u8()?);
    let velocity = Vec3f32::read(reader)?;
    let location = Vec3f64::read(reader)?;
    let orientation = Orientation::read(reader)?;
    let appearance = reader.u32()?;
    let variable_parameters = read_parameters(reader, count)?;
    Ok(EntityStateUpdate { entity_id, velocity, location, orientation, appearance, variable_parameters })
}

fn write_entity_state_update(pdu: &EntityStateUpdate, writer: &mut Writer) -> Result<(), WireError> {
    pdu.entity_id.write(writer);
    writer.u8(0);
    writer.u8(count_u8("number of variable parameters", pdu.variable_parameters.len())?);
    pdu.velocity.write(writer);
    pdu.location.write(writer);
    pdu.orientation.write(writer);
    writer.u32(pdu.appearance);
    pdu.variable_parameters.iter().for_each(|parameter| parameter.write(writer));
    Ok(())
}

fn read_fire(reader: &mut Reader<'_>) -> Result<Fire, WireError> {
    Ok(Fire {
        firing: EntityId::read(reader)?,
        target: EntityId::read(reader)?,
        munition: EntityId::read(reader)?,
        event: EntityId::read(reader)?,
        fire_mission_index: reader.u32()?,
        location: Vec3f64::read(reader)?,
        descriptor: MunitionDescriptor::read(reader)?,
        velocity: Vec3f32::read(reader)?,
        range: reader.f32()?,
    })
}

fn write_fire(pdu: &Fire, writer: &mut Writer) {
    pdu.firing.write(writer);
    pdu.target.write(writer);
    pdu.munition.write(writer);
    pdu.event.write(writer);
    writer.u32(pdu.fire_mission_index);
    pdu.location.write(writer);
    pdu.descriptor.write(writer);
    pdu.velocity.write(writer);
    writer.f32(pdu.range);
}

fn read_detonation(reader: &mut Reader<'_>) -> Result<Detonation, WireError> {
    let firing = EntityId::read(reader)?;
    let target = EntityId::read(reader)?;
    let munition = EntityId::read(reader)?;
    let event = EntityId::read(reader)?;
    let velocity = Vec3f32::read(reader)?;
    let location = Vec3f64::read(reader)?;
    let descriptor = MunitionDescriptor::read(reader)?;
    let relative_location = Vec3f32::read(reader)?;
    let result = reader.u8()?;
    let count = usize::from(reader.u8()?);
    reader.skip(2)?;
    let variable_parameters = read_parameters(reader, count)?;
    Ok(Detonation {
        firing,
        target,
        munition,
        event,
        velocity,
        location,
        descriptor,
        relative_location,
        result,
        variable_parameters,
    })
}

fn write_detonation(pdu: &Detonation, writer: &mut Writer) -> Result<(), WireError> {
    pdu.firing.write(writer);
    pdu.target.write(writer);
    pdu.munition.write(writer);
    pdu.event.write(writer);
    pdu.velocity.write(writer);
    pdu.location.write(writer);
    pdu.descriptor.write(writer);
    pdu.relative_location.write(writer);
    writer.u8(pdu.result);
    writer.u8(count_u8("number of variable parameters", pdu.variable_parameters.len())?);
    writer.u16(0);
    pdu.variable_parameters.iter().for_each(|parameter| parameter.write(writer));
    Ok(())
}

fn read_transmitter(reader: &mut Reader<'_>, version: u8) -> Result<Transmitter, WireError> {
    let entity_id = EntityId::read(reader)?;
    let radio_number = reader.u16()?;
    let radio_type = RadioType {
        kind: reader.u8()?,
        domain: reader.u8()?,
        country: reader.u16()?,
        category: reader.u8()?,
        nomenclature_version: reader.u8()?,
        nomenclature: reader.u16()?,
    };
    let transmit_state = reader.u8()?;
    let input_source = reader.u8()?;
    // DIS 7: the number of variable transmitter parameter records; before: padding.
    let parameter_count = reader.u16()?;
    let parameter_count = if version >= 7 { usize::from(parameter_count) } else { 0 };
    let antenna_location = Vec3f64::read(reader)?;
    let relative_antenna_location = Vec3f32::read(reader)?;
    let antenna_pattern_type = reader.u16()?;
    let antenna_pattern_length = usize::from(reader.u16()?);
    let frequency = reader.u64()?;
    let bandwidth = reader.f32()?;
    let power = reader.f32()?;
    let modulation = ModulationType {
        spread_spectrum: reader.u16()?,
        major: reader.u16()?,
        detail: reader.u16()?,
        radio_system: reader.u16()?,
    };
    let crypto_system = reader.u16()?;
    let crypto_key = reader.u16()?;
    let modulation_length = usize::from(reader.u8()?);
    reader.skip(3)?;
    let modulation_parameters = reader.take(modulation_length)?.to_vec();
    let antenna_pattern = reader.take(antenna_pattern_length)?.to_vec();
    let mut variable_parameters = Vec::new();
    for _ in 0..parameter_count {
        let record_type = reader.u32()?;
        let length = usize::from(reader.u16()?);
        if length < 6 {
            return Err(WireError::Invalid {
                field: "variable transmitter parameter length",
                detail: format!("{length}, shorter than the record's own type and length"),
            });
        }
        let data = reader.take(length - 6)?.to_vec();
        variable_parameters.push(TransmitterParameter { record_type, data });
    }
    Ok(Transmitter {
        entity_id,
        radio_number,
        radio_type,
        transmit_state,
        input_source,
        antenna_location,
        relative_antenna_location,
        antenna_pattern_type,
        frequency,
        bandwidth,
        power,
        modulation,
        crypto_system,
        crypto_key,
        modulation_parameters,
        antenna_pattern,
        variable_parameters,
    })
}

fn write_transmitter(pdu: &Transmitter, version: u8, writer: &mut Writer) -> Result<(), WireError> {
    let parameters: &[TransmitterParameter] = if version >= 7 { &pdu.variable_parameters } else { &[] };
    pdu.entity_id.write(writer);
    writer.u16(pdu.radio_number);
    let t = pdu.radio_type;
    writer.u8(t.kind);
    writer.u8(t.domain);
    writer.u16(t.country);
    writer.u8(t.category);
    writer.u8(t.nomenclature_version);
    writer.u16(t.nomenclature);
    writer.u8(pdu.transmit_state);
    writer.u8(pdu.input_source);
    let count = u16::try_from(parameters.len())
        .map_err(|_| too_long("number of variable transmitter parameters", parameters.len(), 65535))?;
    writer.u16(count);
    pdu.antenna_location.write(writer);
    pdu.relative_antenna_location.write(writer);
    writer.u16(pdu.antenna_pattern_type);
    let pattern_length = u16::try_from(pdu.antenna_pattern.len())
        .map_err(|_| too_long("antenna pattern length", pdu.antenna_pattern.len(), 65535))?;
    writer.u16(pattern_length);
    writer.u64(pdu.frequency);
    writer.f32(pdu.bandwidth);
    writer.f32(pdu.power);
    let m = pdu.modulation;
    writer.u16(m.spread_spectrum);
    writer.u16(m.major);
    writer.u16(m.detail);
    writer.u16(m.radio_system);
    writer.u16(pdu.crypto_system);
    writer.u16(pdu.crypto_key);
    writer.u8(count_u8("length of modulation parameters", pdu.modulation_parameters.len())?);
    writer.zeros(3);
    writer.put(&pdu.modulation_parameters);
    writer.put(&pdu.antenna_pattern);
    for parameter in parameters {
        writer.u32(parameter.record_type);
        let length = parameter.data.len() + 6;
        let length = u16::try_from(length)
            .map_err(|_| too_long("variable transmitter parameter length", length, 65535))?;
        writer.u16(length);
        writer.put(&parameter.data);
    }
    Ok(())
}

fn read_signal(reader: &mut Reader<'_>) -> Result<Signal, WireError> {
    let entity_id = EntityId::read(reader)?;
    let radio_number = reader.u16()?;
    let encoding_scheme = reader.u16()?;
    let tdl_type = reader.u16()?;
    let sample_rate = reader.u32()?;
    let data_length = reader.u16()?;
    let samples = reader.u16()?;
    let data = reader.take(usize::from(data_length).div_ceil(8))?.to_vec();
    Ok(Signal { entity_id, radio_number, encoding_scheme, tdl_type, sample_rate, data_length, samples, data })
}

fn write_signal(pdu: &Signal, writer: &mut Writer) -> Result<(), WireError> {
    let octets = usize::from(pdu.data_length).div_ceil(8);
    if octets != pdu.data.len() {
        return Err(WireError::Invalid {
            field: "signal data length",
            detail: format!("{} bits for {} octets of data", pdu.data_length, pdu.data.len()),
        });
    }
    pdu.entity_id.write(writer);
    writer.u16(pdu.radio_number);
    writer.u16(pdu.encoding_scheme);
    writer.u16(pdu.tdl_type);
    writer.u32(pdu.sample_rate);
    writer.u16(pdu.data_length);
    writer.u16(pdu.samples);
    writer.put(&pdu.data);
    // The data field is padded to a 32-bit boundary.
    writer.zeros(octets.next_multiple_of(4) - octets);
    Ok(())
}

fn read_receiver(reader: &mut Reader<'_>) -> Result<Receiver, WireError> {
    let entity_id = EntityId::read(reader)?;
    let radio_number = reader.u16()?;
    let receiver_state = reader.u16()?;
    reader.skip(2)?;
    Ok(Receiver {
        entity_id,
        radio_number,
        receiver_state,
        received_power: reader.f32()?,
        transmitter_entity_id: EntityId::read(reader)?,
        transmitter_radio_number: reader.u16()?,
    })
}

fn write_receiver(pdu: &Receiver, writer: &mut Writer) {
    pdu.entity_id.write(writer);
    writer.u16(pdu.radio_number);
    writer.u16(pdu.receiver_state);
    writer.u16(0);
    writer.f32(pdu.received_power);
    pdu.transmitter_entity_id.write(writer);
    writer.u16(pdu.transmitter_radio_number);
}

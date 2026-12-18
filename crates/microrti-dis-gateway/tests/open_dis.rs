//! The codec against an independent implementation of IEEE 1278.1-2012, open-dis-rust: what the gateway
//! encodes, open-dis-rust decodes to the same fields and encodes again to the same octets; what
//! open-dis-rust builds, the gateway decodes to the same fields and encodes again to the same octets. Every
//! translated PDU type, in DIS 6 and DIS 7, with the variable parts.
//!
//! open-dis-rust rejects enumeration values missing from its tables (its choice: the gateway keeps them);
//! the values used here are all in them.

use std::collections::BTreeSet;

use microrti_dis_gateway::dis::frame::{PduHeader, SplitOptions, split};
use microrti_dis_gateway::dis::pdu::{
    self, Body, DeadReckoningParameters, Detonation, EntityState, EntityStateUpdate, Fire, Marking,
    ModulationType, RadioType, Receiver, Signal, Transmitter, TransmitterParameter,
};
use microrti_dis_gateway::dis::wire::{
    ArticulatedPart, AttachedPart, EntityId, EntityType, MunitionDescriptor, Orientation, VariableParameter,
    Vec3f32, Vec3f64,
};
use open_dis_rust::entity_information as od_entity;
use open_dis_rust::radio_communications as od_radio;
use open_dis_rust::records as od;
use open_dis_rust::siso::enums as en;
use open_dis_rust::warfare as od_warfare;
use open_dis_rust::{AnyPdu, Pdu as _};

const EXERCISE: u8 = 3;
const TIMESTAMP: u32 = 0x1234_5679;
/// A PDU status with bits set (transferred entity, LVC "live"), DIS 7 only.
const STATUS: u8 = 0x03;

// ---- open-dis-rust's records, read as the gateway's ----

fn id(e: &od::EntityIdentifier) -> EntityId {
    EntityId::new(e.simulation_address.site_id, e.simulation_address.application_id, e.entity_id)
}

fn event(e: &od::EventIdentifier) -> EntityId {
    EntityId::new(e.simulation_address.site_id, e.simulation_address.application_id, e.event_number)
}

fn entity_type(t: &od::EntityType) -> EntityType {
    EntityType {
        kind: t.kind as u8,
        domain: t.domain,
        country: t.country as u16,
        category: t.category,
        subcategory: t.subcategory,
        specific: t.specific,
        extra: t.extra,
    }
}

fn vector(v: &od::Vector) -> Vec3f32 {
    Vec3f32::new(v.first_vector_component, v.second_vector_component, v.third_vector_component)
}

fn world(w: &od::WorldCoordinates) -> Vec3f64 {
    Vec3f64::new(w.x_coordinate, w.y_coordinate, w.z_coordinate)
}

fn angles(e: &od::EulerAngles) -> Orientation {
    Orientation { psi: e.psi, theta: e.theta, phi: e.phi }
}

fn parameter(p: &od::VariableParameter) -> VariableParameter {
    match p {
        od::VariableParameter::ArticulatedPart(a) => VariableParameter::from_articulated(ArticulatedPart {
            change: a.change_indicator,
            attached_to: a.id_part_attached_to,
            parameter_type: a.parameter_type,
            value: a.parameter_value,
        }),
        od::VariableParameter::AttachedPart(a) => VariableParameter::from_attached(AttachedPart {
            detached: a.detached_indicator as u8,
            attached_to: a.id_part_attached_to,
            station: a.parameter_type,
            part_type: entity_type(&a.attached_part_type),
        }),
        od::VariableParameter::Other { record_type, record_specific_fields } => {
            VariableParameter { record_type: *record_type, data: *record_specific_fields }
        }
        other => panic!("a record these tests do not use: {other:?}"),
    }
}

fn marking(m: &od::EntityMarking) -> Marking {
    Marking { character_set: m.entity_marking_character_set as u8, octets: m.characters }
}

fn descriptor(d: &od::MunitionDescriptor) -> MunitionDescriptor {
    MunitionDescriptor {
        munition_type: entity_type(&d.munition_type),
        warhead: d.warhead as u16,
        fuse: d.fuse as u16,
        quantity: d.quantity,
        rate: d.rate,
    }
}

/// The 40 octets of a beam antenna pattern (its padding octets are zero in these tests).
fn beam(b: &od::BeamAntennaPattern) -> Vec<u8> {
    let d = &b.beam_direction;
    let mut octets = Vec::with_capacity(40);
    for value in [d.psi, d.theta, d.phi, b.azimuth_beamwidth, b.elevation_beamwidth] {
        octets.extend(value.to_be_bytes());
    }
    octets.push(b.reference_system as u8);
    octets.extend([0; 3]);
    for value in [b.ez, b.ex, b.phase] {
        octets.extend(value.to_be_bytes());
    }
    octets.extend([0; 4]);
    octets
}

fn header(h: &od::PduHeader) -> PduHeader {
    let version = h.protocol_version as u8;
    PduHeader {
        version,
        exercise: h.exercise_id.get(),
        pdu_type: h.pdu_type() as u8,
        family: h.protocol_family() as u8,
        timestamp: h.timestamp.to_raw(),
        length: h.length(),
        // DIS 6 has padding where DIS 7 has the PDU status: the gateway reads it as no status.
        status: if version >= 7 { h.pdu_status.to_raw() } else { 0 },
    }
}

/// An open-dis-rust PDU as the gateway's header and body.
fn convert(any: &AnyPdu) -> (PduHeader, Body) {
    match any {
        AnyPdu::EntityState(p) => {
            let d = &p.dead_reckoning_parameters;
            let w = &d.entity_angular_velocity;
            let body = Body::EntityState(EntityState {
                entity_id: id(&p.entity_id),
                force_id: p.force_id as u8,
                entity_type: entity_type(&p.entity_type),
                alternative_type: entity_type(&p.alternative_entity_type),
                velocity: vector(&p.entity_linear_velocity),
                location: world(&p.entity_location),
                orientation: angles(&p.entity_orientation),
                appearance: p.entity_appearance.to_raw(),
                dead_reckoning: DeadReckoningParameters {
                    algorithm: d.dead_reckoning_algorithm as u8,
                    other: d.dead_reckoning_other_parameters,
                    acceleration: vector(&d.entity_linear_acceleration),
                    angular_velocity: Vec3f32::new(
                        w.rate_about_x_axis,
                        w.rate_about_y_axis,
                        w.rate_about_z_axis,
                    ),
                },
                marking: marking(&p.entity_marking),
                capabilities: p.entity_capabilities.to_raw(),
                variable_parameters: p.variable_parameter_records.iter().map(parameter).collect(),
            });
            (header(p.header()), body)
        }
        AnyPdu::EntityStateUpdate(p) => {
            let body = Body::EntityStateUpdate(EntityStateUpdate {
                entity_id: id(&p.entity_id),
                velocity: vector(&p.entity_linear_velocity),
                location: world(&p.entity_location),
                orientation: angles(&p.entity_orientation),
                appearance: p.entity_appearance.to_raw(),
                variable_parameters: p.variable_parameter_records.iter().map(parameter).collect(),
            });
            (header(p.header()), body)
        }
        AnyPdu::Fire(p) => {
            let body = Body::Fire(Fire {
                firing: id(&p.firing_entity_id),
                target: id(&p.target_entity_id),
                munition: id(&p.munition_expendable_id),
                event: event(&p.event_id),
                fire_mission_index: p.fire_mission_index,
                location: world(&p.location_in_world_coordinates),
                descriptor: descriptor(&p.descriptor),
                velocity: vector(&p.velocity),
                range: p.range,
            });
            (header(p.header()), body)
        }
        AnyPdu::Detonation(p) => {
            let body = Body::Detonation(Detonation {
                firing: id(&p.firing_entity_id),
                target: id(&p.target_entity_id),
                munition: id(&p.exploding_entity_id),
                event: event(&p.event_id),
                velocity: vector(&p.velocity),
                location: world(&p.location_in_world_coordinates),
                descriptor: descriptor(&p.descriptor),
                relative_location: vector(&p.location_in_entitys_coordinates),
                result: p.detonation_result as u8,
                variable_parameters: p.variable_parameters.iter().map(parameter).collect(),
            });
            (header(p.header()), body)
        }
        AnyPdu::Transmitter(p) => {
            let r = &p.radio_type;
            let m = &p.modulation_type;
            let body = Body::Transmitter(Transmitter {
                entity_id: id(&p.entity_id),
                radio_number: p.radio_id,
                radio_type: RadioType {
                    kind: r.entity_kind as u8,
                    domain: r.domain,
                    country: r.country as u16,
                    category: r.category,
                    nomenclature_version: r.subcategory,
                    nomenclature: u16::from_be_bytes([r.specific, r.extra]),
                },
                transmit_state: p.transmit_state as u8,
                input_source: p.input_source as u8,
                antenna_location: world(&p.antenna_location),
                relative_antenna_location: vector(&p.relative_antenna_location),
                antenna_pattern_type: p.antenna_pattern_type as u16,
                frequency: p.frequency,
                bandwidth: p.transmit_frequency_bandwidth,
                power: p.power,
                modulation: ModulationType {
                    spread_spectrum: m.spread_spectrum,
                    major: m.major_modulation as u16,
                    detail: m.detail,
                    radio_system: m.radio_system as u16,
                },
                crypto_system: p.crypto_system as u16,
                crypto_key: p.crypto_key_id,
                modulation_parameters: p
                    .modulation_parameters
                    .as_ref()
                    .map(|m| m.record_specific_fields.clone())
                    .unwrap_or_default(),
                antenna_pattern: p.antenna_pattern.as_ref().map(beam).unwrap_or_default(),
                variable_parameters: p
                    .variable_transmitter_parameters
                    .iter()
                    .map(|v| {
                        // On the wire a record is padded to a 64-bit boundary; the gateway keeps the padding
                        // as part of the record's octets.
                        let mut data = v.record_specific_fields.clone();
                        data.resize((data.len() + 6).next_multiple_of(8) - 6, 0);
                        TransmitterParameter { record_type: v.record_type as u32, data }
                    })
                    .collect(),
            });
            (header(p.header()), body)
        }
        AnyPdu::Signal(p) => {
            let body = Body::Signal(Signal {
                entity_id: id(&p.entity_id),
                radio_number: p.radio_id,
                encoding_scheme: p.encoding_scheme,
                tdl_type: p.tdl_type as u16,
                sample_rate: p.sample_rate,
                data_length: p.data_length,
                samples: p.samples,
                data: p.data.clone(),
            });
            (header(p.header()), body)
        }
        AnyPdu::Receiver(p) => {
            let body = Body::Receiver(Receiver {
                entity_id: id(&p.entity_id),
                radio_number: p.radio_id,
                receiver_state: p.receiver_state as u16,
                received_power: p.received_power,
                transmitter_entity_id: id(&p.transmitter_radio_reference_id),
                transmitter_radio_number: p.transmitter_radio_id,
            });
            (header(p.header()), body)
        }
        other => panic!("not a type the gateway translates: {other:?}"),
    }
}

// ---- the gateway's side ----

fn our_header(version: u8) -> PduHeader {
    PduHeader {
        version,
        exercise: EXERCISE,
        pdu_type: 0,
        family: 0,
        timestamp: TIMESTAMP,
        length: 0,
        status: if version >= 7 { STATUS } else { 0 },
    }
}

fn our_decode(octets: &[u8]) -> pdu::Pdu {
    let cut = split(octets, &SplitOptions::default());
    assert!(cut.issues.is_empty(), "{:?}", cut.issues);
    assert_eq!(cut.frames.len(), 1, "one PDU");
    assert!(!cut.frames[0].length_repaired, "the length field is right");
    pdu::decode(&cut.frames[0]).expect("the gateway decodes it").expect("a translated type")
}

fn vec3(f: [f32; 3]) -> Vec3f32 {
    Vec3f32::new(f[0], f[1], f[2])
}

fn sequence<const N: usize>(first: u8) -> [u8; N] {
    std::array::from_fn(|i| first.wrapping_add(i as u8))
}

/// The six translated types (and the Entity State Update), DIS 6 and 7, every field distinct and not zero.
fn our_cases() -> Vec<(u8, Body)> {
    let platform = |domain, specific| EntityType {
        kind: 1,
        domain,
        country: 225,
        category: 3,
        subcategory: 4,
        specific,
        extra: 6,
    };
    let parameters = vec![
        VariableParameter::from_articulated(ArticulatedPart {
            change: 3,
            attached_to: 1,
            parameter_type: 4107,
            value: 0.75,
        }),
        VariableParameter::from_attached(AttachedPart {
            detached: 1,
            attached_to: 2,
            station: 896,
            part_type: EntityType {
                kind: 2,
                domain: 2,
                country: 224,
                category: 7,
                subcategory: 8,
                specific: 9,
                extra: 10,
            },
        }),
        // A record type neither implementation reads: carried as it came.
        VariableParameter { record_type: 200, data: sequence(0x31) },
    ];
    let state = EntityState {
        entity_id: EntityId::new(101, 202, 303),
        force_id: 2,
        entity_type: platform(2, 5),
        alternative_type: platform(1, 9),
        velocity: vec3([12.5, -3.25, 0.5]),
        location: Vec3f64::new(4_006_739.5, -3_362_053.25, 3_637_866.75),
        orientation: Orientation { psi: 1.5, theta: -0.25, phi: 0.125 },
        appearance: 0x1234_5678,
        dead_reckoning: DeadReckoningParameters {
            algorithm: 4,
            other: sequence(0x51),
            acceleration: vec3([0.25, -0.5, 1.0]),
            angular_velocity: vec3([0.01, -0.02, 0.03]),
        },
        marking: Marking { character_set: 1, octets: *b"ALPHA 42\0\0\0" },
        capabilities: 0x0000_000B,
        variable_parameters: parameters.clone(),
    };
    let plain = EntityState {
        entity_id: EntityId::new(7, 8, 9),
        dead_reckoning: DeadReckoningParameters { algorithm: 1, ..state.dead_reckoning },
        marking: Marking { character_set: 2, octets: sequence(0x41) },
        variable_parameters: Vec::new(),
        ..state.clone()
    };
    let update = EntityStateUpdate {
        entity_id: EntityId::new(101, 202, 303),
        velocity: vec3([-7.5, 2.25, 1.75]),
        location: Vec3f64::new(-959_971.5, -5_444_270.25, -3_170_373.75),
        orientation: Orientation { psi: -2.5, theta: 0.75, phi: -1.125 },
        appearance: 0x00F0_0F01,
        variable_parameters: parameters[..1].to_vec(),
    };
    let munition = MunitionDescriptor {
        munition_type: EntityType {
            kind: 2,
            domain: 9,
            country: 13,
            category: 2,
            subcategory: 14,
            specific: 3,
            extra: 1,
        },
        warhead: 1000,
        fuse: 3000,
        quantity: 2,
        rate: 120,
    };
    let fire = Fire {
        firing: EntityId::new(1, 2, 3),
        target: EntityId::new(4, 5, 6),
        munition: EntityId::new(1, 2, 99),
        event: EntityId::new(1, 2, 7),
        fire_mission_index: 9,
        location: Vec3f64::new(1.5, -2.5, 3.5),
        descriptor: munition,
        velocity: vec3([100.0, 0.5, -1.0]),
        range: 2500.0,
    };
    let detonation = Detonation {
        firing: EntityId::new(1, 2, 3),
        target: EntityId::new(4, 5, 6),
        munition: EntityId::new(1, 2, 99),
        event: EntityId::new(1, 2, 7),
        velocity: vec3([-20.0, 30.5, -40.25]),
        location: Vec3f64::new(10.5, 20.25, -30.125),
        descriptor: MunitionDescriptor { warhead: 5000, fuse: 1100, ..munition },
        relative_location: vec3([0.5, 1.5, -2.5]),
        result: 1,
        variable_parameters: parameters[..1].to_vec(),
    };
    let mut pattern = Vec::new();
    for value in [0.5f32, -0.25, 0.125, 0.3, 0.2] {
        pattern.extend(value.to_be_bytes());
    }
    pattern.extend([2, 0, 0, 0]);
    for value in [1.25f32, -0.75, 0.0625] {
        pattern.extend(value.to_be_bytes());
    }
    pattern.extend([0; 4]);
    let transmitter = Transmitter {
        entity_id: EntityId::new(11, 12, 13),
        radio_number: 2,
        radio_type: RadioType {
            kind: 7,
            domain: 1,
            country: 225,
            category: 5,
            nomenclature_version: 6,
            nomenclature: 0x0708,
        },
        transmit_state: 2,
        input_source: 1,
        antenna_location: Vec3f64::new(4_006_700.5, -3_362_000.25, 3_637_800.75),
        relative_antenna_location: vec3([0.5, -1.0, 2.5]),
        antenna_pattern_type: 1,
        frequency: 243_000_000,
        bandwidth: 25_000.0,
        power: 40.5,
        modulation: ModulationType { spread_spectrum: 0x0001, major: 1, detail: 2, radio_system: 1 },
        crypto_system: 2,
        crypto_key: 0x1234,
        modulation_parameters: sequence::<8>(0x61).to_vec(),
        antenna_pattern: pattern,
        // Records of 16 and 8 octets: lengths on the 64-bit boundary the standard pads them to.
        variable_parameters: vec![
            TransmitterParameter { record_type: 1, data: sequence::<10>(0x71).to_vec() },
            TransmitterParameter { record_type: 1001, data: vec![0x7E, 0x7F] },
        ],
    };
    let dis6_transmitter = Transmitter { variable_parameters: Vec::new(), ..transmitter.clone() };
    let isotropic = Transmitter {
        antenna_pattern_type: 0,
        antenna_pattern: Vec::new(),
        modulation_parameters: Vec::new(),
        variable_parameters: Vec::new(),
        transmit_state: 1,
        crypto_system: 0,
        crypto_key: 0,
        ..transmitter.clone()
    };
    // 44 bits: six octets of data, then two of padding to the 32-bit boundary.
    let audio = Signal {
        entity_id: EntityId::new(11, 12, 13),
        radio_number: 2,
        encoding_scheme: 0x0004,
        tdl_type: 0,
        sample_rate: 8000,
        data_length: 44,
        samples: 5,
        data: sequence::<6>(0x81).to_vec(),
    };
    let link = Signal {
        encoding_scheme: 0x4000 | 3,
        tdl_type: 4,
        sample_rate: 0,
        data_length: 64,
        samples: 0,
        data: sequence::<8>(0x91).to_vec(),
        ..audio.clone()
    };
    let receiver = Receiver {
        entity_id: EntityId::new(21, 22, 23),
        radio_number: 3,
        receiver_state: 2,
        received_power: -75.5,
        transmitter_entity_id: EntityId::new(11, 12, 13),
        transmitter_radio_number: 2,
    };
    vec![
        (7, Body::EntityState(state.clone())),
        (6, Body::EntityState(state)),
        (7, Body::EntityState(plain.clone())),
        (6, Body::EntityState(plain)),
        (7, Body::EntityStateUpdate(update)),
        (7, Body::Fire(fire)),
        (6, Body::Fire(fire)),
        (7, Body::Detonation(detonation.clone())),
        (6, Body::Detonation(detonation)),
        (7, Body::Transmitter(transmitter)),
        (6, Body::Transmitter(dis6_transmitter)),
        (7, Body::Transmitter(isotropic.clone())),
        (6, Body::Transmitter(isotropic)),
        (7, Body::Signal(audio.clone())),
        (6, Body::Signal(audio)),
        (7, Body::Signal(link.clone())),
        (6, Body::Signal(link)),
        (7, Body::Receiver(receiver)),
        (6, Body::Receiver(receiver)),
    ]
}

// ---- PDUs built with open-dis-rust ----

fn od_id(site: u16, application: u16, entity: u16) -> od::EntityIdentifier {
    od::EntityIdentifier {
        simulation_address: od::SimulationAddress { site_id: site, application_id: application },
        entity_id: entity,
    }
}

fn od_event(site: u16, application: u16, number: u16) -> od::EventIdentifier {
    od::EventIdentifier {
        simulation_address: od::SimulationAddress { site_id: site, application_id: application },
        event_number: number,
    }
}

fn od_vector(v: [f32; 3]) -> od::Vector {
    od::Vector { first_vector_component: v[0], second_vector_component: v[1], third_vector_component: v[2] }
}

fn od_world(x: f64, y: f64, z: f64) -> od::WorldCoordinates {
    od::WorldCoordinates { x_coordinate: x, y_coordinate: y, z_coordinate: z }
}

fn od_angles(psi: f32, theta: f32, phi: f32) -> od::EulerAngles {
    od::EulerAngles { psi, theta, phi }
}

fn od_type(kind: en::EntityKind, domain: u8, country: en::Country, last: [u8; 4]) -> od::EntityType {
    od::EntityType {
        kind,
        domain,
        country,
        category: last[0],
        subcategory: last[1],
        specific: last[2],
        extra: last[3],
    }
}

fn od_header(version: u8) -> od::PduHeader {
    let mut header = od::PduHeader::new(od::ExerciseIdentifier::new(EXERCISE));
    header.protocol_version = if version >= 7 {
        en::ProtocolVersion::IEEE1278_1_2012
    } else {
        en::ProtocolVersion::IEEE1278_1A_1998
    };
    header.timestamp = od::Timestamp::from_raw(TIMESTAMP ^ 0xFF);
    header.pdu_status = od::PduStatus::from_raw(if version >= 7 { STATUS } else { 0 });
    header
}

fn articulated(change: u8, parameter_type: u32, value: f32) -> od::VariableParameter {
    let mut part = od::ArticulatedPartVP::default();
    part.change_indicator = change;
    part.id_part_attached_to = 0;
    part.parameter_type = parameter_type;
    part.parameter_value = value;
    od::VariableParameter::ArticulatedPart(part)
}

fn their_cases() -> Vec<AnyPdu> {
    let air = od_type(
        en::EntityKind::Platform,
        2,
        en::Country::UnitedKingdomofGreatBritainandNorthernIreland,
        [1, 2, 3, 4],
    );
    let missile = od_type(en::EntityKind::Munition, 2, en::Country::Netherlands, [1, 1, 2, 0]);

    let mut state = od_entity::EntityStatePdu::default();
    *state.header_mut() = od_header(7);
    state.entity_id = od_id(31, 32, 33);
    state.force_id = en::ForceId::Neutral;
    state.entity_type = air;
    state.alternative_entity_type =
        od_type(en::EntityKind::Platform, 1, en::Country::Australia, [5, 6, 7, 8]);
    state.entity_linear_velocity = od_vector([150.5, -20.25, 3.0]);
    state.entity_location = od_world(-3_912_348.5, -2_258_795.25, -4_487_348.125);
    state.entity_orientation = od_angles(-0.5, 0.25, -0.125);
    state.entity_appearance = od::EntityAppearance::from_raw(0x8000_1234);
    state.dead_reckoning_parameters.dead_reckoning_algorithm =
        en::DeadReckoningAlgorithm::DRMHighSpeedorManeuveringEntitywithExtrapolationofOrientation;
    state.dead_reckoning_parameters.dead_reckoning_other_parameters = sequence(0xA1);
    state.dead_reckoning_parameters.entity_linear_acceleration = od_vector([1.5, 2.5, -3.5]);
    state.dead_reckoning_parameters.entity_angular_velocity = od::AngularVelocityVector {
        rate_about_x_axis: 0.5,
        rate_about_y_axis: -0.25,
        rate_about_z_axis: 0.75,
    };
    state.entity_marking = od::EntityMarking {
        entity_marking_character_set: en::EntityMarkingCharacterSet::ASCII,
        characters: *b"BRAVO 7\0\0\0\0",
    };
    state.entity_capabilities = od::EntityCapabilities::from_raw(0x0000_0005);
    let attached = od::AttachedPartVP {
        detached_indicator: en::AttachedPartDetachedIndicator::Attached,
        id_part_attached_to: 3,
        parameter_type: 1,
        attached_part_type: missile,
    };
    state.variable_parameter_records = vec![
        articulated(9, 4108, -1.5),
        od::VariableParameter::AttachedPart(attached),
        od::VariableParameter::Other { record_type: 99, record_specific_fields: sequence(0xB1) },
    ];

    let mut update = od_entity::EntityStateUpdatePdu::default();
    *update.header_mut() = od_header(7);
    update.entity_id = od_id(31, 32, 33);
    update.entity_linear_velocity = od_vector([0.5, 0.25, -0.125]);
    update.entity_location = od_world(1.0e6, -2.0e6, 3.0e6);
    update.entity_orientation = od_angles(0.75, -0.5, 0.25);
    update.entity_appearance = od::EntityAppearance::from_raw(0x0000_0110);
    update.variable_parameter_records = vec![articulated(4, 4096, 2.5)];

    let munition = |warhead, fuse| od::MunitionDescriptor {
        munition_type: missile,
        warhead,
        fuse,
        quantity: 4,
        rate: 60,
    };
    let mut fire = od_warfare::FirePdu::default();
    *fire.header_mut() = od_header(6);
    fire.firing_entity_id = od_id(31, 32, 33);
    fire.target_entity_id = od_id(41, 42, 43);
    fire.munition_expendable_id = od_id(31, 32, 34);
    fire.event_id = od_event(31, 32, 35);
    fire.fire_mission_index = 77;
    fire.location_in_world_coordinates = od_world(-2.5, 3.5, -4.5);
    fire.descriptor =
        munition(en::MunitionDescriptorWarhead::HEPlastic, en::MunitionDescriptorFuse::Proximity);
    fire.velocity = od_vector([300.5, -10.0, 5.25]);
    fire.range = 12_000.5;

    let mut detonation = od_warfare::DetonationPdu::default();
    *detonation.header_mut() = od_header(7);
    detonation.firing_entity_id = od_id(31, 32, 33);
    detonation.target_entity_id = od_id(41, 42, 43);
    detonation.exploding_entity_id = od_id(31, 32, 34);
    detonation.event_id = od_event(31, 32, 35);
    detonation.velocity = od_vector([-150.5, 20.0, -5.25]);
    detonation.location_in_world_coordinates = od_world(100.5, -200.25, 300.125);
    detonation.descriptor =
        munition(en::MunitionDescriptorWarhead::Kinetic, en::MunitionDescriptorFuse::Contact);
    detonation.location_in_entitys_coordinates = od_vector([1.0, -2.0, 0.5]);
    detonation.detonation_result = en::DetonationResult::GroundImpact;
    detonation.variable_parameters = vec![articulated(2, 4107, 0.5)];

    let mut transmitter = od_radio::TransmitterPdu::default();
    *transmitter.header_mut() = od_header(7);
    transmitter.entity_id = od_id(51, 52, 53);
    transmitter.radio_id = 4;
    transmitter.radio_type = od::RadioType {
        entity_kind: en::EntityKind::Radio,
        domain: 2,
        country: en::Country::Russia,
        category: 6,
        subcategory: 7,
        specific: 8,
        extra: 9,
    };
    transmitter.transmit_state = en::TransmitterTransmitState::Onandtransmitting;
    transmitter.input_source = en::TransmitterInputSource::Copilot;
    transmitter.antenna_location = od_world(1_107_551.5, 6_281_238.75, 0.25);
    transmitter.relative_antenna_location = od_vector([0.25, 0.5, -0.75]);
    transmitter.antenna_pattern_type = en::TransmitterAntennaPatternType::Beam;
    transmitter.frequency = 30_025_000;
    transmitter.transmit_frequency_bandwidth = 12_500.0;
    transmitter.power = 37.5;
    transmitter.modulation_type.spread_spectrum = 0x0002;
    transmitter.modulation_type.major_modulation = en::TransmitterMajorModulation::Angle;
    transmitter.modulation_type.detail = 3;
    transmitter.modulation_type.radio_system = en::TransmitterModulationTypeSystem::HAVEQUICKII;
    transmitter.crypto_system = en::TransmitterCryptoSystem::KY28;
    transmitter.crypto_key_id = 0x4321;
    transmitter.modulation_parameters =
        Some(od::ModulationParameters { record_specific_fields: sequence::<16>(0xC1).to_vec() });
    let mut pattern = od::BeamAntennaPattern::default();
    pattern.beam_direction = od_angles(0.5, 0.25, -0.5);
    pattern.azimuth_beamwidth = 0.35;
    pattern.elevation_beamwidth = 0.15;
    pattern.reference_system = en::TransmitterAntennaPatternReferenceSystem::WorldCoordinates;
    pattern.ez = 2.5;
    pattern.ex = -1.25;
    pattern.phase = 0.5;
    transmitter.antenna_pattern = Some(pattern);
    // The record length is left to open-dis-rust, which sets it when it encodes.
    let record = |record_type, record_specific_fields: Vec<u8>| od::VariableTransmitterParameters {
        record_type,
        record_length: 0,
        record_specific_fields,
    };
    // Seven octets of fields: open-dis-rust pads the record to 16 octets.
    transmitter.variable_transmitter_parameters = vec![
        record(en::VariableRecordTypes::EntityIDList, sequence::<7>(0xD1).to_vec()),
        record(en::VariableRecordTypes::DDCPJoinTransactionJoinRequestMessage, sequence::<10>(0xE1).to_vec()),
    ];

    let mut quiet = od_radio::TransmitterPdu::default();
    *quiet.header_mut() = od_header(6);
    quiet.entity_id = od_id(51, 52, 53);
    quiet.radio_id = 5;
    quiet.radio_type = transmitter.radio_type;
    quiet.transmit_state = en::TransmitterTransmitState::Onbutnottransmitting;
    quiet.input_source = en::TransmitterInputSource::Pilot;
    quiet.antenna_location = od_world(2_998_857.5, -5_194_174.25, 2_168_380.75);
    quiet.frequency = 121_500_000;
    quiet.transmit_frequency_bandwidth = 8_333.0;
    quiet.power = 10.0;

    let mut signal = od_radio::SignalPdu::default();
    *signal.header_mut() = od_header(7);
    signal.entity_id = od_id(51, 52, 53);
    signal.radio_id = 4;
    signal.encoding_scheme = 0x0001;
    signal.tdl_type = en::SignalTDLType::Other;
    signal.sample_rate = 16_000;
    // 20 bits: three octets, then one of padding.
    signal.data_length = 20;
    signal.samples = 1;
    signal.data = vec![0xF1, 0xF2, 0xF0];

    let mut receiver = od_radio::ReceiverPdu::default();
    *receiver.header_mut() = od_header(6);
    receiver.entity_id = od_id(61, 62, 63);
    receiver.radio_id = 6;
    receiver.receiver_state = en::ReceiverReceiverState::Onbutnotreceiving;
    receiver.received_power = -101.25;
    receiver.transmitter_radio_reference_id = od_id(51, 52, 53);
    receiver.transmitter_radio_id = 4;

    vec![
        state.into(),
        update.into(),
        fire.into(),
        detonation.into(),
        transmitter.into(),
        quiet.into(),
        signal.into(),
        receiver.into(),
    ]
}

/// The PDU types and versions a list of cases covers.
fn coverage<'a>(cases: impl Iterator<Item = (u8, &'a Body)>) -> BTreeSet<(u8, u8)> {
    cases.map(|(version, body)| (body.pdu_type(), version)).collect()
}

#[test]
fn what_the_gateway_encodes_open_dis_rust_reads_field_by_field_and_writes_back_octet_for_octet() {
    let cases = our_cases();
    let covered = coverage(cases.iter().map(|(version, body)| (*version, body)));
    for pdu_type in [pdu::pdu_type::ENTITY_STATE, pdu::pdu_type::FIRE, pdu::pdu_type::DETONATION] {
        assert!(covered.contains(&(pdu_type, 6)) && covered.contains(&(pdu_type, 7)), "type {pdu_type}");
    }
    for pdu_type in [pdu::pdu_type::TRANSMITTER, pdu::pdu_type::SIGNAL, pdu::pdu_type::RECEIVER] {
        assert!(covered.contains(&(pdu_type, 6)) && covered.contains(&(pdu_type, 7)), "type {pdu_type}");
    }
    assert!(covered.contains(&(pdu::pdu_type::ENTITY_STATE_UPDATE, 7)));

    for (version, body) in cases {
        let octets = pdu::encode(&our_header(version), &body).expect("the gateway encodes it");
        let mut rest = octets.as_slice();
        let mut theirs = AnyPdu::deserialize(&mut rest)
            .unwrap_or_else(|e| panic!("open-dis-rust refuses DIS {version} {body:?}: {e}"));
        assert!(rest.is_empty(), "open-dis-rust reads the whole PDU: {} octets left", rest.len());
        let (their_header, their_body) = convert(&theirs);
        let expected_header = PduHeader {
            pdu_type: body.pdu_type(),
            family: body.family(),
            length: u16::try_from(octets.len()).expect("a short PDU"),
            ..our_header(version)
        };
        assert_eq!(their_header, expected_header, "the header of DIS {version} {body:?}");
        assert_eq!(their_body, body, "the fields open-dis-rust read in DIS {version}");
        let again = theirs.to_bytes().expect("open-dis-rust encodes it");
        assert_eq!(again, octets, "open-dis-rust writes back other octets for DIS {version} {body:?}");
    }
}

#[test]
fn what_open_dis_rust_writes_the_gateway_reads_field_by_field_and_writes_back_octet_for_octet() {
    let mut covered = BTreeSet::new();
    for mut theirs in their_cases() {
        let octets = theirs.to_bytes().expect("open-dis-rust encodes it");
        // After encoding: the length, counts and lengths open-dis-rust derives are set.
        let (expected_header, expected_body) = convert(&theirs);
        let ours = our_decode(&octets);
        assert_eq!(ours.header, expected_header, "the header the gateway read");
        assert_eq!(ours.body, expected_body, "the fields the gateway read in DIS {}", ours.header.version);
        covered.insert((ours.body.pdu_type(), ours.header.version));
        let again = pdu::encode(&ours.header, &ours.body).expect("the gateway encodes it");
        assert_eq!(again, octets, "the gateway writes back other octets for {:?}", ours.body);
    }
    let types: BTreeSet<u8> = covered.iter().map(|(pdu_type, _)| *pdu_type).collect();
    assert_eq!(types.len(), 7, "every translated type, the Entity State Update included: {covered:?}");
    assert!(
        covered.iter().any(|(_, version)| *version == 6) && covered.iter().any(|(_, version)| *version == 7)
    );
}

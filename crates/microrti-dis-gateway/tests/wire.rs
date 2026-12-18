//! Binary round trips of the PDUs the gateway translates, in DIS 6 and 7, and their layouts checked
//! octet by octet against the field offsets of IEEE 1278.1.

use microrti_dis_gateway::dis::frame::{Frame, PduHeader, SplitOptions, split};
use microrti_dis_gateway::dis::pdu::{
    self, Body, DeadReckoningParameters, Detonation, EntityStateUpdate, Fire, Marking, ModulationType,
    RadioType, Receiver, Signal, Transmitter, TransmitterParameter,
};
use microrti_dis_gateway::dis::wire::{
    ArticulatedPart, EntityId, EntityType, MunitionDescriptor, Orientation, VariableParameter, Vec3f32,
    Vec3f64,
};

use crate::common::ground_vehicle;

fn header(version: u8) -> PduHeader {
    PduHeader { version, exercise: 3, pdu_type: 0, family: 0, timestamp: 0x1234_5679, length: 0, status: 0 }
}

fn decode(octets: &[u8]) -> pdu::Pdu {
    let cut = split(octets, &SplitOptions::default());
    assert!(cut.issues.is_empty(), "{:?}", cut.issues);
    assert_eq!(cut.frames.len(), 1);
    pdu::decode(&cut.frames[0]).expect("decodes").expect("a translated type")
}

fn bodies() -> Vec<Body> {
    let mut tank = ground_vehicle(EntityId::new(1, 2, 3));
    tank.variable_parameters = vec![
        VariableParameter::from_articulated(ArticulatedPart {
            change: 1,
            attached_to: 0,
            parameter_type: 4107,
            value: 0.5,
        }),
        VariableParameter { record_type: 3, data: [7; 15] },
    ];
    tank.dead_reckoning.other = [0xEE; 15];
    tank.capabilities = 0xDEAD_BEEF;
    tank.marking = Marking { character_set: 2, octets: *b"\x01odd\0bytes!" };
    let descriptor = MunitionDescriptor {
        munition_type: EntityType {
            kind: 2,
            domain: 2,
            country: 225,
            category: 2,
            subcategory: 1,
            specific: 0,
            extra: 0,
        },
        warhead: 1000,
        fuse: 1000,
        quantity: 2,
        rate: 120,
    };
    vec![
        Body::EntityState(tank.clone()),
        Body::EntityStateUpdate(EntityStateUpdate {
            entity_id: tank.entity_id,
            velocity: tank.velocity,
            location: tank.location,
            orientation: tank.orientation,
            appearance: 0x00F0_0F00,
            variable_parameters: tank.variable_parameters.clone(),
        }),
        Body::Fire(Fire {
            firing: EntityId::new(1, 2, 3),
            target: EntityId::new(4, 5, 6),
            munition: EntityId::new(1, 2, 99),
            event: EntityId::new(1, 2, 7),
            fire_mission_index: 9,
            location: Vec3f64::new(1.5, -2.5, 3.5),
            descriptor,
            velocity: Vec3f32::new(100.0, 0.0, -1.0),
            range: 2500.0,
        }),
        Body::Detonation(Detonation {
            firing: EntityId::new(1, 2, 3),
            target: EntityId::new(4, 5, 6),
            munition: EntityId::NONE,
            event: EntityId::new(1, 2, 7),
            velocity: Vec3f32::new(1.0, 2.0, 3.0),
            location: Vec3f64::new(4.0, 5.0, 6.0),
            descriptor,
            relative_location: Vec3f32::new(0.5, 0.25, -1.0),
            result: 1,
            variable_parameters: tank.variable_parameters.clone(),
        }),
        Body::Transmitter(Transmitter {
            entity_id: EntityId::new(1, 2, 3),
            radio_number: 4,
            radio_type: RadioType {
                kind: 7,
                domain: 1,
                country: 225,
                category: 2,
                nomenclature_version: 1,
                nomenclature: 3,
            },
            transmit_state: 2,
            input_source: 3,
            antenna_location: Vec3f64::new(7.0, 8.0, 9.0),
            relative_antenna_location: Vec3f32::new(0.0, 1.0, -2.0),
            antenna_pattern_type: 1,
            frequency: 243_000_000,
            bandwidth: 8333.0,
            power: 37.5,
            modulation: ModulationType { spread_spectrum: 0x8000, major: 200, detail: 7, radio_system: 5 },
            crypto_system: 4,
            crypto_key: 0x8123,
            modulation_parameters: vec![1, 2, 3, 4, 5, 6, 7, 8],
            antenna_pattern: (0..40).collect(),
            variable_parameters: Vec::new(),
        }),
        Body::Signal(Signal {
            entity_id: EntityId::new(1, 2, 3),
            radio_number: 4,
            encoding_scheme: 0x0004,
            tdl_type: 0,
            sample_rate: 8000,
            data_length: 21,
            samples: 2,
            data: vec![0xAA, 0xBB, 0xC8],
        }),
        Body::Receiver(Receiver {
            entity_id: EntityId::new(4, 5, 6),
            radio_number: 1,
            receiver_state: 2,
            received_power: -95.0,
            transmitter_entity_id: EntityId::new(1, 2, 3),
            transmitter_radio_number: 4,
        }),
    ]
}

#[test]
fn every_translated_pdu_round_trips_in_dis_6_and_7() {
    for version in [6, 7] {
        for body in bodies() {
            let octets = pdu::encode(&header(version), &body).expect("encodes");
            let decoded = decode(&octets);
            assert_eq!(decoded.body, body, "version {version}");
            assert_eq!(decoded.header.version, version);
            assert_eq!(usize::from(decoded.header.length), octets.len());
            assert_eq!(decoded.header.pdu_type, body.pdu_type());
            let again = pdu::encode(&decoded.header, &decoded.body).expect("encodes again");
            assert_eq!(again, octets, "{} in version {version} is not octet-identical", body.pdu_type());
        }
    }
}

#[test]
fn an_entity_state_has_the_field_offsets_of_the_standard() {
    let Body::EntityState(state) = &bodies()[0] else { unreachable!() };
    let octets = pdu::encode(&header(7), &Body::EntityState(state.clone())).unwrap();
    assert_eq!(octets.len(), 144 + 2 * 16);
    assert_eq!(&octets[0..4], [7, 3, 1, 1], "version, exercise, type, family");
    assert_eq!(&octets[4..8], 0x1234_5679u32.to_be_bytes());
    assert_eq!(&octets[8..10], 176u16.to_be_bytes());
    assert_eq!(&octets[12..18], [0, 1, 0, 2, 0, 3], "entity id");
    assert_eq!(octets[18], 1, "force");
    assert_eq!(octets[19], 2, "number of variable parameters");
    assert_eq!(&octets[20..28], [1, 1, 0, 225, 1, 1, 3, 0], "entity type");
    assert_eq!(&octets[36..40], state.velocity.x.to_be_bytes());
    assert_eq!(&octets[48..56], state.location.x.to_be_bytes());
    assert_eq!(&octets[72..76], state.orientation.psi.to_be_bytes());
    assert_eq!(&octets[84..88], state.appearance.to_be_bytes());
    assert_eq!(octets[88], 2, "dead reckoning algorithm");
    assert_eq!(&octets[89..104], [0xEE; 15], "other parameters kept as they came");
    assert_eq!(&octets[128..140], b"\x02\x01odd\0bytes!", "marking kept as it came");
    assert_eq!(&octets[140..144], 0xDEAD_BEEFu32.to_be_bytes(), "capabilities kept as they came");
    assert_eq!(octets[144], 0, "articulated part");
    assert_eq!(octets[145], 1, "change indicator");
    assert_eq!(&octets[146..148], [0, 0], "attached to the entity");
    assert_eq!(&octets[148..152], 4107u32.to_be_bytes(), "parameter type");
    assert_eq!(&octets[152..156], 0.5f32.to_be_bytes(), "parameter value");
    assert_eq!(octets[160], 3, "an entity type record, kept");
}

#[test]
fn a_dis_6_header_is_read_whatever_its_padding_holds() {
    let Body::Receiver(receiver) = &bodies()[6] else { unreachable!() };
    let mut octets = pdu::encode(&header(6), &Body::Receiver(*receiver)).unwrap();
    assert_eq!(&octets[10..12], [0, 0], "padding written as zeros");
    octets[10] = 0xAB;
    octets[11] = 0xCD;
    let decoded = decode(&octets);
    assert_eq!(decoded.header.status, 0);
    assert_eq!(decoded.body, Body::Receiver(*receiver));
}

#[test]
fn transmitter_parameters_exist_in_dis_7_only() {
    let Body::Transmitter(mut transmitter) = bodies()[4].clone() else { unreachable!() };
    transmitter.variable_parameters = vec![TransmitterParameter { record_type: 3000, data: vec![1, 2] }];
    let seven = pdu::encode(&header(7), &Body::Transmitter(transmitter.clone())).unwrap();
    assert_eq!(&seven[30..32], [0, 1]);
    assert_eq!(decode(&seven).body, Body::Transmitter(transmitter.clone()));
    let six = pdu::encode(&header(6), &Body::Transmitter(transmitter.clone())).unwrap();
    assert_eq!(&six[30..32], [0, 0], "padding in DIS 6");
    assert_eq!(six.len(), seven.len() - 8);
    transmitter.variable_parameters.clear();
    assert_eq!(decode(&six).body, Body::Transmitter(transmitter));
}

#[test]
fn signal_data_is_padded_to_32_bits() {
    let octets = pdu::encode(&header(7), &bodies()[5]).unwrap();
    assert_eq!(octets.len(), 32 + 4, "21 bits: 3 octets, then one of padding");
    assert_eq!(&octets[28..30], 21u16.to_be_bytes());
}

#[test]
fn truncated_or_inconsistent_pdus_are_refused_without_panicking() {
    for body in bodies() {
        let octets = pdu::encode(&header(7), &body).unwrap();
        // The padding that ends a Signal is not needed to read it.
        let last = if matches!(body, Body::Signal(_)) { octets.len() - 2 } else { octets.len() - 1 };
        for cut in [13, octets.len() / 2, last] {
            let mut short = octets[..cut].to_vec();
            short[8..10].copy_from_slice(&(cut as u16).to_be_bytes());
            let header = PduHeader::read(&short).unwrap();
            let frame = Frame { header, octets: &short, offset: 0, length_repaired: false };
            assert!(pdu::decode(&frame).is_err(), "type {} cut at {cut}", body.pdu_type());
        }
    }
    // A variable transmitter parameter shorter than its own header.
    let Body::Transmitter(mut transmitter) = bodies()[4].clone() else { unreachable!() };
    transmitter.variable_parameters = vec![TransmitterParameter { record_type: 1, data: vec![] }];
    let mut octets = pdu::encode(&header(7), &Body::Transmitter(transmitter)).unwrap();
    let at = octets.len() - 2;
    octets[at..].copy_from_slice(&3u16.to_be_bytes());
    let header = PduHeader::read(&octets).unwrap();
    assert!(pdu::decode(&Frame { header, octets: &octets, offset: 0, length_repaired: false }).is_err());
}

#[test]
fn random_octets_never_make_the_decoder_panic() {
    // A small deterministic generator: the same inputs at every run.
    let mut state = 0x2545_F491_4F6C_DD1Du64;
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    let mut decoded = 0;
    for _ in 0..20_000 {
        let length = (next() % 300) as usize;
        let mut octets: Vec<u8> = (0..length).map(|_| next() as u8).collect();
        if octets.len() >= 12 {
            octets[0] = 6 + (next() % 2) as u8;
            octets[2] = [1, 2, 3, 25, 26, 27, 67][(next() % 7) as usize];
            let declared = (next() % 320) as u16;
            octets[8..10].copy_from_slice(&declared.to_be_bytes());
        }
        let cut = split(&octets, &SplitOptions::default());
        for frame in &cut.frames {
            if let Ok(Some(_)) = pdu::decode(frame) {
                decoded += 1;
            }
        }
    }
    assert!(decoded > 0, "some random inputs should be valid PDUs");
}

#[test]
fn a_dead_reckoning_record_survives_with_every_algorithm() {
    for algorithm in 0..=12u8 {
        let mut state = ground_vehicle(EntityId::new(9, 9, 9));
        state.dead_reckoning = DeadReckoningParameters {
            algorithm,
            other: [algorithm; 15],
            acceleration: Vec3f32::new(1.0, 2.0, 3.0),
            angular_velocity: Vec3f32::new(-1.0, -2.0, -3.0),
        };
        state.orientation = Orientation { psi: 1.0, theta: 0.5, phi: -0.5 };
        let body = Body::EntityState(state);
        assert_eq!(decode(&pdu::encode(&header(6), &body).unwrap()).body, body);
    }
}

#[test]
fn an_entity_state_written_by_hand_decodes_field_by_field() {
    // Octets laid out from the field table of the standard, not by the encoder.
    let mut octets = vec![
        5, 1, 1, 1, // DIS 5, exercise 1, Entity State, family 1
        0, 0, 0, 0, // timestamp
        0, 144, // length
        0x99, 0x99, // padding with junk
        0, 10, 0, 20, 0, 30, // entity 10:20:30
        2,  // force opposing
        0,  // no variable parameters
        1, 2, 0, 222, 1, 2, 3, 4, // entity type: aircraft
        1, 2, 0, 222, 1, 2, 3, 4, // alternative type
    ];
    octets.extend(1.0f32.to_be_bytes());
    octets.extend(2.0f32.to_be_bytes());
    octets.extend(3.0f32.to_be_bytes());
    octets.extend(4_000_000.0f64.to_be_bytes());
    octets.extend((-3_400_000.0f64).to_be_bytes());
    octets.extend(3_600_000.0f64.to_be_bytes());
    octets.extend([0u8; 12]); // orientation
    octets.extend(0x0040_1000u32.to_be_bytes()); // appearance
    octets.push(4); // dead reckoning RVW
    octets.extend([0u8; 15 + 24]);
    octets.push(1);
    octets.extend(b"VIPER 1\0\0\0\0");
    octets.extend(0x0000_000Fu32.to_be_bytes());
    assert_eq!(octets.len(), 144);
    let decoded = decode(&octets);
    let Body::EntityState(state) = decoded.body else { panic!("not an Entity State") };
    assert_eq!(decoded.header.version, 5);
    assert_eq!(state.entity_id, EntityId::new(10, 20, 30));
    assert_eq!(state.force_id, 2);
    assert_eq!(
        state.entity_type,
        EntityType { kind: 1, domain: 2, country: 222, category: 1, subcategory: 2, specific: 3, extra: 4 }
    );
    assert_eq!(state.velocity, Vec3f32::new(1.0, 2.0, 3.0));
    assert_eq!(state.location, Vec3f64::new(4_000_000.0, -3_400_000.0, 3_600_000.0));
    assert_eq!(state.appearance, 0x0040_1000);
    assert_eq!(state.dead_reckoning.algorithm, 4);
    assert_eq!(state.marking.text(), "VIPER 1");
    assert_eq!(state.capabilities, 15);
}

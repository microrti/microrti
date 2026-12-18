//! Entities through the running gateway: DIS to the federation, the federation to DIS, older simulators.

use microrti_dis_gateway::dis::appearance::DEACTIVATED;
use microrti_dis_gateway::dis::mapping;
use microrti_dis_gateway::dis::pdu::{Body, Receiver};
use microrti_dis_gateway::dis::wire::EntityId;
use microrti_dis_gateway::rpr::datatypes::{
    EntityIdentifier, EntityTypeStruct, MarkingStruct, Spatial, Vector32, WorldLocation,
};
use microrti_dis_gateway::rpr::{EntityAttributes, Flag, ObjectClass, attr};

use crate::common::{Harness, encode, ground_vehicle};

/// A federation aircraft with identifier 5:6:7.
pub fn aircraft(velocity_x: f32) -> EntityAttributes {
    EntityAttributes {
        entity_type: Some(EntityTypeStruct {
            kind: 1,
            domain: 2,
            country: 225,
            category: 1,
            subcategory: 2,
            ..Default::default()
        }),
        entity_identifier: Some(EntityIdentifier { site: 5, application: 6, number: 7 }),
        spatial: Some(Spatial {
            algorithm: 2,
            world_location: WorldLocation { x: 4_006_740.0, y: -3_362_050.0, z: 3_637_870.0 },
            orientation: Vector32 { x: 0.5, y: 0.0, z: 0.0 },
            velocity: Vector32 { x: velocity_x, y: 0.0, z: 0.0 },
            ..Spatial::default()
        }),
        force_identifier: Some(2),
        marking: Some(MarkingStruct { encoding: 1, data: *b"EAGLE 7\0\0\0\0" }),
        damage_state: Some(1),
        flags: [(Flag::LandingLightsOn, true), (Flag::PowerPlantOn, true)].into_iter().collect(),
        ..EntityAttributes::default()
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_dis_entity_appears_in_the_federation_with_every_attribute() {
    let harness = Harness::start(|_| {}).await;
    let federate = harness.federate();
    let state = ground_vehicle(EntityId::new(10, 20, 30));
    harness.send(&Body::EntityState(state.clone()), 6).await;
    let (object, class) = federate.discovered("dis.10.20.30").expect("the DIS entity is discovered");
    assert_eq!(class, ObjectClass::GroundVehicle);
    let values = federate.reflected_with(&object, class, attr::SPATIAL).expect("its values are reflected");
    let (attributes, issues) = EntityAttributes::decode(&values);
    assert!(issues.is_empty(), "{issues:?}");
    assert_eq!(
        attributes.entity_identifier,
        Some(EntityIdentifier { site: 10, application: 20, number: 30 })
    );
    assert!(attributes.flag(Flag::HeadLightsOn) && attributes.flag(Flag::PowerPlantOn));
    // Everything the RPR FOM carries comes back as it was.
    assert_eq!(mapping::entity_state(&attributes, false), Some(state));
    let stats = harness.stop().await;
    assert_eq!(stats.registered, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_federation_entity_appears_on_dis_and_leaves_deactivated() {
    let harness = Harness::start(|config| config.dis.output_version = 6).await;
    let federate = harness.federate();
    let object = federate.register(ObjectClass::Aircraft, &aircraft(150.0).encode(ObjectClass::Aircraft));
    let (pdu, _) = harness
        .receive(|pdu, _| matches!(&pdu.body, Body::EntityState(s) if s.entity_id == EntityId::new(5, 6, 7)))
        .await
        .expect("the federation entity reaches DIS");
    assert_eq!(pdu.header.version, 6);
    assert_eq!(pdu.header.exercise, 1);
    let Body::EntityState(state) = &pdu.body else { unreachable!() };
    assert_eq!(state.entity_type.domain, 2);
    assert_eq!(state.force_id, 2);
    assert_eq!(state.marking.text(), "EAGLE 7");
    assert_eq!(state.velocity.x, 150.0);
    assert_eq!(state.dead_reckoning.algorithm, 2);
    assert_eq!(state.appearance & ((3 << 3) | (1 << 12) | (1 << 22)), (1 << 3) | (1 << 12) | (1 << 22));
    assert_eq!(state.appearance & DEACTIVATED, 0);

    federate.rti.delete_object_instance(&object, b"").expect("delete");
    let (pdu, _) = harness
        .receive(|pdu, _| matches!(&pdu.body, Body::EntityState(s) if s.appearance & DEACTIVATED != 0))
        .await
        .expect("a last Entity State says the entity leaves");
    let Body::EntityState(state) = &pdu.body else { unreachable!() };
    assert_eq!(state.entity_id, EntityId::new(5, 6, 7));
    harness.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn old_simulators_bundles_and_rare_pdus_are_handled() {
    let harness = Harness::start(|_| {}).await;
    let federate = harness.federate();
    // A DIS 5 Entity State with junk in its padding, a Receiver (36 octets) padded to the next 8-octet
    // boundary, a DIS 7 Entity State, a Collision PDU and a PDU of an unknown type, in one datagram.
    let mut old = encode(&Body::EntityState(ground_vehicle(EntityId::new(1, 1, 1))), 5, 1);
    old[10] = 0x5A;
    old[11] = 0xA5;
    let mut datagram = old;
    let receiver = Receiver {
        entity_id: EntityId::new(1, 1, 1),
        radio_number: 1,
        receiver_state: 1,
        received_power: -100.0,
        transmitter_entity_id: EntityId::NONE,
        transmitter_radio_number: 0,
    };
    datagram.extend(encode(&Body::Receiver(receiver), 7, 1));
    datagram.resize(datagram.len().next_multiple_of(8), 0);
    datagram.extend(encode(&Body::EntityState(ground_vehicle(EntityId::new(1, 1, 2))), 7, 1));
    let mut collision = encode(&Body::EntityState(ground_vehicle(EntityId::new(9, 9, 9))), 7, 1);
    collision[2] = 4;
    datagram.extend(&collision);
    collision[2] = 222;
    datagram.extend(&collision);
    harness.send_raw(&datagram).await;
    // A lone DIS 6 Entity State whose length field says 0.
    let mut lone = encode(&Body::EntityState(ground_vehicle(EntityId::new(1, 1, 3))), 6, 1);
    lone[8..10].copy_from_slice(&[0, 0]);
    harness.send_raw(&lone).await;
    for name in ["dis.1.1.1", "dis.1.1.1.rx1", "dis.1.1.2", "dis.1.1.3"] {
        federate.discovered(name).unwrap_or_else(|| panic!("{name} is discovered"));
    }
    let stats = harness.stop().await;
    assert_eq!(stats.not_translated.get(&4), Some(&1));
    assert_eq!(stats.not_translated.get(&222), Some(&1));
    assert_eq!(stats.length_repaired, 1);
    assert_eq!(stats.registered, 4);
    assert_eq!(stats.frame_issues, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn federation_entities_that_exist_before_the_gateway_joins_reach_dis() {
    let embedded =
        microrti_client::embedded::EmbeddedRti::new(microrti_client::embedded::RtiConfig::default());
    let federation = crate::common::unique("early");
    let creator = embedded.ambassador();
    tokio::task::block_in_place(|| {
        creator.connect(microrti_client::NullFederateAmbassador, microrti_client::CallbackModel::Evoked)?;
        creator.create_federation_execution(&federation, &crate::common::test_fom())
    })
    .expect("create the federation");
    let federate = crate::common::TestFederate::join(embedded.ambassador(), &federation);
    let values = aircraft(0.0).encode(ObjectClass::Aircraft);
    let object = federate.register(ObjectClass::Aircraft, &values);
    // The aircraft is updated once, before the gateway joins.
    let harness = Harness::start_on(embedded, &federation, |_| {}).await;
    // The gateway discovers it when it subscribes, and asks its owner for its values.
    federate
        .wait_for(|callback| match callback {
            microrti_client::Callback::ProvideAttributeValueUpdate { object_instance, .. }
                if *object_instance == object =>
            {
                Some(())
            }
            _ => None,
        })
        .expect("the gateway asks for the values of the aircraft it discovered");
    federate.update(&object, ObjectClass::Aircraft, &values);
    harness
        .receive(|pdu, _| matches!(&pdu.body, Body::EntityState(s) if s.entity_id == EntityId::new(5, 6, 7)))
        .await
        .expect("then sends it to DIS");
    harness.stop().await;
    drop(federate);
}

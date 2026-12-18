//! Weapons fire and detonations through the running gateway, both ways.

use microrti_dis_gateway::dis::pdu::{Body, Detonation, Fire};
use microrti_dis_gateway::dis::wire::{
    ArticulatedPart, EntityId, EntityType, MunitionDescriptor, VariableParameter, Vec3f32, Vec3f64,
};
use microrti_dis_gateway::rpr::datatypes::{EventIdentifier, WorldLocation};
use microrti_dis_gateway::rpr::encoding::RtiObjectId;
use microrti_dis_gateway::rpr::{InteractionClass, MunitionDetonation, ObjectClass, WeaponFire};

use crate::common::{Harness, ground_vehicle};
use crate::entities::aircraft;

fn descriptor() -> MunitionDescriptor {
    MunitionDescriptor {
        munition_type: EntityType {
            kind: 2,
            domain: 1,
            country: 225,
            category: 2,
            subcategory: 2,
            specific: 1,
            extra: 0,
        },
        warhead: 1000,
        fuse: 1000,
        quantity: 1,
        rate: 0,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn dis_fire_and_detonation_reach_the_federation_naming_the_entities() {
    let harness = Harness::start(|_| {}).await;
    let federate = harness.federate();
    let shooter = EntityId::new(1, 2, 3);
    harness.send(&Body::EntityState(ground_vehicle(shooter)), 7).await;
    federate.discovered("dis.1.2.3").expect("the shooter is in the federation");
    let target = federate.register(ObjectClass::Aircraft, &aircraft(0.0).encode(ObjectClass::Aircraft));
    let target_name = federate.name(&target);
    harness
        .receive(|pdu, _| matches!(&pdu.body, Body::EntityState(s) if s.entity_id == EntityId::new(5, 6, 7)))
        .await
        .expect("the target is on DIS");

    let fire = Fire {
        firing: shooter,
        target: EntityId::new(5, 6, 7),
        munition: EntityId::NONE,
        event: EntityId::new(1, 2, 31),
        fire_mission_index: 4,
        location: Vec3f64::new(4_006_740.0, -3_362_050.0, 3_637_870.0),
        descriptor: descriptor(),
        velocity: Vec3f32::new(0.0, 900.0, 0.0),
        range: 3000.0,
    };
    harness.send(&Body::Fire(fire), 6).await;
    let values = federate.received(InteractionClass::WeaponFire).expect("WeaponFire");
    let (interaction, issues) = WeaponFire::decode(&values);
    assert!(issues.is_empty());
    assert_eq!(interaction.firing_object.as_str(), "dis.1.2.3");
    assert_eq!(interaction.target_object.as_str(), target_name);
    assert_eq!(
        interaction.event_identifier,
        EventIdentifier { count: 31, issuing_object: RtiObjectId::new("dis.1.2.3") }
    );
    assert_eq!(interaction.fire_mission_index, 4);
    assert_eq!(interaction.munition_type.kind, 2);
    assert_eq!(interaction.fire_control_solution_range, 3000.0);

    let detonation = Detonation {
        firing: shooter,
        target: EntityId::new(5, 6, 7),
        munition: EntityId::NONE,
        event: EntityId::new(1, 2, 31),
        velocity: Vec3f32::new(0.0, 850.0, 0.0),
        location: Vec3f64::new(4_006_750.0, -3_362_050.0, 3_637_870.0),
        descriptor: descriptor(),
        relative_location: Vec3f32::new(1.0, 0.0, -0.5),
        result: 1,
        variable_parameters: vec![VariableParameter::from_articulated(ArticulatedPart {
            change: 1,
            attached_to: 0,
            parameter_type: 4096 + 11,
            value: 0.25,
        })],
    };
    harness.send(&Body::Detonation(detonation), 7).await;
    let values = federate.received(InteractionClass::MunitionDetonation).expect("MunitionDetonation");
    let (interaction, issues) = MunitionDetonation::decode(&values);
    assert!(issues.is_empty());
    assert_eq!(interaction.event_identifier.count, 31, "the same event as the fire");
    assert_eq!(interaction.detonation_result_code, 1);
    assert_eq!(interaction.articulated_part_data.len(), 1);
    assert_eq!(
        interaction.detonation_location,
        WorldLocation { x: 4_006_750.0, y: -3_362_050.0, z: 3_637_870.0 }
    );
    harness.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn federation_fire_and_detonation_reach_dis_with_entity_identifiers() {
    let harness = Harness::start(|_| {}).await;
    let federate = harness.federate();
    let shooter = federate.register(ObjectClass::Aircraft, &aircraft(0.0).encode(ObjectClass::Aircraft));
    let shooter_name = federate.name(&shooter);
    harness
        .receive(|pdu, _| matches!(&pdu.body, Body::EntityState(s) if s.entity_id == EntityId::new(5, 6, 7)))
        .await
        .expect("the shooter is on DIS");
    harness.send(&Body::EntityState(ground_vehicle(EntityId::new(8, 8, 8))), 7).await;
    federate.discovered("dis.8.8.8").expect("the DIS target is in the federation");

    let fire = WeaponFire {
        event_identifier: EventIdentifier { count: 12, issuing_object: RtiObjectId::new(&shooter_name) },
        firing_object: RtiObjectId::new(&shooter_name),
        target_object: RtiObjectId::new("dis.8.8.8"),
        munition_type: descriptor().munition_type.into(),
        quantity_fired: 2,
        rate_of_fire: 600,
        warhead_type: 1000,
        fuse_type: 1000,
        ..WeaponFire::default()
    };
    federate.send(InteractionClass::WeaponFire, &fire.encode());
    let (pdu, _) = harness.receive(|pdu, _| matches!(pdu.body, Body::Fire(_))).await.expect("a Fire PDU");
    let Body::Fire(sent) = pdu.body else { unreachable!() };
    assert_eq!(sent.firing, EntityId::new(5, 6, 7));
    assert_eq!(sent.target, EntityId::new(8, 8, 8));
    assert_eq!(sent.event, EntityId::new(5, 6, 12));
    assert_eq!(sent.descriptor.quantity, 2);
    assert_eq!(sent.descriptor.rate, 600);

    let detonation = MunitionDetonation {
        event_identifier: fire.event_identifier.clone(),
        firing_object: RtiObjectId::new(&shooter_name),
        target_object: RtiObjectId::new("dis.8.8.8"),
        detonation_result_code: 5,
        ..MunitionDetonation::default()
    };
    federate.send(InteractionClass::MunitionDetonation, &detonation.encode());
    let (pdu, _) =
        harness.receive(|pdu, _| matches!(pdu.body, Body::Detonation(_))).await.expect("a Detonation PDU");
    let Body::Detonation(sent) = pdu.body else { unreachable!() };
    assert_eq!(sent.event, EntityId::new(5, 6, 12));
    assert_eq!(sent.target, EntityId::new(8, 8, 8));
    assert_eq!(sent.result, 5);
    harness.stop().await;
}

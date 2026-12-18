//! The core alone, without network or RTI: anti-echo, timeouts, heartbeats, the loss and return of the
//! federation, the translation of events.

use std::net::SocketAddr;
use std::time::{Duration, SystemTime};

use microrti_client::{Bytes, ObjectInstanceHandle};
use microrti_dis_gateway::bridge::{
    Bridge, BridgeConfig, DisKey, HlaCommand, HlaEvent, Moment, ObjectKey, Output,
};
use microrti_dis_gateway::dis::appearance::DEACTIVATED;
use microrti_dis_gateway::dis::frame::{SplitOptions, split};
use microrti_dis_gateway::dis::mapping;
use microrti_dis_gateway::dis::pdu::{self, Body, Fire, Pdu};
use microrti_dis_gateway::dis::wire::{EntityId, MunitionDescriptor, Vec3f32, Vec3f64};
use microrti_dis_gateway::rpr::datatypes::{
    EntityIdentifier, EntityTypeStruct, MarkingStruct, Spatial, Vector32, WorldLocation,
};
use microrti_dis_gateway::rpr::encoding::RtiObjectId;
use microrti_dis_gateway::rpr::{EntityAttributes, InteractionClass, ObjectClass, WeaponFire, attr};

use crate::common::{encode, ground_vehicle};

fn source() -> SocketAddr {
    "127.0.0.1:3000".parse().unwrap()
}

fn start() -> Moment {
    Moment { now: std::time::Instant::now(), wall: SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000) }
}

fn bridge() -> Bridge {
    bridge_with(BridgeConfig::default())
}

fn bridge_with(config: BridgeConfig) -> Bridge {
    let mut bridge = Bridge::new(config);
    bridge.hla_connected(start());
    bridge
}

fn handle(number: u8) -> ObjectInstanceHandle {
    ObjectInstanceHandle::from_encoded(vec![0, 0, 0, number])
}

fn pdus(outputs: &[Output]) -> Vec<Pdu> {
    outputs
        .iter()
        .filter_map(|output| match output {
            Output::Dis(octets) => {
                let cut = split(octets, &SplitOptions::default());
                pdu::decode(&cut.frames[0]).ok().flatten()
            }
            Output::Hla(_) => None,
        })
        .collect()
}

fn commands(outputs: &[Output]) -> Vec<HlaCommand> {
    outputs
        .iter()
        .filter_map(|output| match output {
            Output::Hla(command) => Some(command.clone()),
            Output::Dis(_) => None,
        })
        .collect()
}

/// A federation aircraft at 1, 2, 3 metres from the centre of the Earth (any location will do).
fn federation_aircraft(id: EntityId, velocity_x: f32) -> EntityAttributes {
    EntityAttributes {
        entity_type: Some(EntityTypeStruct {
            kind: 1,
            domain: 2,
            country: 225,
            category: 1,
            ..Default::default()
        }),
        entity_identifier: Some(EntityIdentifier::from(id)),
        spatial: Some(Spatial {
            algorithm: 2,
            world_location: WorldLocation { x: 4_000_000.0, y: -3_400_000.0, z: 3_600_000.0 },
            velocity: Vector32 { x: velocity_x, y: 0.0, z: 0.0 },
            ..Spatial::default()
        }),
        marking: Some(MarkingStruct { encoding: 1, data: *b"HLA-1\0\0\0\0\0\0" }),
        ..EntityAttributes::default()
    }
}

/// Discovers a federation aircraft and reflects its values; returns what the core sent.
fn discover_aircraft(
    bridge: &mut Bridge,
    object: &ObjectInstanceHandle,
    id: EntityId,
    at: Moment,
) -> Vec<Output> {
    bridge.on_hla(
        HlaEvent::Discovered { object: object.clone(), class: ObjectClass::Aircraft, name: "hla-jet".into() },
        at,
    );
    let values = federation_aircraft(id, 100.0).encode(ObjectClass::Aircraft);
    bridge.on_hla(HlaEvent::Reflected { object: object.clone(), values, tag: Bytes::new() }, at);
    bridge.drain()
}

#[test]
fn a_new_dis_entity_is_registered_then_only_its_changes_are_sent() {
    let mut bridge = bridge();
    let at = start();
    let mut state = ground_vehicle(EntityId::new(1, 2, 3));
    bridge.on_datagram(&encode(&Body::EntityState(state.clone()), 7, 1), source(), at);
    let sent = commands(&bridge.drain());
    let [HlaCommand::Register { class, name, values, tag, .. }] = &sent[..] else { panic!("{sent:?}") };
    assert_eq!(*class, ObjectClass::GroundVehicle);
    assert_eq!(name, "dis.1.2.3");
    assert!(values.contains_key(&attr::SPATIAL) && values.contains_key(&attr::MARKING));
    assert_eq!(&tag[8..], b"/DIS", "the DIS timestamp in hexadecimal, then the gateway mark");

    // The same state again: nothing to send (the federation has it).
    bridge.on_datagram(
        &encode(&Body::EntityState(state.clone()), 7, 1),
        source(),
        at.after(Duration::from_secs(1)),
    );
    assert!(commands(&bridge.drain()).is_empty());

    // It moves: only Spatial changes.
    state.location.x += 10.0;
    bridge.on_datagram(&encode(&Body::EntityState(state), 7, 1), source(), at.after(Duration::from_secs(2)));
    let sent = commands(&bridge.drain());
    let [HlaCommand::Update { values, .. }] = &sent[..] else { panic!("{sent:?}") };
    assert_eq!(values.keys().copied().collect::<Vec<_>>(), [attr::SPATIAL]);
}

#[test]
fn the_gateway_drops_its_own_pdus_when_they_come_back() {
    let mut bridge = bridge();
    let at = start();
    let jet = handle(1);
    let sent = pdus(&discover_aircraft(&mut bridge, &jet, EntityId::new(7, 7, 7), at));
    assert_eq!(sent.len(), 1, "the federation aircraft goes to DIS");
    let outputs = discover_aircraft(&mut bridge, &handle(2), EntityId::new(7, 7, 8), at);
    let octets = outputs
        .iter()
        .find_map(|output| match output {
            Output::Dis(octets) => Some(octets),
            Output::Hla(_) => None,
        })
        .expect("a PDU sent");
    // The same octets, back from the network: an echo.
    bridge.on_datagram(octets, source(), at.after(Duration::from_millis(5)));
    assert!(bridge.drain().is_empty(), "nothing goes to the federation");
    assert_eq!(bridge.stats().echoes, 1);
    assert_eq!(bridge.stats().registered, 0);
}

#[test]
fn dis_pdus_about_federation_objects_are_dropped_whatever_their_octets() {
    let mut bridge = bridge();
    let at = start();
    discover_aircraft(&mut bridge, &handle(1), EntityId::new(7, 7, 7), at);
    // Another simulator (or an echo past the window) with the federation's identifier.
    let impostor = ground_vehicle(EntityId::new(7, 7, 7));
    bridge.on_datagram(
        &encode(&Body::EntityState(impostor), 6, 1),
        source(),
        at.after(Duration::from_secs(60)),
    );
    let fire = Fire {
        firing: EntityId::new(7, 7, 7),
        target: EntityId::new(1, 1, 1),
        munition: EntityId::NONE,
        event: EntityId::new(7, 7, 1),
        fire_mission_index: 0,
        location: Vec3f64::default(),
        descriptor: MunitionDescriptor::default(),
        velocity: Vec3f32::default(),
        range: 0.0,
    };
    bridge.on_datagram(&encode(&Body::Fire(fire), 7, 1), source(), at.after(Duration::from_secs(60)));
    assert!(commands(&bridge.drain()).is_empty());
    assert_eq!(bridge.stats().owned_by_federation, 2);
}

#[test]
fn a_federation_object_with_the_identifier_of_a_dis_entity_is_not_sent_to_dis() {
    let mut bridge = bridge();
    let at = start();
    bridge.on_datagram(
        &encode(&Body::EntityState(ground_vehicle(EntityId::new(1, 2, 3))), 7, 1),
        source(),
        at,
    );
    bridge.drain();
    let outputs = discover_aircraft(&mut bridge, &handle(9), EntityId::new(1, 2, 3), at);
    assert!(pdus(&outputs).is_empty(), "conflict: not sent");
    assert_eq!(bridge.stats().conflicts, 1);
    bridge.on_tick(at.after(Duration::from_secs(6)));
    assert!(pdus(&bridge.drain()).is_empty());
    // The DIS entity times out at 12 s: the federation object goes to DIS at once, without waiting for a
    // reflection (it may never be updated again).
    bridge.on_tick(at.after(Duration::from_secs(13)));
    let sent = pdus(&bridge.drain());
    let [Pdu { body: Body::EntityState(state), .. }] = &sent[..] else { panic!("{sent:?}") };
    assert_eq!(state.entity_id, EntityId::new(1, 2, 3));
    assert_eq!(state.marking.text(), "HLA-1");
}

#[test]
fn interactions_about_dis_entities_do_not_go_back_to_dis() {
    let mut bridge = bridge();
    let at = start();
    bridge.on_datagram(
        &encode(&Body::EntityState(ground_vehicle(EntityId::new(1, 2, 3))), 7, 1),
        source(),
        at,
    );
    bridge.drain();
    let fire = WeaponFire { firing_object: RtiObjectId::new("dis.1.2.3"), ..WeaponFire::default() };
    bridge.on_hla(
        HlaEvent::Received { class: InteractionClass::WeaponFire, values: fire.encode(), tag: Bytes::new() },
        at,
    );
    assert!(pdus(&bridge.drain()).is_empty());
    // A federation entity's fire does go.
    discover_aircraft(&mut bridge, &handle(1), EntityId::new(7, 7, 7), at);
    let fire = WeaponFire {
        firing_object: RtiObjectId::new("hla-jet"),
        target_object: RtiObjectId::new("dis.1.2.3"),
        ..WeaponFire::default()
    };
    bridge.on_hla(
        HlaEvent::Received { class: InteractionClass::WeaponFire, values: fire.encode(), tag: Bytes::new() },
        at,
    );
    let sent = pdus(&bridge.drain());
    let [Pdu { body: Body::Fire(fire), .. }] = &sent[..] else { panic!("{sent:?}") };
    assert_eq!(fire.firing, EntityId::new(7, 7, 7));
    assert_eq!(fire.target, EntityId::new(1, 2, 3), "the DIS entity, found by its object name");
}

#[test]
fn silent_dis_entities_are_deleted_after_the_timeout() {
    let mut bridge = bridge();
    let at = start();
    bridge.on_datagram(
        &encode(&Body::EntityState(ground_vehicle(EntityId::new(1, 2, 3))), 7, 1),
        source(),
        at,
    );
    let key = match &commands(&bridge.drain())[..] {
        [HlaCommand::Register { key, .. }] => *key,
        other => panic!("{other:?}"),
    };
    bridge.on_tick(at.after(Duration::from_secs(11)));
    assert!(bridge.drain().is_empty(), "11 s of silence: still there");
    bridge.on_tick(at.after(Duration::from_millis(12_100)));
    assert_eq!(commands(&bridge.drain()), [HlaCommand::Delete { key }]);
    assert_eq!(bridge.stats().timed_out, 1);
    assert_eq!(bridge.object_counts().0, 0);
}

#[test]
fn a_deactivated_dis_entity_is_deleted_at_once() {
    let mut bridge = bridge();
    let at = start();
    let mut state = ground_vehicle(EntityId::new(1, 2, 3));
    bridge.on_datagram(&encode(&Body::EntityState(state.clone()), 7, 1), source(), at);
    bridge.drain();
    state.appearance |= DEACTIVATED;
    bridge.on_datagram(&encode(&Body::EntityState(state), 7, 1), source(), at);
    assert!(matches!(commands(&bridge.drain())[..], [HlaCommand::Delete { key: ObjectKey(1) }]));
    assert_eq!(bridge.stats().deactivated, 1);
}

#[test]
fn federation_entities_get_a_heartbeat_with_their_position_extrapolated() {
    let mut bridge = bridge();
    let at = start();
    let first = pdus(&discover_aircraft(&mut bridge, &handle(1), EntityId::new(7, 7, 7), at));
    let Body::EntityState(first) = &first[0].body else { panic!() };
    bridge.on_tick(at.after(Duration::from_secs(4)));
    assert!(bridge.drain().is_empty(), "no heartbeat before 5 s");
    bridge.on_tick(at.after(Duration::from_secs(5)));
    let beat = pdus(&bridge.drain());
    let [Pdu { body: Body::EntityState(beat), .. }] = &beat[..] else { panic!("{beat:?}") };
    // 100 m/s along X for 5 s.
    assert!(
        (beat.location.x - first.location.x - 500.0).abs() < 1e-6,
        "{} -> {}",
        first.location.x,
        beat.location.x
    );
    assert_eq!(beat.location.y, first.location.y);
    assert_eq!(bridge.stats().heartbeats, 1);
}

#[test]
fn a_removed_federation_entity_leaves_dis_deactivated() {
    let mut bridge = bridge();
    let at = start();
    discover_aircraft(&mut bridge, &handle(1), EntityId::new(7, 7, 7), at);
    bridge.on_hla(HlaEvent::Removed { object: handle(1) }, at.after(Duration::from_secs(1)));
    let last = pdus(&bridge.drain());
    let [Pdu { body: Body::EntityState(last), .. }] = &last[..] else { panic!("{last:?}") };
    assert_ne!(last.appearance & DEACTIVATED, 0);
    bridge.on_tick(at.after(Duration::from_secs(30)));
    assert!(bridge.drain().is_empty(), "no heartbeat after removal");
}

#[test]
fn losing_the_federation_deactivates_its_entities_and_registers_dis_entities_again_later() {
    let mut bridge = bridge();
    let at = start();
    bridge.on_datagram(
        &encode(&Body::EntityState(ground_vehicle(EntityId::new(1, 2, 3))), 7, 1),
        source(),
        at,
    );
    discover_aircraft(&mut bridge, &handle(1), EntityId::new(7, 7, 7), at);
    bridge.drain();
    bridge.hla_lost(at);
    let left = pdus(&bridge.drain());
    let [Pdu { body: Body::EntityState(left), .. }] = &left[..] else { panic!("{left:?}") };
    assert_eq!(left.entity_id, EntityId::new(7, 7, 7));
    assert_ne!(left.appearance & DEACTIVATED, 0);
    // DIS keeps going while the federation is away: nothing is sent to it.
    let mut moved = ground_vehicle(EntityId::new(1, 2, 3));
    moved.location.z += 5.0;
    bridge.on_datagram(&encode(&Body::EntityState(moved), 7, 1), source(), at.after(Duration::from_secs(1)));
    assert!(commands(&bridge.drain()).is_empty());
    bridge.hla_connected(at.after(Duration::from_secs(2)));
    let again = commands(&bridge.drain());
    let [HlaCommand::Register { name, values, .. }] = &again[..] else { panic!("{again:?}") };
    assert_eq!(name, "dis.1.2.3");
    let (attributes, _) = EntityAttributes::decode(values);
    assert!(
        (attributes.spatial.unwrap().world_location.z
            - (ground_vehicle(EntityId::new(1, 2, 3)).location.z + 5.0))
            .abs()
            < 1e-9
    );
}

#[test]
fn other_exercises_and_unknown_types_are_counted_not_translated() {
    let mut bridge = bridge();
    let at = start();
    bridge.on_datagram(
        &encode(&Body::EntityState(ground_vehicle(EntityId::new(1, 2, 3))), 7, 2),
        source(),
        at,
    );
    let mut collision = encode(&Body::EntityState(ground_vehicle(EntityId::new(1, 2, 4))), 7, 1);
    collision[2] = 4;
    bridge.on_datagram(&collision, source(), at);
    let mut unknown = collision.clone();
    unknown[2] = 200;
    bridge.on_datagram(&unknown, source(), at);
    assert!(bridge.drain().is_empty());
    assert_eq!(bridge.stats().other_exercise, 1);
    assert_eq!(bridge.stats().not_translated.get(&4), Some(&1));
    assert_eq!(bridge.stats().not_translated.get(&200), Some(&1));
}

#[test]
fn a_provide_update_request_resends_the_values_of_a_dis_object() {
    let mut bridge = bridge();
    let at = start();
    bridge.on_datagram(
        &encode(&Body::EntityState(ground_vehicle(EntityId::new(1, 2, 3))), 7, 1),
        source(),
        at,
    );
    let key = match &commands(&bridge.drain())[..] {
        [HlaCommand::Register { key, .. }] => *key,
        other => panic!("{other:?}"),
    };
    bridge.on_hla(HlaEvent::Registered { key, object: handle(42), name: "dis.1.2.3".into() }, at);
    bridge.on_hla(
        HlaEvent::ProvideUpdate { object: handle(42), attributes: vec![attr::MARKING, attr::SPATIAL] },
        at,
    );
    let sent = commands(&bridge.drain());
    let [HlaCommand::Update { values, .. }] = &sent[..] else { panic!("{sent:?}") };
    assert_eq!(values.keys().copied().collect::<Vec<_>>(), [attr::SPATIAL, attr::MARKING]);
}

#[test]
fn object_names_and_keys_go_both_ways() {
    for key in [
        DisKey::Entity(EntityId::new(1, 2, 3)),
        DisKey::Transmitter(EntityId::new(65535, 0, 9), 4),
        DisKey::Receiver(EntityId::new(0, 0, 1), 0),
    ] {
        assert_eq!(DisKey::from_object_name(&key.object_name()), Some(key));
    }
    assert_eq!(DisKey::from_object_name("dis.1.2"), None);
    assert_eq!(DisKey::from_object_name("dis.1.2.3.xx4"), None);
    assert_eq!(DisKey::from_object_name("HLAobject12"), None);
}

#[test]
fn a_dis_fire_names_the_entities_the_federation_knows() {
    let mut bridge = bridge();
    let at = start();
    bridge.on_datagram(
        &encode(&Body::EntityState(ground_vehicle(EntityId::new(1, 2, 3))), 7, 1),
        source(),
        at,
    );
    discover_aircraft(&mut bridge, &handle(1), EntityId::new(7, 7, 7), at);
    bridge.drain();
    let fire = Fire {
        firing: EntityId::new(1, 2, 3),
        target: EntityId::new(7, 7, 7),
        munition: EntityId::new(5, 5, 5),
        event: EntityId::new(1, 2, 44),
        fire_mission_index: 0,
        location: Vec3f64::default(),
        descriptor: MunitionDescriptor::default(),
        velocity: Vec3f32::default(),
        range: 0.0,
    };
    bridge.on_datagram(&encode(&Body::Fire(fire), 6, 1), source(), at);
    let sent = commands(&bridge.drain());
    let [HlaCommand::Send { class: InteractionClass::WeaponFire, values, .. }] = &sent[..] else {
        panic!("{sent:?}")
    };
    let (interaction, issues) = WeaponFire::decode(values);
    assert!(issues.is_empty());
    assert_eq!(interaction.firing_object.as_str(), "dis.1.2.3");
    assert_eq!(interaction.target_object.as_str(), "hla-jet");
    assert_eq!(interaction.munition_object.as_str(), "", "an entity nobody knows");
    assert_eq!(interaction.event_identifier.count, 44);
    assert_eq!(mapping::fire_pdu(&interaction, &|_| EntityId::NONE).event.number, 44);
}

#[test]
fn a_reflection_without_spatial_sends_the_position_extrapolated_from_the_last_spatial() {
    let mut bridge = bridge();
    let at = start();
    let first = pdus(&discover_aircraft(&mut bridge, &handle(1), EntityId::new(7, 7, 7), at));
    let Body::EntityState(first) = &first[0].body else { panic!() };
    // Three seconds later only the marking changes (a turret, a light...).
    let marking = EntityAttributes {
        marking: Some(MarkingStruct { encoding: 1, data: *b"HLA-2\0\0\0\0\0\0" }),
        ..Default::default()
    };
    bridge.on_hla(
        HlaEvent::Reflected {
            object: handle(1),
            values: marking.encode(ObjectClass::Aircraft),
            tag: Bytes::new(),
        },
        at.after(Duration::from_secs(3)),
    );
    let sent = pdus(&bridge.drain());
    let [Pdu { body: Body::EntityState(state), .. }] = &sent[..] else { panic!("{sent:?}") };
    assert_eq!(state.marking.text(), "HLA-2");
    assert!(
        (state.location.x - first.location.x - 300.0).abs() < 1e-6,
        "100 m/s for 3 s, not the old position"
    );
    // The heartbeat 5 s after that send keeps extrapolating from the Spatial, not from the marking.
    bridge.on_tick(at.after(Duration::from_secs(8)));
    let beat = pdus(&bridge.drain());
    let [Pdu { body: Body::EntityState(beat), .. }] = &beat[..] else { panic!("{beat:?}") };
    assert!((beat.location.x - first.location.x - 800.0).abs() < 1e-6);
}

#[test]
fn a_refused_registration_is_tried_again_even_if_nothing_changes() {
    let mut bridge = bridge();
    let at = start();
    let state = ground_vehicle(EntityId::new(1, 2, 3));
    bridge.on_datagram(&encode(&Body::EntityState(state.clone()), 7, 1), source(), at);
    let key = match &commands(&bridge.drain())[..] {
        [HlaCommand::Register { key, .. }] => *key,
        other => panic!("{other:?}"),
    };
    bridge.on_hla(HlaEvent::RegistrationFailed { key, reason: "busy".into() }, at);
    // A parked vehicle: the same state at its next heartbeat.
    bridge.on_datagram(&encode(&Body::EntityState(state), 7, 1), source(), at.after(Duration::from_secs(5)));
    assert!(matches!(commands(&bridge.drain())[..], [HlaCommand::Register { .. }]));
}

#[test]
fn events_of_a_lost_session_are_ignored_and_late_registrations_too() {
    let mut bridge = bridge();
    let at = start();
    bridge.on_datagram(
        &encode(&Body::EntityState(ground_vehicle(EntityId::new(1, 2, 3))), 7, 1),
        source(),
        at,
    );
    let key = match &commands(&bridge.drain())[..] {
        [HlaCommand::Register { key, .. }] => *key,
        other => panic!("{other:?}"),
    };
    bridge.hla_lost(at);
    // What the old session still says: a discovery, a registration answer.
    bridge.on_hla(
        HlaEvent::Discovered { object: handle(5), class: ObjectClass::Aircraft, name: "late".into() },
        at,
    );
    bridge.on_hla(HlaEvent::Registered { key, object: handle(6), name: "HLAobject-6".into() }, at);
    assert!(bridge.drain().is_empty());
    assert_eq!(bridge.object_counts(), (1, 0));
    bridge.hla_connected(at);
    let again = commands(&bridge.drain());
    let [HlaCommand::Register { name, .. }] = &again[..] else { panic!("{again:?}") };
    assert_eq!(name, "dis.1.2.3", "the name of the lost session is not kept");
    // An answer for the new session is taken.
    bridge.on_hla(HlaEvent::Registered { key, object: handle(7), name: "dis.1.2.3".into() }, at);
    bridge.on_hla(HlaEvent::ProvideUpdate { object: handle(7), attributes: vec![attr::SPATIAL] }, at);
    assert!(matches!(commands(&bridge.drain())[..], [HlaCommand::Update { .. }]));
}

#[test]
fn what_a_gateway_brought_from_dis_is_not_sent_back_to_dis_unless_relaying() {
    for relay in [false, true] {
        let mut config = BridgeConfig::default();
        config.translate.relay_other_gateways = relay;
        let mut bridge = bridge_with(config);
        let at = start();
        let discovered = HlaEvent::Discovered {
            object: handle(1),
            class: ObjectClass::GroundVehicle,
            name: "dis.4.4.4".into(),
        };
        bridge.on_hla(discovered, at);
        let values = federation_aircraft(EntityId::new(4, 4, 4), 10.0).encode(ObjectClass::GroundVehicle);
        let tag = microrti_dis_gateway::bridge::timestamp_tag(0x1234);
        bridge.on_hla(HlaEvent::Reflected { object: handle(1), values, tag: tag.clone() }, at);
        let fire = WeaponFire { firing_object: RtiObjectId::new("dis.4.4.4"), ..WeaponFire::default() };
        bridge.on_hla(
            HlaEvent::Received { class: InteractionClass::WeaponFire, values: fire.encode(), tag },
            at,
        );
        let sent = pdus(&bridge.drain());
        if relay {
            assert_eq!(sent.len(), 2, "relaying between DIS sites: the entity and its fire");
        } else {
            assert!(sent.is_empty(), "{sent:?}");
            assert_eq!(bridge.stats().from_other_gateways, 2);
        }
    }
}

#[test]
fn everything_the_gateway_brings_from_dis_carries_the_gateway_mark() {
    let mut bridge = bridge();
    let at = start();
    bridge.on_datagram(
        &encode(&Body::EntityState(ground_vehicle(EntityId::new(1, 2, 3))), 7, 1),
        source(),
        at,
    );
    for command in commands(&bridge.drain()) {
        let HlaCommand::Register { tag, .. } = command else { panic!() };
        assert!(microrti_dis_gateway::bridge::is_gateway_tag(&tag));
        assert!(microrti_dis_gateway::bridge::tag_timestamp(&tag).is_some(), "the timestamp first");
    }
}

#[test]
fn two_federation_objects_with_one_dis_identifier_go_to_dis_one_at_a_time() {
    let mut bridge = bridge();
    let at = start();
    assert_eq!(pdus(&discover_aircraft(&mut bridge, &handle(1), EntityId::new(7, 7, 7), at)).len(), 1);
    assert!(pdus(&discover_aircraft(&mut bridge, &handle(2), EntityId::new(7, 7, 7), at)).is_empty());
    assert_eq!(bridge.stats().conflicts, 1);
    bridge.on_hla(HlaEvent::Removed { object: handle(1) }, at.after(Duration::from_secs(1)));
    let sent = pdus(&bridge.drain());
    assert_eq!(sent.len(), 2, "the first leaves (deactivated), the second takes over: {sent:?}");
    let Body::EntityState(last) = &sent[1].body else { panic!() };
    assert_eq!(last.appearance & DEACTIVATED, 0);
}

#[test]
fn a_deactivated_entity_state_update_deletes_the_entity() {
    let mut bridge = bridge();
    let at = start();
    let state = ground_vehicle(EntityId::new(1, 2, 3));
    bridge.on_datagram(&encode(&Body::EntityState(state.clone()), 7, 1), source(), at);
    bridge.drain();
    let update = microrti_dis_gateway::dis::pdu::EntityStateUpdate {
        entity_id: state.entity_id,
        velocity: state.velocity,
        location: state.location,
        orientation: state.orientation,
        appearance: DEACTIVATED,
        variable_parameters: Vec::new(),
    };
    bridge.on_datagram(&encode(&Body::EntityStateUpdate(update), 7, 1), source(), at);
    assert!(matches!(commands(&bridge.drain())[..], [HlaCommand::Delete { .. }]));
}

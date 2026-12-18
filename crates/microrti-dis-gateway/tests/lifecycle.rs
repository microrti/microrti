//! The life of objects through the running gateway: timeouts, deactivation, heartbeats, the gateway
//! leaving.

use microrti_client::Callback;
use microrti_dis_gateway::dis::appearance::DEACTIVATED;
use microrti_dis_gateway::dis::pdu::Body;
use microrti_dis_gateway::dis::wire::EntityId;
use microrti_dis_gateway::rpr::ObjectClass;

use crate::common::{Harness, ground_vehicle};
use crate::entities::aircraft;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_silent_dis_entity_is_removed_from_the_federation() {
    let harness = Harness::start(|config| config.timing.entity_timeout = 0.5).await;
    let federate = harness.federate();
    harness.send(&Body::EntityState(ground_vehicle(EntityId::new(3, 3, 3))), 7).await;
    let (object, _) = federate.discovered("dis.3.3.3").expect("discovered");
    federate
        .wait_for(|callback| match callback {
            Callback::RemoveObjectInstance { object_instance, .. } if *object_instance == object => Some(()),
            _ => None,
        })
        .expect("removed after half a second of silence");
    let stats = harness.stop().await;
    assert_eq!(stats.timed_out, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_deactivated_dis_entity_is_removed_at_once() {
    let harness = Harness::start(|config| config.timing.entity_timeout = 600.0).await;
    let federate = harness.federate();
    let mut state = ground_vehicle(EntityId::new(3, 3, 4));
    harness.send(&Body::EntityState(state.clone()), 6).await;
    let (object, _) = federate.discovered("dis.3.3.4").expect("discovered");
    state.appearance |= DEACTIVATED;
    harness.send(&Body::EntityState(state), 6).await;
    federate
        .wait_for(|callback| match callback {
            Callback::RemoveObjectInstance { object_instance, .. } if *object_instance == object => Some(()),
            _ => None,
        })
        .expect("removed when it says it leaves");
    let stats = harness.stop().await;
    assert_eq!(stats.deactivated, 1);
    assert_eq!(stats.timed_out, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_federation_entity_gets_heartbeats_with_its_position_extrapolated() {
    let harness = Harness::start(|config| config.timing.heartbeat = 0.3).await;
    let federate = harness.federate();
    federate.register(ObjectClass::Aircraft, &aircraft(200.0).encode(ObjectClass::Aircraft));
    let mut positions = Vec::new();
    while positions.len() < 3 {
        let (pdu, _) = harness
            .receive(
                |pdu, _| matches!(&pdu.body, Body::EntityState(s) if s.entity_id == EntityId::new(5, 6, 7)),
            )
            .await
            .expect("heartbeats keep coming");
        let Body::EntityState(state) = pdu.body else { unreachable!() };
        positions.push(state.location.x);
    }
    // One update only: every later PDU is a heartbeat, further along X at 200 m/s.
    assert!(positions[1] > positions[0] + 30.0 && positions[2] > positions[1] + 30.0, "{positions:?}");
    let stats = harness.stop().await;
    assert!(stats.heartbeats >= 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn when_the_gateway_leaves_its_objects_leave_both_sides() {
    let harness = Harness::start(|_| {}).await;
    let federate = harness.federate();
    federate.register(ObjectClass::Aircraft, &aircraft(0.0).encode(ObjectClass::Aircraft));
    harness
        .receive(|pdu, _| matches!(&pdu.body, Body::EntityState(s) if s.entity_id == EntityId::new(5, 6, 7)))
        .await
        .expect("the federation entity reaches DIS");
    harness.send(&Body::EntityState(ground_vehicle(EntityId::new(4, 4, 4))), 7).await;
    let (dis_object, _) = federate.discovered("dis.4.4.4").expect("discovered");
    let (_, last) = harness.stop_collecting().await;
    assert!(
        last.iter().any(|pdu| matches!(&pdu.body,
            Body::EntityState(s) if s.entity_id == EntityId::new(5, 6, 7) && s.appearance & DEACTIVATED != 0)),
        "the federation entity leaves DIS: {last:?}"
    );
    federate
        .wait_for(|callback| match callback {
            Callback::RemoveObjectInstance { object_instance, .. } if *object_instance == dis_object => {
                Some(())
            }
            _ => None,
        })
        .expect("the gateway's objects are deleted when it resigns");
}

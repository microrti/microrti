//! No loops: what comes from DIS never goes back to DIS, what comes from the federation never comes back
//! into it, through the running gateway.

use microrti_client::Callback;
use microrti_dis_gateway::bridge::Stats;
use microrti_dis_gateway::dis::pdu::{Body, Fire};
use microrti_dis_gateway::dis::wire::{EntityId, MunitionDescriptor, Vec3f32, Vec3f64};
use microrti_dis_gateway::rpr::{InteractionClass, ObjectClass};

use crate::common::{Harness, ground_vehicle};
use crate::entities::aircraft;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_gateways_own_pdus_sent_back_never_reach_the_federation() {
    let harness = Harness::start(|_| {}).await;
    let federate = harness.federate();
    federate.register(ObjectClass::Aircraft, &aircraft(100.0).encode(ObjectClass::Aircraft));
    let (_, octets) = harness
        .receive(|pdu, _| matches!(&pdu.body, Body::EntityState(s) if s.entity_id == EntityId::new(5, 6, 7)))
        .await
        .expect("the federation entity reaches DIS");
    // The network brings the PDU back (multicast loopback, broadcast), and another copy with a different
    // timestamp arrives later (an echo past the window, or a simulator using the same identifier).
    harness.send_raw(&octets).await;
    let mut later = octets.clone();
    later[7] ^= 0x10;
    harness.send_raw(&later).await;
    // A genuine DIS entity after them: once it is discovered, the echoes have been handled.
    harness.send(&Body::EntityState(ground_vehicle(EntityId::new(1, 1, 1))), 7).await;
    let mut discovered = Vec::new();
    federate.wait_for(|callback| match callback {
        Callback::DiscoverObjectInstance { object_instance_name, .. } => {
            discovered.push(object_instance_name.clone());
            (object_instance_name == "dis.1.1.1").then_some(())
        }
        _ => None,
    });
    assert_eq!(discovered, ["dis.1.1.1"], "the echoes made no object");
    let stats = harness.stop().await;
    assert_eq!(stats.echoes, 1);
    assert_eq!(stats.owned_by_federation, 1);
    assert_eq!(stats.registered, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn dis_entities_and_their_events_never_go_back_to_dis() {
    let harness = Harness::start(|config| config.timing.heartbeat = 0.2).await;
    let federate = harness.federate();
    let dis = EntityId::new(1, 2, 3);
    harness.send(&Body::EntityState(ground_vehicle(dis)), 7).await;
    federate.discovered("dis.1.2.3").expect("the DIS entity is in the federation");
    let fire = Fire {
        firing: dis,
        target: EntityId::new(5, 6, 7),
        munition: EntityId::NONE,
        event: EntityId::new(1, 2, 1),
        fire_mission_index: 0,
        location: Vec3f64::new(1.0, 2.0, 3.0),
        descriptor: MunitionDescriptor::default(),
        velocity: Vec3f32::default(),
        range: 0.0,
    };
    harness.send(&Body::Fire(fire), 7).await;
    federate.received(InteractionClass::WeaponFire).expect("the DIS fire is in the federation");
    // The federation has an entity of its own: the gateway sends it, with heartbeats, the whole time.
    federate.register(ObjectClass::Aircraft, &aircraft(100.0).encode(ObjectClass::Aircraft));
    let mut seen = Vec::new();
    for _ in 0..3 {
        harness
            .receive(|pdu, _| {
                seen.push(pdu.body.clone());
                matches!(&pdu.body, Body::EntityState(s) if s.entity_id == EntityId::new(5, 6, 7))
            })
            .await
            .expect("the federation entity and its heartbeats reach DIS");
    }
    let stats = harness.stop().await;
    for body in &seen {
        match body {
            Body::EntityState(state) => assert_ne!(state.entity_id, dis, "a DIS entity sent back to DIS"),
            other => panic!("only the federation entity should be sent: {other:?}"),
        }
    }
    assert_eq!(stats.pdus_out.get(&2), None, "no Fire PDU sent");
    assert!(stats.heartbeats >= 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_gateways_on_one_dis_network_do_not_loop() {
    use microrti_dis_gateway::dis::frame::{SplitOptions, split};
    use microrti_dis_gateway::dis::pdu;

    // The shared DIS network: one socket both gateways send to, which hands what one sends to the other.
    let network = tokio::net::UdpSocket::bind("127.0.0.1:0").await.expect("bind the network");
    let shared = network.local_addr().expect("network address");
    let embedded =
        microrti_client::embedded::EmbeddedRti::new(microrti_client::embedded::RtiConfig::default());
    let federation = crate::common::unique("shared");
    let a = Harness::start_on(embedded.clone(), &federation, |c| c.dis.destinations = vec![shared]).await;
    let b = Harness::start_on(embedded, &federation, |c| c.dis.destinations = vec![shared]).await;
    let federate = a.federate();

    let dis = EntityId::new(1, 1, 1);
    let octets = crate::common::encode(&Body::EntityState(ground_vehicle(dis)), 7, 1);
    network.send_to(&octets, a.gateway).await.expect("send");
    network.send_to(&octets, b.gateway).await.expect("send");
    federate.register(ObjectClass::Aircraft, &aircraft(0.0).encode(ObjectClass::Aircraft));

    // Both gateways bring the DIS entity into the federation (the federation sees it twice: two gateways
    // on one network is a configuration to avoid, but it must not loop).
    let mut discovered = 0;
    federate.wait_for(|callback| match callback {
        Callback::DiscoverObjectInstance { .. } => {
            discovered += 1;
            (discovered == 2).then_some(())
        }
        _ => None,
    });
    assert_eq!(discovered, 2);

    // The network carries everything each gateway sends to the other, for the first 40 datagrams or two
    // seconds. A loop would bounce datagrams between the gateways without end.
    let mut buffer = vec![0u8; 65_536];
    let mut seen = Vec::new();
    let mut aircraft = 0;
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
    while seen.len() < 40 {
        let Ok(Ok((length, from))) = tokio::time::timeout_at(deadline, network.recv_from(&mut buffer)).await
        else {
            break;
        };
        let datagram = buffer[..length].to_vec();
        let other = if from == a.gateway { b.gateway } else { a.gateway };
        network.send_to(&datagram, other).await.expect("forward");
        for frame in &split(&datagram, &SplitOptions::default()).frames {
            if let Ok(Some(decoded)) = pdu::decode(frame) {
                if matches!(&decoded.body, Body::EntityState(state) if state.entity_id == EntityId::new(5, 6, 7))
                {
                    aircraft += 1;
                }
                seen.push(decoded.body);
            }
        }
    }
    let stats_a = a.stop().await;
    let stats_b = b.stop().await;
    assert!(aircraft >= 1, "the federation's aircraft reached DIS");
    for body in &seen {
        if let Body::EntityState(state) = body {
            assert_ne!(state.entity_id, dis, "a DIS entity went back to DIS");
        }
    }
    let sent = Stats::total(&stats_a.pdus_out) + Stats::total(&stats_b.pdus_out);
    assert!(sent < 20, "the gateways sent {sent} PDUs: a loop\nA: {stats_a}\nB: {stats_b}");
    assert!(stats_a.from_other_gateways + stats_b.from_other_gateways >= 1, "the marks were seen");
    // The federation saw the DIS entity twice (once per gateway), and perhaps one copy of the aircraft:
    // two gateways on one DIS network is a configuration to avoid, but nothing loops.
    let more =
        federate.drain().into_iter().filter(|c| matches!(c, Callback::DiscoverObjectInstance { .. })).count();
    assert!(more <= 1, "{more} more discoveries");
}

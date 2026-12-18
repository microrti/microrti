//! The gateway against the `microrti` server over the Federate Protocol (TCP), as it is deployed.

use std::sync::Arc;

use microrti::{RtiServer, ServerSettings, TransportKind};
use microrti_client::{RtiAmbassador, RtiConfiguration};
use microrti_dis_gateway::app::AmbassadorFactory;
use microrti_dis_gateway::dis::pdu::Body;
use microrti_dis_gateway::dis::wire::EntityId;
use microrti_dis_gateway::rpr::ObjectClass;

use crate::common::{Harness, TestFederate, ground_vehicle};
use crate::entities::aircraft;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_gateway_works_through_a_real_rti_server() {
    let server =
        tokio::task::block_in_place(|| RtiServer::start(ServerSettings::loopback(&[TransportKind::Tcp])))
            .expect("start the RTI server");
    let address = server.local_endpoint(TransportKind::Tcp).expect("a TCP listener");
    let factory: AmbassadorFactory = Arc::new(RtiAmbassador::new);
    let rti_address = address.clone();
    let harness = Harness::start_with(factory, None, move |config| config.hla.rti = rti_address).await;

    // A federate of the test, also over TCP.
    let configuration = RtiConfiguration::new().with_rti_address(address);
    let federate = TestFederate::join_with(RtiAmbassador::new(), &harness.federation, Some(&configuration));

    harness.send(&Body::EntityState(ground_vehicle(EntityId::new(6, 6, 6))), 7).await;
    federate.discovered("dis.6.6.6").expect("the DIS entity reaches the federation through the server");
    federate.register(ObjectClass::Aircraft, &aircraft(10.0).encode(ObjectClass::Aircraft));
    harness
        .receive(|pdu, _| matches!(&pdu.body, Body::EntityState(s) if s.entity_id == EntityId::new(5, 6, 7)))
        .await
        .expect("the federation entity reaches DIS through the server");
    let stats = harness.stop().await;
    assert_eq!(stats.registered, 1);
    tokio::task::block_in_place(|| {
        drop(federate);
        drop(server);
    });
}

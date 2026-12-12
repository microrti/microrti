//! End-to-end: `RtiAmbassador::close` on a joined federate, over the Federate Protocol and with the
//! embedded RTI. The RTI sees the connection end as it sees a lost one (4.1.6): it resigns the federate
//! with its Automatic Resign Directive (10.45), and the other federates see the effect.

use crate::common;

use std::time::Duration;

use common::{Connect, Federate, TestRti};
use microrti::{RtiConfig, TransportKind};
use microrti_client::embedded::EmbeddedRti;
use microrti_client::{Callback, ExceptionKind, FomModule, ResignAction};

/// `owner` creates the federation execution, registers an instance and closes; `watcher` sees the instance
/// removed by the directive and can destroy the federation execution once it has resigned itself.
fn close_a_joined_federate(owner: &Federate, watcher: &Federate, name: &str) {
    let fom = FomModule::file(concat!(env!("CARGO_MANIFEST_DIR"), "/../../fom/RestaurantFOMmodule-2025.xml"));
    owner.rti.create_federation_execution(name, &fom).unwrap();
    owner.rti.join_federation_execution_with_name("Owner", "Closer", name).unwrap();
    watcher.rti.join_federation_execution_with_name("Watcher", "Watcher", name).unwrap();
    owner.rti.set_automatic_resign_directive(ResignAction::DeleteObjects).unwrap();
    let class = owner.rti.get_object_class_handle("Food.Drink.Soda").unwrap();
    let cups = owner.rti.get_attribute_handle(&class, "NumberCups").unwrap();
    let attributes = [cups].into_iter().collect();
    owner.rti.publish_object_class_attributes(&class, &attributes).unwrap();
    watcher.rti.subscribe_object_class_attributes(&class, &attributes).unwrap();
    let instance = owner.rti.register_object_instance(&class).unwrap();
    watcher.wait_for("the discovery", |callback| {
        matches!(callback, Callback::DiscoverObjectInstance { object_instance, .. } if object_instance == &instance)
    });
    watcher.rti.resign_federation_execution(ResignAction::NoAction).unwrap();
    let joined = watcher.rti.destroy_federation_execution(name).unwrap_err();
    assert_eq!(joined.kind, ExceptionKind::FederatesCurrentlyJoined);
    watcher.rti.join_federation_execution_with_name("Watcher", "Watcher", name).unwrap();
    watcher.rti.subscribe_object_class_attributes(&class, &attributes).unwrap();
    watcher.wait_for("the discovery after joining again", |callback| {
        matches!(callback, Callback::DiscoverObjectInstance { object_instance, .. } if object_instance == &instance)
    });

    owner.rti.close();
    assert!(!owner.rti.is_connected());
    watcher.wait_for("the removal by the directive", |callback| {
        matches!(callback, Callback::RemoveObjectInstance { object_instance, .. } if object_instance == &instance)
    });
    // Only the watcher is left: once it resigns, the federation execution can be destroyed.
    watcher.rti.resign_federation_execution(ResignAction::NoAction).unwrap();
    watcher.rti.destroy_federation_execution(name).unwrap();
    // Nothing was lost on the side of the federate that closed.
    assert!(!owner.saw(|callback| matches!(callback, Callback::ConnectionLost { .. })));
    owner.rti.close();
}

#[test]
fn a_joined_federate_that_closes_is_resigned_by_the_rti_over_the_federate_protocol() {
    let server = TestRti::start();
    let address = server.address(TransportKind::Tcp);
    let owner = Federate::connect(&address);
    let watcher = Federate::connect(&server.address(TransportKind::WebSocket));
    server.wait_until("two connected federates", |status| status.connected == 2);
    close_a_joined_federate(&owner, &watcher, "Closing");
    let status = server.wait_until("the session of the federate that closed ended", |status| {
        status.sessions == 1 && status.connected == 1 && status.federates == 0
    });
    assert!(status.federations.is_empty(), "{status:?}");
    // The session was terminated by the federate, not lost.
    assert_eq!(status.sessions_lost, 0);

    // The same ambassador connects again and works.
    let again = Connect::to(&address).connect_with(owner.rti.clone()).unwrap();
    assert!(again.rti.is_connected());
    server.wait_until("connected again", |status| status.connected == 2);
    again.disconnect();
    watcher.disconnect();
    server.shutdown();
}

#[test]
fn a_joined_federate_that_closes_is_resigned_by_the_embedded_rti() {
    let embedded = EmbeddedRti::with_tick_period(RtiConfig::default(), Duration::from_millis(5));
    let owner = Connect::to("").connect_with(embedded.ambassador()).unwrap();
    let watcher = Connect::to("").connect_with(embedded.ambassador()).unwrap();
    close_a_joined_federate(&owner, &watcher, "ClosingEmbedded");
    let again = Connect::to("").connect_with(owner.rti.clone()).unwrap();
    assert!(again.rti.is_connected());
    again.disconnect();
    watcher.disconnect();
}

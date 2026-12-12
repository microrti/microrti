//! End-to-end: the actions of the administrator: resign a federate (4.12 on its behalf) and destroy a
//! federation execution (4.6), forced or not; each with its errors and its events.

use crate::common;

use common::admin::{self, Lunch};
use microrti_client::Callback;

fn handle_of(api: &admin::Api, name: &str) -> u64 {
    let federates = api.get("/v1/federations/Lunch/federates").data();
    federates["items"].as_array().unwrap().iter().find(|item| item["name"] == name).unwrap()["handle"]
        .as_u64()
        .unwrap()
}

#[test]
fn a_federate_is_resigned_by_the_administrator() {
    let (rti, api) = admin::start(|_| {});
    let lunch = Lunch::start(&rti);
    let waiter = handle_of(&api, "Waiter");
    let path = format!("/v1/federations/Lunch/federates/{waiter}/resign");

    for (body, status, code) in [
        (None, 400, "bad_request"),
        (Some(r#"{"action": "no_action"}"#), 400, "bad_request"),
        (Some(r#"{"resign_action": "leave"}"#), 400, "invalid_parameter"),
        // The waiter owns the attributes of its soda: no action settles them (4.12).
        (Some(r#"{"resign_action": "no_action"}"#), 409, "conflict"),
    ] {
        let reply = api.send("POST", &path, &[], body);
        assert_eq!((reply.status, reply.error()), (status, code.to_owned()), "{body:?}: {}", reply.text);
    }
    assert_eq!(
        api.send(
            "POST",
            "/v1/federations/Lunch/federates/99/resign",
            &[],
            Some(r#"{"resign_action": "no_action"}"#)
        )
        .error(),
        "federate_not_found"
    );
    assert_eq!(
        api.send(
            "POST",
            "/v1/federations/Nope/federates/1/resign",
            &[],
            Some(r#"{"resign_action": "no_action"}"#)
        )
        .error(),
        "federation_not_found"
    );

    let reply = api.send("POST", &path, &[], Some(r#"{"resign_action": "delete_objects"}"#));
    assert_eq!(reply.data(), serde_json::json!({ "resigned": true }));
    lunch.waiter.wait_for("the notice", |callback| matches!(callback, Callback::FederateResigned { .. }));
    assert!(lunch.waiter.rti.is_connected(), "the federate stays connected");
    let resigned = admin::wait_for_event(&api, "kind=federate_resigned", |_| true);
    assert_eq!(resigned["federate"]["name"], "Waiter");
    assert_eq!(
        resigned["details"],
        serde_json::json!({
            "federate_resigned": { "resign_action": "delete_objects", "by_rti": true, "by_admin": true }
        })
    );
    // The event names what the action acted on, so that the filters of the log find it.
    let action = admin::wait_for_event(&api, "kind=admin_action&federation=Lunch", |event| {
        event["details"]["admin_action"]["action"] == "resign"
    });
    assert_eq!(action["details"]["admin_action"]["target"].as_str().unwrap(), format!("Lunch/{waiter}"));
    assert_eq!(action["federation"], "Lunch");
    assert_eq!(action["host"], "127.0.0.1", "where the administrator calls from");
    assert_eq!(action["federate"], serde_json::json!({ "handle": waiter, "name": "Waiter" }));
    assert_eq!(action["session"], resigned["session"], "the session of the federate");
    assert!(action["session"].as_str().is_some_and(|id| id.len() == 16), "{action}");
    assert_eq!(api.get(&format!("/v1/federations/Lunch/federates/{waiter}")).error(), "federate_not_found");
    assert_eq!(
        api.get("/v1/federations/Lunch/objects?class=Food.Drink").data()["total"],
        0,
        "its objects were deleted"
    );
    // The cook learns that the soda is gone.
    lunch.cook.rti.time_advance_request(microrti_client::LogicalTime::Integer64(1)).unwrap();
    lunch.cook.wait_for("the removal", |callback| matches!(callback, Callback::RemoveObjectInstance { .. }));

    lunch.cook.rti.resign_federation_execution(microrti_client::ResignAction::NoAction).unwrap();
    lunch.waiter.rti.destroy_federation_execution("Lunch").unwrap();
    lunch.cook.disconnect();
    lunch.waiter.disconnect();
    rti.shutdown();
}

#[test]
fn a_federation_execution_is_destroyed_by_the_administrator() {
    let (rti, api) = admin::start(|_| {});
    let lunch = Lunch::start(&rti);
    let (waiter, cook) = (handle_of(&api, "Waiter"), handle_of(&api, "Cook"));

    let refused = api.send("DELETE", "/v1/federations/Lunch", &[], None);
    assert_eq!((refused.status, refused.error()), (409, "federates_currently_joined".to_owned()));
    let message = refused.json()["error"]["message"].as_str().unwrap().to_owned();
    assert!(message.contains("Waiter") && message.contains("Cook"), "{message}");
    let error = refused.json()["error"].clone();
    assert!(error["hint"].as_str().unwrap().contains("force=true"), "{error}");
    assert!(!error["hint"].as_str().unwrap().contains("microrti-cli"), "{error}");
    assert_eq!(error["command"], "microrti-cli federation destroy F --yes --force --resign-action A");
    for (query, code) in [
        ("force=true", "invalid_parameter"),
        ("resign_action=delete_objects", "invalid_parameter"),
        ("force=maybe&resign_action=delete_objects", "invalid_parameter"),
        ("force=true&resign_action=leave", "invalid_parameter"),
    ] {
        assert_eq!(
            api.send("DELETE", &format!("/v1/federations/Lunch?{query}"), &[], None).error(),
            code,
            "{query}"
        );
    }
    assert_eq!(api.send("DELETE", "/v1/federations/Nope", &[], None).error(), "federation_not_found");
    assert_eq!(api.get("/v1/federations").data()["total"], 1, "nothing was destroyed");

    let destroyed =
        api.send("DELETE", "/v1/federations/Lunch?force=true&resign_action=delete_objects", &[], None).data();
    assert_eq!(destroyed["destroyed"], true);
    let mut resigned: Vec<u64> =
        destroyed["resigned"].as_array().unwrap().iter().map(|h| h.as_u64().unwrap()).collect();
    resigned.sort_unstable();
    let mut expected = vec![waiter, cook];
    expected.sort_unstable();
    assert_eq!(resigned, expected);
    assert_eq!(api.get("/v1/federations/Lunch").error(), "federation_not_found");
    assert_eq!(api.get("/v1/federations").data()["total"], 0);
    for federate in [&lunch.waiter, &lunch.cook] {
        federate.wait_for("the notice", |callback| matches!(callback, Callback::FederateResigned { .. }));
        assert!(federate.rti.is_connected());
    }
    let events = api.get("/v1/events?kind=federate_resigned").data();
    assert_eq!(events["total"], 2);
    assert!(
        events["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|event| event["details"]["federate_resigned"]["by_admin"] == true)
    );
    let gone = admin::wait_for_event(&api, "kind=federation_destroyed", |_| true);
    assert_eq!(
        (gone["federation"].as_str(), gone["details"]["federation_destroyed"]["by_admin"].as_bool()),
        (Some("Lunch"), Some(true))
    );
    let action = admin::wait_for_event(&api, "kind=admin_action&federation=Lunch", |event| {
        event["details"]["admin_action"]["action"] == "destroy_federation"
    });
    assert_eq!(action["details"]["admin_action"]["force"], true);
    assert_eq!(action["host"], "127.0.0.1");
    assert_eq!((action["federation"].as_str(), action.get("federate")), (Some("Lunch"), None));
    // The federates can create it again: the name is free.
    lunch
        .waiter
        .rti
        .create_federation_execution(
            "Lunch",
            &microrti_client::FomModule::file(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../fom/RestaurantFOMmodule-2025.xml"
            )),
        )
        .unwrap();
    lunch.waiter.rti.destroy_federation_execution("Lunch").unwrap();
    lunch.cook.disconnect();
    lunch.waiter.disconnect();
    rti.shutdown();
}

/// What a page shows may be gone by the time somebody presses its button, and its name or its handle be the
/// one of another: an action that says what it is for does nothing to that other one.
#[test]
fn an_action_is_for_what_its_caller_saw() {
    let (rti, api) = admin::start(|_| {});
    let lunch = Lunch::start(&rti);
    let (waiter, cook) = (handle_of(&api, "Waiter"), handle_of(&api, "Cook"));
    let created_at = || {
        let federation = api.get("/v1/federations/Lunch").data();
        federation["created_at"].as_str().unwrap().replace(':', "%3A")
    };
    let seen = created_at();
    let resign = |handle: u64, name: &str| {
        let body = serde_json::json!({ "resign_action": "delete_objects", "federate_name": name });
        let path = format!("/v1/federations/Lunch/federates/{handle}/resign");
        api.send("POST", &path, &[], Some(&body.to_string()))
    };
    let trace = |handle: u64, name: &str| {
        let body = serde_json::json!({ "enabled": true, "federate_name": name });
        let path = format!("/v1/federations/Lunch/federates/{handle}/trace");
        api.send("PUT", &path, &[], Some(&body.to_string()))
    };
    let destroy = |created_at: &str| {
        let query = format!("force=true&resign_action=delete_objects&created_at={created_at}");
        api.send("DELETE", &format!("/v1/federations/Lunch?{query}"), &[], None)
    };
    let conflict = |reply: admin::Reply| {
        assert_eq!((reply.status, reply.error()), (409, "conflict".to_owned()), "{}", reply.text);
        assert!(reply.text.contains("nothing is done"), "{}", reply.text);
    };
    // Those that are not there are not found, whatever the name.
    assert_eq!(resign(99, "Waiter").error(), "federate_not_found");
    assert_eq!(trace(99, "Waiter").error(), "federate_not_found");
    let nowhere = api.send("DELETE", &format!("/v1/federations/Nope?created_at={seen}"), &[], None);
    assert_eq!(nowhere.error(), "federation_not_found");
    assert_eq!(trace(waiter, "Waiter").data()["enabled"], true);

    // The same federation execution again, its federates in another order.
    assert_eq!(destroy(&seen).data()["destroyed"], true);
    std::thread::sleep(std::time::Duration::from_millis(5));
    let fom = microrti_client::FomModule::file(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../fom/RestaurantFOMmodule-2025.xml"
    ));
    lunch.waiter.rti.create_federation_execution("Lunch", &fom).unwrap();
    lunch.cook.rti.join_federation_execution_with_name("Cook", "Cook", "Lunch").unwrap();
    lunch.waiter.rti.join_federation_execution_with_name("Waiter", "Waiter", "Lunch").unwrap();
    assert_eq!((handle_of(&api, "Cook"), handle_of(&api, "Waiter")), (waiter, cook));
    let now = created_at();
    assert_ne!(now, seen);

    conflict(resign(waiter, "Waiter"));
    conflict(trace(waiter, "Waiter"));
    conflict(destroy(&seen));
    let traced = api.get(&format!("/v1/federations/Lunch/federates/{waiter}/trace")).data();
    assert_eq!(traced["enabled"], false);
    assert_eq!(api.get("/v1/federations/Lunch/federates").data()["total"], 2, "nobody was resigned");
    let rule = r#"{"config": {"federate_name": "Cook"}}"#;
    assert_eq!(api.send("POST", "/v1/trace-rules", &[], Some(rule)).error(), "invalid_parameter");

    assert_eq!(trace(waiter, "Cook").data()["enabled"], true);
    assert_eq!(resign(waiter, "Cook").data()["resigned"], true);
    assert_eq!(destroy(&now).data()["destroyed"], true);
    lunch.cook.disconnect();
    lunch.waiter.disconnect();
    rti.shutdown();
}

//! The read-only inspection of the engine (module `microrti_engine::inspect`) on federation executions
//! driven through the public API: every view against what the federates did, in the JSON shape a host
//! gives it.

use crate::common;

use common::*;
use microrti_engine::inspect::*;
use serde_json::{Value, json};

const DDM_FOM: &str = include_str!("data/DdmFOM.xml");

const SODA: &str = "Food.Drink.Soda";
const DRINK: &str = "Food.Drink";
const SEATED: &str = "CustomerTransactions.CustomerSeated";
const LEAVES: &str = "CustomerTransactions.CustomerLeaves";

/// A federation execution `F` with the Restaurant FOM: `A` created it on a connection from `host-a` and
/// joined on the same connection, `B` joined on a connection without host.
fn restaurant(kind: TimeKind) -> (TestRti, TestFederate, TestFederate) {
    let rti = TestRti::new();
    let creator = rti.open_from("host-a");
    creator.call_ok(proto::ConnectRequest {});
    creator.call_ok(proto::CreateFederationExecutionWithModulesAndTimeRequest {
        federation_name: "F".to_owned(),
        fom_modules: Some(module_set([restaurant_module()])),
        logical_time_implementation_name: kind.name().to_owned(),
    });
    let a = rti.join_connected(creator, "F", "A");
    let b = rti.join("F", "B");
    (rti, a, b)
}

fn inspect<T>(rti: &TestRti, f: impl FnOnce(&Rti) -> T) -> T {
    rti.with_rti(|rti| f(rti))
}

fn to_json<T: serde::Serialize>(value: &T) -> Value {
    serde_json::to_value(value).expect("every view serializes")
}

fn names<H>(named: &[Named<H>]) -> Vec<&str> {
    named.iter().map(|named| named.name.as_str()).collect()
}

// ---------------------------------------------------------------------------------------------------
// federation executions and modules

#[test]
fn the_federation_view_shows_identity_modules_switches_and_federates() {
    let (rti, a, b) = restaurant(TimeKind::Integer64);
    // A third federate adds the extension module when it joins.
    let c = rti.connect();
    c.call_ok(proto::JoinFederationExecutionWithNameAndModulesRequest {
        federate_name: "C".to_owned(),
        federate_type: "cook".to_owned(),
        federation_name: "F".to_owned(),
        additional_fom_modules: Some(module_set([restaurant_extension_module()])),
    });

    let list = inspect(&rti, Rti::inspect_federations);
    assert_eq!(
        list,
        [FederationSummary {
            name: "F".into(),
            time_representation: "HLAinteger64Time".into(),
            federates: 3
        }]
    );

    let view = inspect(&rti, |rti| rti.inspect_federation("F")).expect("F exists");
    assert_eq!(view.name, "F");
    assert_eq!(view.time_representation, "HLAinteger64Time");
    assert_eq!(view.hla_version, "1516-2025");
    assert_eq!(view.mim, "HLAstandardMIM");

    // The MIM, the module of the creation, the module of C's join, in load order.
    let modules: Vec<(&str, BroughtBy, bool, usize)> = view
        .modules
        .iter()
        .map(|module| (module.designator.as_str(), module.brought_by, module.is_mim, module.bytes))
        .collect();
    let created = BroughtBy { service: ModuleService::Create, federate: Some(a.handle) };
    let joined = BroughtBy { service: ModuleService::Join, federate: Some(FederateHandle(3)) };
    assert_eq!(modules[0].0, "HLAstandardMIM");
    assert_eq!((modules[0].1, modules[0].2), (created, true));
    assert_eq!(modules[1], ("RestaurantFOMmodule.xml", created, false, RESTAURANT_FOM.len()));
    assert_eq!(
        modules[2],
        ("RestaurantExtensionFOMmodule.xml", joined, false, RESTAURANT_EXTENSION_FOM.len())
    );
    assert_eq!(view.modules.iter().map(|module| module.index).collect::<Vec<_>>(), [0, 1, 2]);
    assert!(view.modules[1].contributed && view.modules[2].contributed);

    // The switches of the Restaurant FOM: auto provide only, the default resign directive.
    let switches = FederationSwitchesView {
        auto_provide: true,
        advisories_use_known_class: false,
        delay_subscription_evaluation: false,
        non_regulated_grant: false,
        allow_relaxed_ddm: false,
    };
    assert_eq!(view.switches, switches);
    assert_eq!(view.automatic_resign_action, "cancel_then_delete_then_divest");

    let federates: Vec<(u32, &str, &str, Option<&str>, ConnId)> = view
        .federates
        .iter()
        .map(|f| (f.handle.0, f.name.as_str(), f.federate_type.as_str(), f.host.as_deref(), f.connection))
        .collect();
    assert_eq!(
        federates,
        [
            (1, "A", "test", Some("host-a"), a.id()),
            (2, "B", "test", None, b.id()),
            (3, "C", "cook", None, c.id())
        ]
    );
    assert_eq!((view.sync_points, view.regions), (0, 0));
    assert_eq!(view.objects, 4, "the HLAfederation object and one HLAfederate object per federate");
    assert_eq!(view.save, SaveView { in_progress: None, last: None, next: None });
    assert_eq!(view.restore, RestoreView { in_progress: None });

    let json = to_json(&view);
    assert_eq!(json["federates"][0]["type"], "test");
    assert_eq!(json["federates"][0]["host"], "host-a");
    assert!(json["federates"][1]["host"].is_null());
    assert_eq!(json["modules"][2]["brought_by"], json!({"service": "join", "federate": 3}));
    assert_eq!(json["switches"]["auto_provide"], true);

    assert!(inspect(&rti, |rti| rti.inspect_federation("G")).is_none());
}

#[test]
fn a_module_whose_federate_resigned_has_no_federate() {
    let (rti, a, _b) = restaurant(TimeKind::Float64);
    let c = rti.connect();
    c.call_ok(proto::JoinFederationExecutionWithNameAndModulesRequest {
        federate_name: "C".to_owned(),
        federate_type: "test".to_owned(),
        federation_name: "F".to_owned(),
        additional_fom_modules: Some(module_set([restaurant_extension_module()])),
    });
    c.call_ok(proto::ResignFederationExecutionRequest {
        resign_action: proto::ResignAction::NoAction as i32,
    });
    a.resign(proto::ResignAction::NoAction);
    let view = inspect(&rti, |rti| rti.inspect_federation("F")).expect("F exists");
    assert_eq!(view.modules[1].brought_by, BroughtBy { service: ModuleService::Create, federate: None });
    assert_eq!(view.modules[2].brought_by, BroughtBy { service: ModuleService::Join, federate: None });
    assert_eq!(view.modules.len(), 3, "the FDD keeps the modules of federates that resigned");
}

#[test]
fn the_fdd_its_document_and_the_modules_as_received() {
    let (rti, _a, _b) = restaurant(TimeKind::Float64);
    inspect(&rti, |rti| {
        let fdd = rti.federation_fdd("F").expect("F exists");
        let soda = fdd.object_class_by_name(SODA).expect("the Restaurant FOM is merged");
        assert_eq!(fdd.object_class_name(soda), Some("HLAobjectRoot.Food.Drink.Soda"));
        let document = rti.current_fdd_document("F").expect("F exists");
        assert!(document.starts_with("<?xml"), "{}", &document[..40]);
        assert!(document.contains("<name>Soda</name>") && document.contains("HLAfederation"));
        assert_eq!(rti.fom_module("F", 1).as_deref(), Some(RESTAURANT_FOM));
        assert!(rti.fom_module("F", 0).is_some_and(|mim| !mim.is_empty()), "the standard MIM");
        assert_eq!(rti.fom_module("F", 2), None);
        assert!(rti.federation_fdd("G").is_none() && rti.current_fdd_document("G").is_none());
        assert_eq!(rti.fom_module("G", 0), None);
    });
    // The document is the value of the MOM attribute HLAcurrentFDD: it follows a join that adds modules.
    let before = inspect(&rti, |rti| rti.current_fdd_document("F")).expect("F exists");
    let c = rti.connect();
    c.call_ok(proto::JoinFederationExecutionWithNameAndModulesRequest {
        federate_name: "C".to_owned(),
        federate_type: "test".to_owned(),
        federation_name: "F".to_owned(),
        additional_fom_modules: Some(module_set([restaurant_extension_module()])),
    });
    let after = inspect(&rti, |rti| rti.current_fdd_document("F")).expect("F exists");
    assert!(!before.contains("<name>Organic</name>") && after.contains("<name>Organic</name>"));
    assert_eq!(inspect(&rti, |rti| rti.fom_module("F", 2)).as_deref(), Some(RESTAURANT_EXTENSION_FOM));
}

// ---------------------------------------------------------------------------------------------------
// time management

#[test]
fn time_rows_follow_regulation_requests_and_queues() {
    let (rti, a, b) = restaurant(TimeKind::Integer64);
    a.call_ok(proto::EnableTimeRegulationRequest { lookahead: Some(interval_i64(1)) });
    let _: proto::TimeRegulationEnabled = a.expect();
    b.call_ok(proto::EnableTimeConstrainedRequest {});
    let _: proto::TimeConstrainedEnabled = b.expect();
    let seated = a.publish_interaction(SEATED);
    b.subscribe_interaction(SEATED);

    // A receive-order message waits while B is constrained and granted (8.1.1).
    a.send(seated, &[], "ro");
    let rows = inspect(&rti, |rti| rti.inspect_time("F")).expect("F exists");
    assert_eq!(rows.len(), 2);
    let (ra, rb) = (&rows[0], &rows[1]);
    assert_eq!((ra.handle, ra.name.as_str(), rb.handle, rb.name.as_str()), (a.handle, "A", b.handle, "B"));
    assert!(ra.regulating && !ra.constrained && !rb.regulating && rb.constrained);
    assert_eq!(ra.lookahead, Some(TimeValue::Integer(1)));
    assert_eq!(rb.lookahead, None, "not regulating");
    assert_eq!(ra.galt, None, "no other federate regulates: no bound");
    assert_eq!(rb.galt, Some(TimeValue::Integer(1)), "A at 0 with lookahead 1");
    assert_eq!((ra.state, ra.request), (AdvanceState::Granted, None));
    assert_eq!(rb.queues, QueueLengths { receive_order: 1, timestamp_order: 0 });

    // B asks for 5: it is advancing, the receive-order message leaves, a timestamp-order one at 3 waits.
    b.call_ok(proto::TimeAdvanceRequestRequest { time: Some(time_i64(5)) });
    let _: proto::ReceiveInteraction = b.expect();
    a.call_ok(proto::SendInteractionWithTimeRequest {
        interaction_class: Some(seated.to_proto()),
        parameter_values: Some(proto::ParameterHandleValueMap::default()),
        user_supplied_tag: bytes("tso"),
        time: Some(time_i64(3)),
    });
    b.expect_no_callbacks();
    let rows = inspect(&rti, |rti| rti.inspect_time("F")).expect("F exists");
    let rb = &rows[1];
    assert_eq!(rb.state, AdvanceState::Advancing);
    assert_eq!(rb.request, Some(TimeRequest { kind: TimeRequestKind::Tar, time: TimeValue::Integer(5) }));
    assert_eq!(rb.queues, QueueLengths { receive_order: 0, timestamp_order: 1 });
    assert_eq!(rb.lits, Some(TimeValue::Integer(1)), "the smaller of GALT and the queued message at 3");
    assert_eq!(rb.logical_time, TimeValue::Integer(0));

    // HLAinteger64Time is 64 bits wide: its values are strings of decimal digits, which a reader that
    // holds numbers as doubles (JavaScript) reads exactly beyond 2^53 as well.
    let json = to_json(&rows);
    assert_eq!(json[1]["request"], json!({"kind": "tar", "time": "5"}));
    assert_eq!(json[1]["state"], "advancing");
    assert_eq!(json[1]["queues"], json!({"receive_order": 0, "timestamp_order": 1}));
    assert_eq!(
        (&json[1]["galt"], &json[0]["galt"], &json[1]["logical_time"]),
        (&json!("1"), &Value::Null, &json!("0"))
    );
    assert_eq!(json[0]["lookahead"], json!("1"));
    let beyond = to_json(&TimeValue::Integer(9_007_199_254_740_993));
    assert_eq!(beyond, json!("9007199254740993"));
    assert_eq!(to_json(&TimeValue::Integer(i64::MIN)), json!("-9223372036854775808"));

    // Asynchronous delivery shows as well.
    a.call_ok(proto::EnableAsynchronousDeliveryRequest {});
    let ra = inspect(&rti, |rti| rti.inspect_time("F")).expect("F exists").remove(0);
    assert!(ra.asynchronous_delivery);
    assert!(inspect(&rti, |rti| rti.inspect_time("G")).is_none());
}

#[test]
fn a_next_message_request_shows_its_kind_and_a_grant_ends_it() {
    let (rti, a, b) = restaurant(TimeKind::Integer64);
    a.call_ok(proto::EnableTimeRegulationRequest { lookahead: Some(interval_i64(1)) });
    let _: proto::TimeRegulationEnabled = a.expect();
    b.call_ok(proto::EnableTimeConstrainedRequest {});
    let _: proto::TimeConstrainedEnabled = b.expect();
    // Nothing is queued and A can still send at 1: B cannot be granted 4 yet.
    b.call_ok(proto::NextMessageRequestRequest { time: Some(time_i64(4)) });
    b.expect_no_callbacks();
    let rb = inspect(&rti, |rti| rti.inspect_time("F")).expect("F exists").remove(1);
    assert_eq!(rb.state, AdvanceState::Advancing);
    assert_eq!(rb.request, Some(TimeRequest { kind: TimeRequestKind::Nmr, time: TimeValue::Integer(4) }));
    assert_eq!(to_json(&rb)["request"]["kind"], "nmr");
    // A moves past 4: B is granted 4 and is in the Time Granted state again.
    a.call_ok(proto::TimeAdvanceRequestRequest { time: Some(time_i64(10)) });
    let grant: proto::TimeAdvanceGrant = b.expect();
    assert_eq!(time_of(TimeKind::Integer64, grant.time.as_ref()), LogicalTime::Integer64(4));
    let rb = inspect(&rti, |rti| rti.inspect_time("F")).expect("F exists").remove(1);
    assert_eq!((rb.state, rb.request, rb.logical_time), (AdvanceState::Granted, None, TimeValue::Integer(4)));
}

/// 8.1.6: the bound of a time-constrained federate comes from the other time-regulating ones. The row of
/// one that waits for it names them.
#[test]
fn a_federate_that_waits_names_those_its_bound_comes_from() {
    let (rti, a, b) = restaurant(TimeKind::Integer64);
    let c = rti.join("F", "C");
    let d = rti.join("F", "D");
    let regulate = |federate: &TestFederate, lookahead: i64| {
        federate.call_ok(proto::EnableTimeRegulationRequest { lookahead: Some(interval_i64(lookahead)) });
        let _: proto::TimeRegulationEnabled = federate.expect();
    };
    let constrain = |federate: &TestFederate| {
        federate.call_ok(proto::EnableTimeConstrainedRequest {});
        let _: proto::TimeConstrainedEnabled = federate.expect();
    };
    let advance = |federate: &TestFederate, time: i64| {
        federate.call_ok(proto::TimeAdvanceRequestRequest { time: Some(time_i64(time)) });
    };
    let held = || -> Vec<Vec<FederateHandle>> {
        let rows = inspect(&rti, |rti| rti.inspect_time("F")).expect("F exists");
        rows.into_iter().map(|row| row.held_by).collect()
    };
    const NONE: [FederateHandle; 0] = [];
    // A regulates; B and C regulate and are constrained; D is constrained.
    regulate(&a, 1);
    for federate in [&b, &c] {
        regulate(federate, 1);
        constrain(federate);
    }
    constrain(&d);
    assert_eq!(held(), [NONE, NONE, NONE, NONE], "nobody asks for anything");

    // All can still send at 1: D waits for the three of them, not for itself.
    advance(&d, 5);
    assert_eq!(held()[3], [a.handle, b.handle, c.handle]);
    // B asks to advance to 3, and can send from 4 on: those that are left hold it, and D.
    advance(&b, 3);
    assert_eq!(held(), [vec![], vec![a.handle, c.handle], vec![], vec![a.handle, c.handle]]);
    // C as well: A alone holds everybody.
    advance(&c, 3);
    assert_eq!(held(), [vec![], vec![a.handle], vec![a.handle], vec![a.handle]]);
    // What one federate shows is what the list shows, and what the JSON of a host shows.
    let row = inspect(&rti, |rti| rti.inspect_federate("F", d.handle)).expect("D is joined").time;
    assert_eq!(row.held_by, [a.handle]);
    assert_eq!(to_json(&row)["held_by"], json!([a.handle.value()]));

    // A goes far: B and C are granted 3, and may send from 4 on. D still waits for 5, for both.
    advance(&a, 100);
    let _: proto::TimeAdvanceGrant = b.expect();
    let _: proto::TimeAdvanceGrant = c.expect();
    assert_eq!(held(), [vec![], vec![], vec![], vec![b.handle, c.handle]]);

    // B waits for the next message, up to 50: what it may send follows what C sends (8.10). It relays the
    // bound of C to D, but C alone keeps D waiting, and keeps B.
    b.call_ok(proto::NextMessageRequestRequest { time: Some(time_i64(50)) });
    assert_eq!(held(), [vec![], vec![c.handle], vec![], vec![c.handle]]);
    // C goes too: B waits for no message below 50 any more.
    advance(&c, 60);
    let _: proto::TimeAdvanceGrant = d.expect();
    assert_eq!(held()[3], NONE, "granted");
    assert_eq!(held()[2], [b.handle], "C asked for 60, B may still send at 51");

    // A federate that is not constrained is granted at once, and never waits.
    assert_eq!(held()[0], NONE);
}

/// What holds a federate back may be no federate: no other one regulates and the Non-Regulated Grant
/// switch is off (8.1.6), or a federation save (4.19).
#[test]
fn a_federate_that_waits_for_no_federate_names_none() {
    let (rti, a, b) = restaurant(TimeKind::Integer64);
    b.call_ok(proto::EnableTimeConstrainedRequest {});
    let _: proto::TimeConstrainedEnabled = b.expect();
    let row = |federate: &TestFederate| {
        inspect(&rti, |rti| rti.inspect_federate("F", federate.handle)).expect("joined").time
    };
    let switches = inspect(&rti, |rti| rti.inspect_federation("F")).expect("F exists").switches;
    assert!(!switches.non_regulated_grant, "as the Restaurant FOM has it");
    b.call_ok(proto::TimeAdvanceRequestRequest { time: Some(time_i64(5)) });
    assert_eq!((row(&b).state, row(&b).held_by), (AdvanceState::Advancing, vec![]));
    a.call_ok(proto::EnableTimeRegulationRequest { lookahead: Some(interval_i64(10)) });
    let _: proto::TimeRegulationEnabled = a.expect();
    let _: proto::TimeAdvanceGrant = b.expect();

    // A save at 20, before which B, constrained, has to be granted or to ask for more. It asks for 30,
    // which A lets it reach: it is the save that holds it.
    let label = "at-twenty".to_owned();
    a.call_ok(proto::RequestFederationSaveWithTimeRequest { label, time: Some(time_i64(20)) });
    b.call_ok(proto::TimeAdvanceRequestRequest { time: Some(time_i64(30)) });
    assert_eq!(row(&b).held_by, [a.handle], "A may still send at 10");
    a.call_ok(proto::TimeAdvanceRequestRequest { time: Some(time_i64(50)) });
    let _: proto::InitiateFederateSaveWithTime = b.expect();
    assert_eq!(row(&b).held_by, vec![]);
}

#[test]
fn a_bound_at_the_final_time_is_no_bound() {
    let (rti, _a, b) = restaurant(TimeKind::Integer64);
    b.call_ok(proto::EnableTimeRegulationRequest { lookahead: Some(interval_i64(1)) });
    let _: proto::TimeRegulationEnabled = b.expect();
    // B is not constrained: it is granted at once, and can send nothing before the final time.
    b.call_ok(proto::TimeAdvanceRequestRequest { time: Some(time_i64(i64::MAX - 1)) });
    let _: proto::TimeAdvanceGrant = b.expect();
    let rows = inspect(&rti, |rti| rti.inspect_time("F")).expect("F exists");
    assert_eq!(rows[1].logical_time, TimeValue::Integer(i64::MAX - 1));
    assert_eq!((rows[0].galt, rows[0].lits), (None, None), "GALT of A would be the final time");
    // One step back, the bound is a time again.
    let (rti, _a, b) = restaurant(TimeKind::Integer64);
    b.call_ok(proto::EnableTimeRegulationRequest { lookahead: Some(interval_i64(1)) });
    let _: proto::TimeRegulationEnabled = b.expect();
    b.call_ok(proto::TimeAdvanceRequestRequest { time: Some(time_i64(i64::MAX - 2)) });
    let _: proto::TimeAdvanceGrant = b.expect();
    let rows = inspect(&rti, |rti| rti.inspect_time("F")).expect("F exists");
    assert_eq!(rows[0].galt, Some(TimeValue::Integer(i64::MAX - 1)));
}

#[test]
fn float_times_are_json_floats() {
    let (rti, a, _b) = restaurant(TimeKind::Float64);
    a.call_ok(proto::EnableTimeRegulationRequest { lookahead: Some(interval_f64(0.5)) });
    let _: proto::TimeRegulationEnabled = a.expect();
    let rows = inspect(&rti, |rti| rti.inspect_time("F")).expect("F exists");
    assert_eq!(rows[0].logical_time, TimeValue::Float(0.0));
    assert_eq!(rows[0].lookahead, Some(TimeValue::Float(0.5)));
    assert_eq!(rows[1].galt, Some(TimeValue::Float(0.5)));
    let json = to_json(&rows);
    assert!(json[0]["logical_time"].is_f64() && !json[0]["logical_time"].is_i64());
    assert_eq!(json[0]["lookahead"], json!(0.5));
    assert_eq!(json[1]["galt"], json!(0.5));
}

#[test]
fn a_save_with_timestamp_that_waits_for_its_federates_is_requested() {
    let (rti, a, b) = restaurant(TimeKind::Integer64);
    a.call_ok(proto::EnableTimeRegulationRequest { lookahead: Some(interval_i64(1)) });
    let _: proto::TimeRegulationEnabled = a.expect();
    b.call_ok(proto::EnableTimeConstrainedRequest {});
    let _: proto::TimeConstrainedEnabled = b.expect();
    // B is constrained and granted: nobody can be instructed before B advances to the save time (4.19).
    a.call_ok(proto::RequestFederationSaveWithTimeRequest {
        label: "at-ten".into(),
        time: Some(time_i64(10)),
    });
    let save = inspect(&rti, |rti| rti.inspect_federation("F")).expect("F exists").save;
    let requested = SaveInProgress {
        label: "at-ten".into(),
        time: Some(TimeValue::Integer(10)),
        state: ProgressState::Requested,
        instructed: 0,
        unfinished: vec![a.handle, b.handle],
        failure: None,
    };
    assert_eq!(save.in_progress, Some(requested));
    assert_eq!(
        save.next,
        Some(SaveRecordView { label: "at-ten".into(), time: Some(TimeValue::Integer(10)) })
    );
    let json = to_json(&save);
    assert_eq!(json["in_progress"]["state"], "requested");
    assert_eq!(json["in_progress"]["time"], json!("10"));
    let federate = inspect(&rti, |rti| rti.inspect_federate("F", b.handle)).expect("B is joined");
    assert_eq!(
        (federate.federate_state, federate.save_state.as_str()),
        (FederateStateView::Active, "no_save_in_progress")
    );
}

// ---------------------------------------------------------------------------------------------------
// save and restore

#[test]
fn save_and_restore_states_follow_the_services() {
    let (rti, a, b) = restaurant(TimeKind::Float64);
    a.call_ok(proto::RequestFederationSaveRequest { label: "snap".into() });
    let _: proto::InitiateFederateSave = a.expect();
    let _: proto::InitiateFederateSave = b.expect();
    let view = |rti: &TestRti| inspect(rti, |rti| rti.inspect_federation("F")).expect("F exists");
    let state = |rti: &TestRti, who: &TestFederate| {
        let federate = inspect(rti, |rti| rti.inspect_federate("F", who.handle)).expect("joined");
        (federate.federate_state, federate.save_state, federate.restore_state)
    };
    let in_progress = view(&rti).save.in_progress.expect("a save is in progress");
    assert_eq!(
        (in_progress.label.as_str(), in_progress.state, in_progress.instructed),
        ("snap", ProgressState::InProgress, 2)
    );
    assert_eq!((in_progress.time, in_progress.failure), (None, None));
    assert_eq!(
        state(&rti, &a),
        (
            FederateStateView::SaveInProgress,
            "federate_instructed_to_save".into(),
            "no_restore_in_progress".into()
        )
    );
    a.call_ok(proto::FederateSaveBegunRequest {});
    assert_eq!(state(&rti, &a).1, "federate_saving");
    assert_eq!(in_progress.unfinished, [a.handle, b.handle]);
    a.call_ok(proto::FederateSaveCompleteRequest {});
    assert_eq!(state(&rti, &a).1, "federate_waiting_for_federation_to_save");
    assert_eq!(view(&rti).save.in_progress.expect("B saves").unfinished, [b.handle]);
    b.call_ok(proto::FederateSaveBegunRequest {});
    b.call_ok(proto::FederateSaveCompleteRequest {});
    let _: proto::FederationSaved = a.expect();
    let _: proto::FederationSaved = b.expect();
    let save = view(&rti).save;
    assert_eq!(save.in_progress, None);
    assert_eq!(save.next, None);
    assert_eq!(save.last, Some(SaveRecordView { label: "snap".into(), time: None }));
    assert_eq!(
        state(&rti, &a),
        (FederateStateView::Active, "no_save_in_progress".into(), "no_restore_in_progress".into())
    );

    // A save that fails is failing until the last instructed federate has reported.
    a.call_ok(proto::RequestFederationSaveRequest { label: "two".into() });
    a.callbacks();
    b.callbacks();
    b.call_ok(proto::FederateSaveBegunRequest {});
    b.call_ok(proto::FederateSaveNotCompleteRequest {});
    let failing = view(&rti).save.in_progress.expect("A has not reported yet");
    assert_eq!(failing.state, ProgressState::Failing);
    assert_eq!(failing.failure.as_deref(), Some("federate_reported_failure_during_save"));
    assert_eq!(failing.unfinished, [a.handle]);
    assert_eq!(to_json(&failing)["failure"], "federate_reported_failure_during_save");
    a.call_ok(proto::FederateSaveBegunRequest {});
    a.call_ok(proto::FederateSaveCompleteRequest {});
    let _: proto::FederationNotSaved = a.expect();
    let _: proto::FederationNotSaved = b.expect();
    let save = view(&rti).save;
    assert_eq!((save.in_progress, save.last.map(|last| last.label)), (None, Some("snap".into())));

    // Restoring the first save.
    a.call_ok(proto::RequestFederationRestoreRequest { label: "snap".into() });
    a.callbacks();
    b.callbacks();
    let restore = view(&rti).restore.in_progress.expect("a restore is under way");
    assert_eq!(
        restore,
        RestoreInProgress {
            label: "snap".into(),
            state: ProgressState::InProgress,
            unfinished: vec![a.handle, b.handle],
            failure: None
        }
    );
    assert_eq!(
        state(&rti, &b),
        (FederateStateView::RestoreInProgress, "no_save_in_progress".into(), "federate_restoring".into())
    );
    a.call_ok(proto::FederateRestoreCompleteRequest {});
    assert_eq!(state(&rti, &a).2, "federate_waiting_for_federation_to_restore");
    assert_eq!(view(&rti).restore.in_progress.expect("B restores").unfinished, [b.handle]);
    b.call_ok(proto::FederateRestoreCompleteRequest {});
    let _: proto::FederationRestored = a.expect();
    assert_eq!(view(&rti).restore.in_progress, None);
    assert_eq!(
        state(&rti, &b),
        (FederateStateView::Active, "no_save_in_progress".into(), "no_restore_in_progress".into())
    );
}

// ---------------------------------------------------------------------------------------------------
// synchronization points

#[test]
fn synchronization_points_show_their_set_and_who_achieved_them() {
    let (rti, a, b) = restaurant(TimeKind::Float64);
    a.call_ok(proto::RegisterFederationSynchronizationPointRequest {
        synchronization_point_label: "ReadyToRun".into(),
        user_supplied_tag: bytes("go"),
    });
    b.call_ok(proto::RegisterFederationSynchronizationPointWithSetRequest {
        synchronization_point_label: "Pair".into(),
        user_supplied_tag: Bytes::new(),
        synchronization_set: Some(federates([1, 2])),
    });
    a.callbacks();
    b.callbacks();
    a.call_ok(proto::SynchronizationPointAchievedRequest {
        synchronization_point_label: "ReadyToRun".into(),
        successfully: true,
    });
    b.call_ok(proto::SynchronizationPointAchievedRequest {
        synchronization_point_label: "Pair".into(),
        successfully: false,
    });

    let points = inspect(&rti, |rti| rti.inspect_sync_points("F")).expect("F exists");
    let (one, two) = (FederateHandle(1), FederateHandle(2));
    assert_eq!(
        points,
        [
            SyncPointView {
                label: "Pair".into(),
                tag: Bytes::new(),
                registered_by: two,
                scope: SyncScope::Federates,
                members: vec![one, two],
                achieved: vec![two],
                unsuccessful: vec![two],
                pending: vec![one],
                state: SyncState::Announced,
            },
            SyncPointView {
                label: "ReadyToRun".into(),
                tag: bytes("go"),
                registered_by: one,
                scope: SyncScope::Federation,
                members: vec![one, two],
                achieved: vec![one],
                unsuccessful: vec![],
                pending: vec![two],
                state: SyncState::Announced,
            },
        ]
    );
    let json = to_json(&points);
    assert_eq!(json[1]["tag"], "676f");
    assert_eq!(json[0]["tag"], "");
    assert_eq!(json[1]["scope"], "federation");
    assert_eq!(json[0]["state"], "announced");

    let of_a = inspect(&rti, |rti| rti.inspect_federate("F", a.handle)).expect("joined").sync_points;
    assert_eq!(
        of_a,
        [
            FederateSyncPoint { label: "Pair".into(), status: SyncPointStatus::MovingToSyncPoint },
            FederateSyncPoint {
                label: "ReadyToRun".into(),
                status: SyncPointStatus::WaitingForRestOfFederation
            },
        ]
    );
    assert_eq!(inspect(&rti, |rti| rti.inspect_federation("F")).expect("F").sync_points, 2);

    // Once every member achieved a point it is synchronized and freed (4.18).
    a.call_ok(proto::SynchronizationPointAchievedRequest {
        synchronization_point_label: "Pair".into(),
        successfully: true,
    });
    b.call_ok(proto::SynchronizationPointAchievedRequest {
        synchronization_point_label: "ReadyToRun".into(),
        successfully: true,
    });
    assert_eq!(a.take::<proto::FederationSynchronized>().len(), 2);
    assert_eq!(inspect(&rti, |rti| rti.inspect_sync_points("F")), Some(vec![]));
    assert!(inspect(&rti, |rti| rti.inspect_sync_points("G")).is_none());
}

// ---------------------------------------------------------------------------------------------------
// objects

#[test]
fn objects_show_their_class_registrant_attributes_and_who_knows_them() {
    let (rti, a, b) = restaurant(TimeKind::Float64);
    let soda_class = a.publish(SODA, &["NumberCups", "Flavor"]);
    let soda = a.register_named(SODA, "soda-1");
    b.subscribe(DRINK, &["NumberCups"]);
    let _: proto::DiscoverObjectInstance = b.expect();

    let objects = inspect(&rti, |rti| rti.inspect_objects("F")).expect("F exists");
    assert_eq!(objects.len(), 4, "the soda and the three MOM objects");
    assert_eq!(objects[0].handle, soda);
    assert_eq!(objects[0].name, "soda-1");
    assert_eq!(objects[0].class, Named { handle: soda_class, name: "HLAobjectRoot.Food.Drink.Soda".into() });
    assert_eq!(objects[0].registered_by, Registrant::Federate { handle: a.handle, name: Some("A".into()) });
    assert!(objects[1..].iter().all(|object| object.registered_by == Registrant::Rti));
    let json = to_json(&objects);
    assert_eq!(json[0]["registered_by"], json!({"handle": 1, "name": "A"}));
    assert_eq!(json[1]["registered_by"], "rti");
    assert_eq!(json[0]["class"]["name"], "HLAobjectRoot.Food.Drink.Soda");

    // Ownership in progress: A divests Flavor by negotiation, B tries to acquire NumberCups.
    let flavor = a.attribute(soda_class, "Flavor");
    let cups = a.attribute(soda_class, "NumberCups");
    a.call_ok(proto::NegotiatedAttributeOwnershipDivestitureRequest {
        object_instance: Some(soda.to_proto()),
        attributes: Some(convert::encode_handle_set([flavor])),
        user_supplied_tag: Bytes::new(),
    });
    b.publish(DRINK, &["NumberCups"]);
    b.call_ok(proto::AttributeOwnershipAcquisitionRequest {
        object_instance: Some(soda.to_proto()),
        desired_attributes: Some(convert::encode_handle_set([cups])),
        user_supplied_tag: Bytes::new(),
    });
    let _: proto::RequestAttributeOwnershipRelease = a.expect();

    let view = inspect(&rti, |rti| rti.inspect_object("F", soda)).expect("the soda exists");
    assert_eq!(view.summary, objects[0]);
    // Name, owner, ownership, acquirers, transportation, order.
    type Row<'a> = (&'a str, Option<FederateHandle>, OwnershipView, Vec<FederateHandle>, &'a str, &'a str);
    let attributes: Vec<Row<'_>> = view
        .attributes
        .iter()
        .map(|attribute| {
            (
                attribute.name.as_str(),
                attribute.owner,
                attribute.ownership,
                attribute.acquirers.clone(),
                attribute.transportation.as_str(),
                attribute.order.as_str(),
            )
        })
        .collect();
    let owner = Some(a.handle);
    assert_eq!(
        attributes,
        [
            ("HLAprivilegeToDeleteObject", owner, OwnershipView::Owned, vec![], "HLAreliable", "TimeStamp"),
            ("NumberCups", owner, OwnershipView::Acquiring, vec![b.handle], "HLAreliable", "TimeStamp"),
            ("Flavor", owner, OwnershipView::Divesting, vec![], "HLAreliable", "TimeStamp"),
        ]
    );
    let drink_class = b.object_class(DRINK);
    assert_eq!(
        view.known_by,
        [
            KnownBy {
                federate: a.handle,
                known_class: Named { handle: soda_class, name: "HLAobjectRoot.Food.Drink.Soda".into() }
            },
            KnownBy {
                federate: b.handle,
                known_class: Named { handle: drink_class, name: "HLAobjectRoot.Food.Drink".into() }
            },
        ]
    );
    let json = to_json(&view);
    // 64-bit handles are strings of decimal digits, so that a reader with doubles reads them exactly.
    assert_eq!(json["handle"], "1", "the summary is flattened into the record");
    assert_eq!(json["attributes"][2]["ownership"], "divesting");
    assert_eq!(json["attributes"][1]["acquirers"], json!([2]));

    // A MOM object: its predefined attributes are owned by the RTI.
    let federation_object = objects
        .iter()
        .find(|object| object.class.name == "HLAobjectRoot.HLAmanager.HLAfederation")
        .expect("the HLAfederation object");
    let mom = inspect(&rti, |rti| rti.inspect_object("F", federation_object.handle)).expect("exists");
    let name =
        mom.attributes.iter().find(|attribute| attribute.name == "HLAfederationName").expect("predefined");
    assert_eq!((name.owner, name.ownership), (None, OwnershipView::OwnedByRti));
    assert_eq!(to_json(&mom)["registered_by"], "rti");
    // MOM handles start at 2^63, past what a double holds exactly: the string keeps every digit.
    assert_eq!(federation_object.handle, ObjectInstanceHandle(1 << 63));
    assert_eq!(to_json(&mom)["handle"], "9223372036854775808");

    // The known objects of each federate.
    let known_by_a = inspect(&rti, |rti| rti.inspect_known_objects("F", a.handle)).expect("joined");
    assert_eq!(known_by_a.len(), 1);
    assert_eq!(
        names(&known_by_a[0].owned_attributes),
        ["HLAprivilegeToDeleteObject", "NumberCups", "Flavor"]
    );
    let known_by_b = inspect(&rti, |rti| rti.inspect_known_objects("F", b.handle)).expect("joined");
    assert_eq!(known_by_b.len(), 1);
    assert_eq!((known_by_b[0].handle, known_by_b[0].name.as_str()), (soda, "soda-1"));
    assert_eq!(to_json(&known_by_b[0])["handle"], soda.value().to_string());
    assert_eq!(known_by_b[0].registered_class.handle, soda_class);
    assert_eq!(known_by_b[0].known_class.handle, drink_class);
    assert!(known_by_b[0].owned_attributes.is_empty());

    // Look-ups.
    inspect(&rti, |rti| {
        assert_eq!(
            rti.object_class_of("F", soda),
            Some((soda_class, "HLAobjectRoot.Food.Drink.Soda".into()))
        );
        assert_eq!(rti.object_class_of("F", ObjectInstanceHandle(999)), None);
        assert_eq!(rti.object_class_of("G", soda), None);
        assert!(rti.inspect_object("F", ObjectInstanceHandle(999)).is_none());
        assert!(rti.inspect_object("G", soda).is_none());
        assert!(rti.inspect_objects("G").is_none());
        assert!(rti.inspect_known_objects("F", FederateHandle(9)).is_none());
    });
}

#[test]
fn names_are_looked_up_in_the_fdd_of_the_federation_execution() {
    let (rti, a, _b) = restaurant(TimeKind::Float64);
    let soda = a.object_class(SODA);
    let flavor = a.attribute(soda, "Flavor");
    let served = a.interaction_class("CustomerTransactions.FoodServed.MainCourseServed");
    let timely = a.parameter(served, "TimelinessOk");
    inspect(&rti, |rti| {
        assert_eq!(rti.object_class_name("F", soda), Some("HLAobjectRoot.Food.Drink.Soda"));
        assert_eq!(rti.attribute_name("F", flavor), Some("Flavor"));
        assert_eq!(
            rti.interaction_class_name("F", served),
            Some("HLAinteractionRoot.CustomerTransactions.FoodServed.MainCourseServed")
        );
        assert_eq!(rti.parameter_name("F", timely), Some("TimelinessOk"));
        assert_eq!(rti.object_class_name("F", ObjectClassHandle(9999)), None);
        assert_eq!(rti.attribute_name("F", AttributeHandle(9999)), None);
        assert_eq!(rti.interaction_class_name("F", InteractionClassHandle(9999)), None);
        assert_eq!(rti.parameter_name("F", ParameterHandle(9999)), None);
        assert_eq!(rti.attribute_name("G", flavor), None);
    });
}

// ---------------------------------------------------------------------------------------------------
// federates

#[test]
fn federates_show_identity_counters_switches_and_states() {
    let (rti, a, b) = restaurant(TimeKind::Float64);
    a.call_ok(proto::EnableTimeRegulationRequest { lookahead: Some(interval_f64(1.0)) });
    let _: proto::TimeRegulationEnabled = a.expect();

    // Objects: A registers and updates twice, B discovers and reflects twice.
    let soda_class = a.publish(SODA, &["NumberCups"]);
    b.subscribe(DRINK, &["NumberCups"]);
    let soda = a.register(SODA);
    let _: proto::DiscoverObjectInstance = b.expect();
    let cups = a.attribute(soda_class, "NumberCups");
    a.update(soda, &[(cups, "1")], "first");
    a.update(soda, &[(cups, "2")], "second");
    assert_eq!(b.take::<proto::ReflectAttributeValues>().len(), 2);
    // Interactions: A sends one, B receives it.
    let seated = a.publish_interaction(SEATED);
    b.subscribe_interaction(SEATED);
    a.send(seated, &[], "hello");
    let _: proto::ReceiveInteraction = b.expect();
    // Switches.
    a.call_ok(proto::SetAttributeScopeAdvisorySwitchRequest { value: true });
    a.call_ok(proto::SetAutomaticResignDirectiveRequest { value: proto::ResignAction::NoAction as i32 });

    let view = inspect(&rti, |rti| rti.inspect_federate("F", a.handle)).expect("A is joined");
    assert_eq!(view.identity.handle, a.handle);
    assert_eq!((view.identity.name.as_str(), view.identity.federate_type.as_str()), ("A", "test"));
    assert_eq!((view.identity.host.as_deref(), view.identity.connection), (Some("host-a"), a.id()));
    assert_eq!(view.modules, ["RestaurantFOMmodule.xml"]);
    let counters = FederateCounters {
        updates_sent: 2,
        interactions_sent: 1,
        objects_registered: 1,
        objects_updated: 1,
        objects_deletable: 1,
        ..FederateCounters::default()
    };
    assert_eq!(view.counters, counters);
    assert!(view.time.regulating && view.time.lookahead == Some(TimeValue::Float(1.0)));
    let switches = FederateSwitchesView {
        object_class_relevance_advisory: true,
        attribute_relevance_advisory: true,
        attribute_scope_advisory: true,
        interaction_relevance_advisory: true,
        convey_region_designator_sets: false,
        service_reporting: false,
        exception_reporting: false,
        send_service_reports_to_file: false,
        automatic_resign_action: "no_action".into(),
        asynchronous_delivery: false,
    };
    assert_eq!(view.switches, switches);
    assert_eq!(view.federate_state, FederateStateView::Active);
    assert_eq!(
        (view.save_state.as_str(), view.restore_state.as_str()),
        ("no_save_in_progress", "no_restore_in_progress")
    );
    assert!(view.sync_points.is_empty());

    let json = to_json(&view);
    assert_eq!(json["type"], "test");
    assert_eq!(json["counters"]["updates_sent"], 2);
    assert_eq!(json["switches"]["automatic_resign_action"], "no_action");
    assert_eq!(json["federate_state"], "active");

    // B: received, reflected, discovered; and, once A deletes the soda, removed.
    a.delete(soda, "gone");
    let _: proto::RemoveObjectInstance = b.expect();
    let counters_of = |who: &TestFederate| {
        inspect(&rti, |rti| rti.inspect_federate("F", who.handle)).expect("joined").counters
    };
    let of_b = FederateCounters {
        reflections_received: 2,
        interactions_received: 1,
        objects_discovered: 1,
        objects_reflected: 1,
        objects_removed: 1,
        ..FederateCounters::default()
    };
    assert_eq!(counters_of(&b), of_b);
    let of_a = counters_of(&a);
    assert_eq!((of_a.objects_deleted, of_a.objects_deletable), (1, 0));

    // The list.
    let list = inspect(&rti, |rti| rti.inspect_federates("F")).expect("F exists");
    let rows: Vec<(u32, &str, bool, bool)> = list
        .iter()
        .map(|f| (f.identity.handle.0, f.identity.name.as_str(), f.regulating, f.constrained))
        .collect();
    assert_eq!(rows, [(1, "A", true, false), (2, "B", false, false)]);
    assert_eq!(to_json(&list)[1]["name"], "B");

    // Look-ups by connection.
    inspect(&rti, |rti| {
        let found = rti.federate_of(b.id()).expect("B is joined on its connection");
        assert_eq!(found, FederateRef { federation: "F".into(), handle: b.handle, name: "B".into() });
        assert!(rti.inspect_federate("F", FederateHandle(9)).is_none());
        assert!(rti.inspect_federate("G", a.handle).is_none());
        assert!(rti.inspect_federates("G").is_none());
        assert!(rti.federate_of(9999).is_none());
    });
    let unjoined = rti.connect();
    assert!(inspect(&rti, |rti| rti.federate_of(unjoined.id())).is_none());
}

// ---------------------------------------------------------------------------------------------------
// declarations

#[test]
fn declarations_show_publications_subscriptions_and_their_scope() {
    let (rti, a, _b) = restaurant(TimeKind::Float64);
    let soda = a.publish(SODA, &["Flavor"]);
    let drink = a.object_class(DRINK);
    a.call_ok(proto::SubscribeObjectClassAttributesPassivelyWithRateRequest {
        object_class: Some(drink.to_proto()),
        attributes: Some(a.attribute_set(drink, &["NumberCups"])),
        update_rate_designator: "Low".into(),
    });
    let flavor = a.attribute(soda, "Flavor");
    let best_effort = handle_of::<TransportationTypeHandle>(
        a.call_ok(proto::GetTransportationTypeHandleRequest {
            transportation_type_name: "HLAbestEffort".into(),
        })
        .result
        .as_ref(),
    );
    a.call_ok(proto::ChangeDefaultAttributeTransportationTypeRequest {
        object_class: Some(soda.to_proto()),
        attributes: Some(convert::encode_handle_set([flavor])),
        transportation_type: Some(best_effort.to_proto()),
    });
    a.call_ok(proto::ChangeDefaultAttributeOrderTypeRequest {
        the_object_class: Some(soda.to_proto()),
        attributes: Some(convert::encode_handle_set([flavor])),
        order_type: proto::OrderType::Receive as i32,
    });
    let seated = a.publish_interaction(SEATED);
    a.call_ok(proto::ChangeInteractionOrderTypeRequest {
        interaction_class: Some(seated.to_proto()),
        order_type: proto::OrderType::Receive as i32,
    });
    let leaves = a.interaction_class(LEAVES);
    a.call_ok(proto::SubscribeInteractionClassPassivelyRequest {
        interaction_class: Some(leaves.to_proto()),
    });
    // Directed interactions: published and subscribed universally at Employee.Server.
    let server = a.object_class("Employee.Server");
    let take_order = a.interaction_class("ServerAction.TakeOrder");
    a.call_ok(proto::PublishObjectClassDirectedInteractionsRequest {
        object_class: Some(server.to_proto()),
        interaction_classes: Some(convert::encode_handle_set([take_order])),
    });
    a.call_ok(proto::SubscribeObjectClassDirectedInteractionsUniversallyRequest {
        object_class: Some(server.to_proto()),
        interaction_classes: Some(convert::encode_handle_set([take_order])),
    });
    // A MOM class.
    a.subscribe("HLAmanager.HLAfederate", &["HLAfederateName"]);
    a.callbacks();

    let user =
        inspect(&rti, |rti| rti.inspect_declarations("F", a.handle, DeclarationScope::User)).expect("A");
    // Class, attribute, published, subscribed, order, transportation, update rate.
    type Row<'a> = (&'a str, &'a str, bool, Option<SubscriptionMode>, &'a str, &'a str, Option<&'a str>);
    let rows: Vec<Row<'_>> = user
        .object_classes
        .iter()
        .map(|row| {
            (
                row.class.name.as_str(),
                row.attribute.name.as_str(),
                row.published,
                row.subscribed,
                row.order.as_str(),
                row.transportation.as_str(),
                row.update_rate.as_deref(),
            )
        })
        .collect();
    assert_eq!(
        rows,
        [
            (
                "HLAobjectRoot.Food.Drink",
                "NumberCups",
                false,
                Some(SubscriptionMode::Passive),
                "TimeStamp",
                "HLAreliable",
                Some("Low")
            ),
            // The privilege to delete is published implicitly with the class (5.1.2 f).
            (
                "HLAobjectRoot.Food.Drink.Soda",
                "HLAprivilegeToDeleteObject",
                true,
                None,
                "TimeStamp",
                "HLAreliable",
                None
            ),
            ("HLAobjectRoot.Food.Drink.Soda", "Flavor", true, None, "Receive", "HLAbestEffort", None),
        ]
    );
    assert!(user.object_classes.iter().all(|row| !row.subscribed_with_regions));
    let interactions: Vec<(&str, bool, Option<SubscriptionMode>, &str)> = user
        .interaction_classes
        .iter()
        .map(|row| (row.class.name.as_str(), row.published, row.subscribed, row.order.as_str()))
        .collect();
    assert_eq!(
        interactions,
        [
            ("HLAinteractionRoot.CustomerTransactions.CustomerSeated", true, None, "Receive"),
            (
                "HLAinteractionRoot.CustomerTransactions.CustomerLeaves",
                false,
                Some(SubscriptionMode::Passive),
                "TimeStamp"
            ),
        ]
    );
    assert_eq!(
        user.directed_interactions,
        [DirectedDeclaration {
            object_class: Named { handle: server, name: "HLAobjectRoot.Employee.Server".into() },
            interaction_class: Named {
                handle: take_order,
                name: "HLAinteractionRoot.ServerAction.TakeOrder".into()
            },
            published: true,
            subscribed: Some(DirectedSubscriptionMode::Universal),
        }]
    );

    let mom = inspect(&rti, |rti| rti.inspect_declarations("F", a.handle, DeclarationScope::Mom)).expect("A");
    let mom_rows: Vec<(&str, &str)> =
        mom.object_classes.iter().map(|row| (row.class.name.as_str(), row.attribute.name.as_str())).collect();
    assert_eq!(mom_rows, [("HLAobjectRoot.HLAmanager.HLAfederate", "HLAfederateName")]);
    assert!(mom.interaction_classes.is_empty() && mom.directed_interactions.is_empty());
    let all = inspect(&rti, |rti| rti.inspect_declarations("F", a.handle, DeclarationScope::All)).expect("A");
    assert_eq!(all.object_classes.len(), 4);
    assert_eq!(all.interaction_classes.len(), 2);

    let json = to_json(&user);
    assert_eq!(json["object_classes"][0]["subscribed"], "passive");
    assert_eq!(json["object_classes"][0]["update_rate"], "Low");
    assert!(json["object_classes"][1]["subscribed"].is_null());
    assert_eq!(json["directed_interactions"][0]["subscribed"], "universal");
    assert_eq!(DeclarationScope::from_name("mom"), Some(DeclarationScope::Mom));
    assert_eq!(DeclarationScope::from_name("MOM"), None);
    assert!(
        inspect(&rti, |rti| rti.inspect_declarations("F", FederateHandle(9), DeclarationScope::All))
            .is_none()
    );
}

// ---------------------------------------------------------------------------------------------------
// data distribution management

fn dimension_handle(f: &TestFederate, name: &str) -> DimensionHandle {
    handle_of(f.call_ok(proto::GetDimensionHandleRequest { dimension_name: name.to_owned() }).result.as_ref())
}

fn create_region(f: &TestFederate, dimensions: &[&str]) -> RegionHandle {
    let set = convert::encode_handle_set(dimensions.iter().map(|name| dimension_handle(f, name)));
    handle_of(f.call_ok(proto::CreateRegionRequest { dimensions: Some(set) }).result.as_ref())
}

fn set_bounds(f: &TestFederate, region: RegionHandle, dimension: &str, lower: u32, upper: u32) {
    f.call_ok(proto::SetRangeBoundsRequest {
        region: Some(region.to_proto()),
        dimension: Some(dimension_handle(f, dimension).to_proto()),
        range_bounds: Some(range(lower, upper)),
    });
}

fn commit(f: &TestFederate, regions: &[RegionHandle]) {
    f.call_ok(proto::CommitRegionModificationsRequest {
        regions: Some(convert::encode_handle_set(regions.iter().copied())),
    });
}

fn pairs(
    attributes: &[AttributeHandle],
    regions: &[RegionHandle],
) -> Option<proto::AttributeSetRegionSetPairList> {
    Some(convert::encode_attribute_region_pairs([(
        attributes.iter().copied().collect(),
        regions.iter().copied().collect(),
    )]))
}

#[test]
fn regions_subscriptions_and_update_associations_are_shown() {
    let rti = TestRti::new();
    rti.create_federation("D", [file_module("DdmFOM.xml", DDM_FOM)]);
    let a = rti.join("D", "A");
    let b = rti.join("D", "B");
    let track = a.object_class("Track");
    let position = a.attribute(track, "Position");
    let speed = a.attribute(track, "Speed");
    let event = a.interaction_class("Event");
    let notice = a.interaction_class("Notice");

    // A: a specification on X and Y, a template on X with pending bounds, a specification on X.
    let xy = create_region(&a, &["X", "Y"]);
    set_bounds(&a, xy, "X", 0, 10);
    set_bounds(&a, xy, "Y", 5, 20);
    commit(&a, &[xy]);
    let template = create_region(&a, &["X"]);
    set_bounds(&a, template, "X", 1, 2);
    let x = create_region(&a, &["X"]);
    set_bounds(&a, x, "X", 0, 50);
    commit(&a, &[x]);
    // Position with a region (active), Speed without (passive); Event with a region (passive), Notice
    // without (active).
    a.call_ok(proto::SubscribeObjectClassAttributesWithRegionsRequest {
        object_class: Some(track.to_proto()),
        attributes_and_regions: pairs(&[position], &[xy]),
        active: true,
    });
    a.call_ok(proto::SubscribeObjectClassAttributesPassivelyRequest {
        object_class: Some(track.to_proto()),
        attributes: Some(convert::encode_handle_set([speed])),
    });
    a.call_ok(proto::SubscribeInteractionClassWithRegionsRequest {
        interaction_class: Some(event.to_proto()),
        active: false,
        regions: Some(convert::encode_handle_set([x])),
    });
    a.call_ok(proto::SubscribeInteractionClassRequest { interaction_class: Some(notice.to_proto()) });
    // B registers a track with a region for Position.
    let b_region = create_region(&b, &["X", "Y"]);
    set_bounds(&b, b_region, "X", 5, 6);
    set_bounds(&b, b_region, "Y", 5, 6);
    commit(&b, &[b_region]);
    b.publish("Track", &["Position", "Speed"]);
    let instance = instance_of(
        &b.call_ok(proto::RegisterObjectInstanceWithRegionsRequest {
            object_class: Some(track.to_proto()),
            attributes_and_regions: pairs(&[position], &[b_region]),
        })
        .result,
    );

    let view = inspect(&rti, |rti| rti.inspect_ddm("D", a.handle)).expect("A is joined");
    let x_dimension = dimension_handle(&a, "X");
    let y_dimension = dimension_handle(&a, "Y");
    let extent = |dimension: DimensionHandle,
                  name: &str,
                  committed: Option<(u32, u32)>,
                  pending: Option<RangeView>| {
        ExtentView {
            dimension: Named { handle: dimension, name: name.into() },
            lower: committed.map(|(lower, _)| lower),
            upper: committed.map(|(_, upper)| upper),
            pending,
        }
    };
    assert_eq!(
        view.regions,
        [
            RegionView {
                handle: xy,
                specification: true,
                extents: vec![
                    extent(x_dimension, "X", Some((0, 10)), None),
                    extent(y_dimension, "Y", Some((5, 20)), None),
                ],
            },
            RegionView {
                handle: template,
                specification: false,
                extents: vec![extent(x_dimension, "X", None, Some(RangeView { lower: 1, upper: 2 }))],
            },
            RegionView {
                handle: x,
                specification: true,
                extents: vec![extent(x_dimension, "X", Some((0, 50)), None)]
            },
        ]
    );
    let subscriptions: Vec<(&str, Option<RegionHandle>, SubscriptionMode)> = view
        .object_subscriptions
        .iter()
        .map(|row| (row.attribute.name.as_str(), row.region, row.mode))
        .collect();
    assert_eq!(
        subscriptions,
        [("Position", Some(xy), SubscriptionMode::Active), ("Speed", None, SubscriptionMode::Passive)]
    );
    let interactions: Vec<(&str, Option<RegionHandle>, SubscriptionMode)> = view
        .interaction_subscriptions
        .iter()
        .map(|row| (row.class.name.as_str(), row.region, row.mode))
        .collect();
    assert_eq!(
        interactions,
        [
            ("HLAinteractionRoot.Event", Some(x), SubscriptionMode::Passive),
            ("HLAinteractionRoot.Notice", None, SubscriptionMode::Active),
        ]
    );
    assert!(view.update_associations.is_empty());
    let json = to_json(&view);
    assert!(json["regions"][1]["extents"][0]["lower"].is_null());
    assert_eq!(json["regions"][1]["extents"][0]["pending"], json!({"lower": 1, "upper": 2}));
    assert_eq!(json["object_subscriptions"][0]["mode"], "active");
    assert_eq!(json["regions"][0]["handle"], xy.value().to_string());
    assert_eq!(json["object_subscriptions"][0]["region"], xy.value().to_string());
    assert!(json["object_subscriptions"][1]["region"].is_null(), "no region");
    assert_eq!(json["interaction_subscriptions"][0]["region"], x.value().to_string());

    let of_b = inspect(&rti, |rti| rti.inspect_ddm("D", b.handle)).expect("B is joined");
    assert_eq!(
        of_b.update_associations,
        [UpdateAssociationView {
            object: instance,
            attribute: Named { handle: position, name: "Position".into() },
            region: b_region,
            in_effect: true,
        }]
    );
    let association = &to_json(&of_b)["update_associations"][0];
    assert_eq!(
        (&association["object"], &association["region"]),
        (&json!(instance.value().to_string()), &json!(b_region.value().to_string()))
    );
    // The declarations tell the subscription with regions apart.
    let declarations =
        inspect(&rti, |rti| rti.inspect_declarations("D", a.handle, DeclarationScope::User)).expect("A");
    let flags: Vec<(&str, Option<SubscriptionMode>, bool)> = declarations
        .object_classes
        .iter()
        .map(|row| (row.attribute.name.as_str(), row.subscribed, row.subscribed_with_regions))
        .collect();
    assert_eq!(flags, [("Position", None, true), ("Speed", Some(SubscriptionMode::Passive), false)]);
    assert_eq!(inspect(&rti, |rti| rti.inspect_federation("D")).expect("D").regions, 4);
    assert!(inspect(&rti, |rti| rti.inspect_ddm("D", FederateHandle(9))).is_none());
    assert!(inspect(&rti, |rti| rti.inspect_ddm("G", a.handle)).is_none());
}

// ---------------------------------------------------------------------------------------------------
// the whole engine

#[test]
fn the_dump_holds_every_view_and_is_deterministic() {
    let (rti, a, b) = restaurant(TimeKind::Integer64);
    a.publish(SODA, &["NumberCups"]);
    b.subscribe(DRINK, &["NumberCups"]);
    let soda = a.register(SODA);
    let _: proto::DiscoverObjectInstance = b.expect();
    a.call_ok(proto::RegisterFederationSynchronizationPointRequest {
        synchronization_point_label: "Go".into(),
        user_supplied_tag: Bytes::new(),
    });

    let dump = inspect(&rti, Rti::inspect_all);
    assert_eq!(dump, inspect(&rti, Rti::inspect_all), "the same state gives the same view");
    assert_eq!(dump.authorization, inspect(&rti, Rti::inspect_authorization));
    assert_eq!(dump.federations.len(), 1);
    let federation = &dump.federations[0];
    assert_eq!(Some(&federation.federation), inspect(&rti, |rti| rti.inspect_federation("F")).as_ref());
    assert_eq!(Some(&federation.time), inspect(&rti, |rti| rti.inspect_time("F")).as_ref());
    assert_eq!(Some(&federation.sync_points), inspect(&rti, |rti| rti.inspect_sync_points("F")).as_ref());
    assert_eq!(federation.objects.len(), 4);
    assert_eq!(Some(&federation.objects[0]), inspect(&rti, |rti| rti.inspect_object("F", soda)).as_ref());
    let of_b = &federation.federates[1];
    assert_eq!(Some(&of_b.federate), inspect(&rti, |rti| rti.inspect_federate("F", b.handle)).as_ref());
    assert_eq!(of_b.known_objects.len(), 1);
    assert_eq!(of_b.declarations.object_classes.len(), 1);

    let text = serde_json::to_string(&dump).expect("serializes");
    assert_eq!(text, serde_json::to_string(&inspect(&rti, Rti::inspect_all)).expect("serializes"));
    let json: Value = serde_json::from_str(&text).expect("valid JSON");
    assert_eq!(json["federations"][0]["federation"]["name"], "F");
    assert_eq!(json["federations"][0]["federates"][1]["federate"]["name"], "B");

    // A second federation execution comes in the order of the names.
    rti.create_federation("A-first", [restaurant_module()]);
    let dump = inspect(&rti, Rti::inspect_all);
    let order: Vec<&str> = dump.federations.iter().map(|f| f.federation.name.as_str()).collect();
    assert_eq!(order, ["A-first", "F"]);
    let empty = TestRti::new();
    assert!(inspect(&empty, Rti::inspect_all).federations.is_empty());
}

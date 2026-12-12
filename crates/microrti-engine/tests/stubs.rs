//! Which services are still stubs for a joined federate, and what the implemented ones answer to a
//! request without any argument.

use crate::common;

use common::*;

/// The services that answer "not implemented", one per line as `<clause> <name>`, in clause order.
const STUBS: &str = include_str!("data/stubs.txt");

/// A federate joined to a federation execution with objects, declarations and another federate.
fn joined(rti: &TestRti) -> TestFederate {
    let [a, b] = rti.restaurant("F");
    a.publish("Food.Drink.Water", &["NumberCups"]);
    b.subscribe("Food.Drink.Water", &["NumberCups"]);
    a.register("Food.Drink.Water");
    b.callbacks();
    a
}

/// Calls every alternative with its fields at the protobuf defaults (no handle, empty names, value 0)
/// and returns the row of the service table with the exception, if any. Resign Federation Execution is
/// left out: it would end the membership.
fn outcomes(federate: &TestFederate) -> Vec<(&'static ServiceMeta, Option<RtiError>)> {
    meta::default_requests()
        .into_iter()
        .filter_map(|request| {
            let row = meta::meta_of(&request);
            (row.name != "Resign Federation Execution")
                .then(|| (row, exception_of(&federate.call_raw(request))))
        })
        .collect()
}

fn clause_key(clause: &str) -> (u32, u32) {
    let (major, minor) = clause.split_once('.').expect("a clause number");
    (major.parse().expect("a number"), minor.parse().expect("a number"))
}

#[test]
fn the_stubbed_services_are_exactly_the_listed_ones() {
    let rti = TestRti::new();
    let federate = joined(&rti);
    let mut stubs = BTreeSet::new();
    for (row, exception) in outcomes(&federate) {
        let Some(e) = exception else { continue };
        if e.kind == ExceptionKind::RTIinternalError && e.message.starts_with("not implemented") {
            assert_eq!(e.message, format!("not implemented: {} ({})", row.name, row.clause));
            stubs.insert((clause_key(row.clause), format!("{} {}", row.clause, row.name)));
        }
    }
    let actual: Vec<String> = stubs.into_iter().map(|(_, line)| line).collect();
    let expected: Vec<&str> = STUBS.lines().filter(|line| !line.is_empty()).collect();
    assert_eq!(actual, expected, "update tests/data/stubs.txt:\n{}", actual.join("\n"));
}

#[test]
fn the_kernel_services_are_not_stubs() {
    let rti = TestRti::new();
    let federate = joined(&rti);
    let kernel = |clause: &str| (4..=10).contains(&clause_key(clause).0);
    let mut checked = 0;
    for (row, exception) in outcomes(&federate) {
        if !kernel(row.clause) {
            continue;
        }
        checked += 1;
        let Some(e) = exception else { continue };
        assert!(!e.message.starts_with("not implemented"), "{} ({}) is a stub", row.name, row.clause);
        // The API of Set Automatic Resign Directive lacks the exception its clause lists (10.45.5); the
        // default request of every other service has a valid resign action or none. The API of Get and
        // Set Range Bounds lacks the exception their clauses list for the dimension handle (10.27.5,
        // 10.28.5), which the default request has not.
        let clause_only =
            matches!(row.clause, "10.27" | "10.28") && e.kind == ExceptionKind::InvalidDimensionHandle;
        assert!(
            row.raises(e.kind) || clause_only,
            "{} ({}) cannot raise {}: {}",
            row.name,
            row.clause,
            e.kind,
            e.message
        );
        assert_ne!(e.kind, ExceptionKind::RTIinternalError, "{} ({}): {}", row.name, row.clause, e.message);
    }
    assert_eq!(checked, 177, "all wire service alternatives except Resign Federation Execution");
}

#[test]
fn requests_without_arguments_leave_the_federation_execution_intact() {
    let rti = TestRti::new();
    let federate = joined(&rti);
    outcomes(&federate);
    federate.callbacks();
    // The federate is still joined, still publishes, and its instance is still there.
    let water = federate.object_class("Food.Drink.Water");
    let handle = federate.call_ok(proto::GetFederateHandleRequest { federate_name: "A".into() }).result;
    assert_eq!(federate_of(&handle), federate.handle);
    let second = federate.register("Food.Drink.Water");
    assert_eq!(second, ObjectInstanceHandle(2));
    let known = federate.call_ok(proto::GetKnownObjectClassHandleRequest {
        object_instance: Some(ObjectInstanceHandle(1).to_proto()),
    });
    assert_eq!(class_of(&known.result), water);
}

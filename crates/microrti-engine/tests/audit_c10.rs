//! Audit of clause 10 (support services): what `tests/support.rs` and `tests/ddm.rs` do not prove.
//!
//! * Every service of the clause against the four general exceptions, from one catalogue of requests
//!   with valid arguments: not connected, not an execution member, save in progress and restore in
//!   progress, with the services that do not have the last two answering during a save and a restore.
//!   The catalogue is checked against the service table, so a new service cannot be left out.
//! * Normalize Service Group (10.29) through the service, and the meaning of its value: the point of
//!   the dimension `HLAserviceGroup` at which the reports of service invocations are sent (11.4.1 i).
//! * The switches (10.34 to 10.56) one by one from the switches table of the FDD: every getter reads its
//!   own switch.
//! * Precedence between two faults of one invocation where no other test has both.
//!
//! Save and restore in progress: 10.34.5 and the other thirteen read services of the switches list only
//! the restore (and 10.34.3 only requires that no restore is in progress), while the write services next
//! to them list both. The APIs (Java and C++) declare the save for the reads as well, which obliges
//! nothing. The engine follows the clause text: the reads answer during a save and are refused during a
//! restore; the catalogue below pins that.
//!
//! Evoke Callback, Evoke Multiple Callbacks, Enable Callbacks and Disable Callbacks (10.57 to 10.60)
//! belong to the federate side of the Federate Protocol (12.13.3.2): `microrti-client`.

use crate::common;
use crate::om;

use common::ExceptionKind::*;
use common::*;

const SODA: &str = "Food.Drink.Soda";
const MAIN_COURSE: &str = "CustomerTransactions.FoodServed.MainCourseServed";
const REPORT: &str = "HLAmanager.HLAfederate.HLAreport.HLAreportServiceInvocation";
const VEHICLE_FOM: &str = include_str!("data/VehicleFOM.xml");

// ---------------------------------------------------------------------------------------------------
// the catalogue of the services of the clause

/// Handle arguments for the catalogue.
struct Args {
    federate: Option<proto::FederateHandle>,
    object_class: Option<proto::ObjectClassHandle>,
    attribute: Option<proto::AttributeHandle>,
    object_instance: Option<proto::ObjectInstanceHandle>,
    interaction_class: Option<proto::InteractionClassHandle>,
    parameter: Option<proto::ParameterHandle>,
    transportation_type: Option<proto::TransportationTypeHandle>,
    dimension: Option<proto::DimensionHandle>,
    region: Option<proto::RegionHandle>,
}

impl Args {
    /// Well-formed handles for a caller that is not joined: nothing looks at them.
    fn well_formed() -> Self {
        Self {
            federate: Some(federate(1)),
            object_class: Some(object_class(1)),
            attribute: Some(attribute(1)),
            object_instance: Some(object_instance(1)),
            interaction_class: Some(interaction_class(1)),
            parameter: Some(parameter(1)),
            transportation_type: Some(transportation_type(1)),
            dimension: Some(dimension(1)),
            region: Some(region(1)),
        }
    }
}

/// One service of the clause with arguments, and whether it has the exceptions save in progress and
/// restore in progress.
struct Probe {
    request: &'static str,
    save: bool,
    restore: bool,
    call: Call,
}

/// Invokes the service on a connection and gives its exception, if it raised one.
type Call = Box<dyn Fn(&TestConn) -> Result<(), RtiError>>;

fn probe<R: ServiceRequest + Clone + 'static>(busy: bool, request: R) -> Probe {
    Probe {
        request: R::meta().request,
        save: busy,
        restore: busy,
        call: Box::new(move |conn| conn.call(request.clone()).map(drop)),
    }
}

/// A read service of a switch: it answers during a save and is refused during a restore (10.34.3,
/// 10.34.5 and the same subclauses of the other thirteen).
fn read<R: ServiceRequest + Clone + 'static>(request: R) -> Probe {
    Probe { save: false, ..probe(true, request) }
}

/// Every service of clause 10 the RTI implements, in the order of the clause. With the arguments of
/// [`federation`] every one of them succeeds.
fn catalogue(x: &Args) -> Vec<Probe> {
    use proto::*;
    let s = str::to_owned;
    let (free, busy) = (false, true);
    vec![
        probe(free, GetFederateHandleRequest { federate_name: s("A") }),
        probe(free, GetFederateNameRequest { federate: x.federate.clone() }),
        probe(free, GetObjectClassHandleRequest { object_class_name: s(SODA) }),
        probe(free, GetObjectClassNameRequest { object_class: x.object_class.clone() }),
        probe(free, GetKnownObjectClassHandleRequest { object_instance: x.object_instance.clone() }),
        probe(free, GetObjectInstanceHandleRequest { object_instance_name: s("can") }),
        probe(free, GetObjectInstanceNameRequest { object_instance: x.object_instance.clone() }),
        probe(
            free,
            GetAttributeHandleRequest { object_class: x.object_class.clone(), attribute_name: s("Flavor") },
        ),
        probe(
            free,
            GetAttributeNameRequest { object_class: x.object_class.clone(), attribute: x.attribute.clone() },
        ),
        probe(free, GetUpdateRateValueRequest { update_rate_designator: s("High") }),
        probe(
            free,
            GetUpdateRateValueForAttributeRequest {
                object_instance: x.object_instance.clone(),
                attribute: x.attribute.clone(),
            },
        ),
        probe(free, GetInteractionClassHandleRequest { interaction_class_name: s(MAIN_COURSE) }),
        probe(free, GetInteractionClassNameRequest { interaction_class: x.interaction_class.clone() }),
        probe(
            free,
            GetParameterHandleRequest {
                interaction_class: x.interaction_class.clone(),
                parameter_name: s("TemperatureOk"),
            },
        ),
        probe(
            free,
            GetParameterNameRequest {
                interaction_class: x.interaction_class.clone(),
                parameter: x.parameter.clone(),
            },
        ),
        probe(free, GetOrderTypeRequest { order_type_name: s("Receive") }),
        probe(free, GetOrderNameRequest { order_type: OrderType::Receive as i32 }),
        probe(free, GetTransportationTypeHandleRequest { transportation_type_name: s("HLAreliable") }),
        probe(free, GetTransportationTypeNameRequest { transportation_type: x.transportation_type.clone() }),
        probe(free, GetAvailableDimensionsForObjectClassRequest { object_class: x.object_class.clone() }),
        probe(
            free,
            GetAvailableDimensionsForInteractionClassRequest {
                interaction_class: x.interaction_class.clone(),
            },
        ),
        probe(free, GetDimensionHandleRequest { dimension_name: s("SodaFlavor") }),
        probe(free, GetDimensionNameRequest { dimension: x.dimension.clone() }),
        probe(free, GetDimensionUpperBoundRequest { dimension: x.dimension.clone() }),
        probe(busy, GetDimensionHandleSetRequest { region: x.region.clone() }),
        probe(busy, GetRangeBoundsRequest { region: x.region.clone(), dimension: x.dimension.clone() }),
        probe(
            busy,
            SetRangeBoundsRequest {
                region: x.region.clone(),
                dimension: x.dimension.clone(),
                range_bounds: Some(range(0, 2)),
            },
        ),
        probe(free, NormalizeServiceGroupRequest { service_group: ServiceGroup::SupportServices as i32 }),
        probe(free, NormalizeFederateHandleRequest { federate: x.federate.clone() }),
        probe(free, NormalizeObjectClassHandleRequest { object_class: x.object_class.clone() }),
        probe(
            free,
            NormalizeInteractionClassHandleRequest { interaction_class: x.interaction_class.clone() },
        ),
        probe(free, NormalizeObjectInstanceHandleRequest { object_instance: x.object_instance.clone() }),
        read(GetObjectClassRelevanceAdvisorySwitchRequest {}),
        probe(busy, SetObjectClassRelevanceAdvisorySwitchRequest { value: true }),
        read(GetAttributeRelevanceAdvisorySwitchRequest {}),
        probe(busy, SetAttributeRelevanceAdvisorySwitchRequest { value: true }),
        read(GetAttributeScopeAdvisorySwitchRequest {}),
        probe(busy, SetAttributeScopeAdvisorySwitchRequest { value: true }),
        read(GetInteractionRelevanceAdvisorySwitchRequest {}),
        probe(busy, SetInteractionRelevanceAdvisorySwitchRequest { value: true }),
        read(GetConveyRegionDesignatorSetsSwitchRequest {}),
        probe(busy, SetConveyRegionDesignatorSetsSwitchRequest { value: true }),
        read(GetAutomaticResignDirectiveRequest {}),
        probe(busy, SetAutomaticResignDirectiveRequest { value: ResignAction::NoAction as i32 }),
        read(GetServiceReportingSwitchRequest {}),
        probe(busy, SetServiceReportingSwitchRequest { value: false }),
        read(GetExceptionReportingSwitchRequest {}),
        probe(busy, SetExceptionReportingSwitchRequest { value: false }),
        read(GetSendServiceReportsToFileSwitchRequest {}),
        probe(busy, SetSendServiceReportsToFileSwitchRequest { value: false }),
        read(GetAutoProvideSwitchRequest {}),
        read(GetDelaySubscriptionEvaluationSwitchRequest {}),
        read(GetAdvisoriesUseKnownClassSwitchRequest {}),
        read(GetAllowRelaxedDdmSwitchRequest {}),
        read(GetNonRegulatedGrantSwitchRequest {}),
    ]
}

/// The federation execution `F` (Restaurant FOM) with the federate `A`, which owns the Soda `can` and
/// has a region specification on `SodaFlavor`; the arguments that make every service of the catalogue
/// succeed for `A`.
fn federation(rti: &TestRti) -> (TestFederate, Args) {
    let [a] = rti.restaurant("F");
    let soda = a.publish(SODA, &["NumberCups", "Flavor"]);
    let instance = a.register_named(SODA, "can");
    let main_course = a.interaction_class(MAIN_COURSE);
    let region = om::new_region(&a, &[("SodaFlavor", 0, 2)]);
    a.callbacks();
    let args = Args {
        federate: Some(a.handle.to_proto()),
        object_class: Some(soda.to_proto()),
        attribute: Some(a.attribute(soda, "Flavor").to_proto()),
        object_instance: Some(instance.to_proto()),
        interaction_class: Some(main_course.to_proto()),
        parameter: Some(a.parameter(main_course, "TemperatureOk").to_proto()),
        transportation_type: a
            .call_ok(proto::GetTransportationTypeHandleRequest {
                transportation_type_name: "HLAreliable".into(),
            })
            .result,
        dimension: a.call_ok(proto::GetDimensionHandleRequest { dimension_name: "SodaFlavor".into() }).result,
        region: Some(region.to_proto()),
    };
    (a, args)
}

/// Calls every service of the catalogue and compares the outcome with what `expected` says for it.
#[track_caller]
fn check(conn: &TestConn, args: &Args, state: &str, expected: impl Fn(&Probe) -> Option<ExceptionKind>) {
    for probe in catalogue(args) {
        let outcome = (probe.call)(conn).err().map(|e| e.kind);
        assert_eq!(outcome, expected(&probe), "{} {state}", probe.request);
    }
}

#[test]
fn the_catalogue_has_every_service_of_the_clause() {
    let of_the_table: Vec<&str> = meta::ALL
        .iter()
        .filter(|row| row.group == ServiceGroup::SupportServices)
        .map(|row| row.request)
        .collect();
    let of_the_catalogue: Vec<&str> =
        catalogue(&Args::well_formed()).iter().map(|probe| probe.request).collect();
    assert_eq!(of_the_catalogue, of_the_table);
    // What the catalogue says about a save and a restore is what the table says.
    for (probe, row) in catalogue(&Args::well_formed())
        .iter()
        .zip(meta::ALL.iter().filter(|row| row.group == ServiceGroup::SupportServices))
    {
        assert_eq!(
            (probe.save, probe.restore),
            (row.fails_during_save, row.fails_during_restore),
            "{}",
            probe.request
        );
    }
    let reads = catalogue(&Args::well_formed()).iter().filter(|probe| !probe.save && probe.restore).count();
    assert_eq!(reads, 14);
    // 10.2 to 10.56; 10.57 to 10.60 are not services of the RTI side.
    assert_eq!(of_the_catalogue.len(), 55);
}

#[test]
fn every_support_service_needs_a_connection_and_a_joined_federate() {
    let rti = TestRti::new();
    rti.create_federation("F", [restaurant_module()]);
    let args = Args::well_formed();
    check(&rti.open(), &args, "without connection", |_| Some(NotConnected));
    check(&rti.connect(), &args, "without join", |_| Some(FederateNotExecutionMember));
    // The same arguments, as far as they designate something, are not refused for that reason once
    // the federate is joined: the two exceptions came from the state of the caller.
    let a = rti.join("F", "A");
    let free_of_handles = [
        "GetFederateHandleRequest",
        "GetObjectClassHandleRequest",
        "GetInteractionClassHandleRequest",
        "GetOrderTypeRequest",
        "GetOrderNameRequest",
        "NormalizeServiceGroupRequest",
        "GetAutoProvideSwitchRequest",
        "SetAttributeScopeAdvisorySwitchRequest",
    ];
    for probe in catalogue(&args) {
        let outcome = (probe.call)(&a).err().map(|e| e.kind);
        assert!(
            !matches!(outcome, Some(NotConnected | FederateNotExecutionMember)),
            "{}: {outcome:?}",
            probe.request
        );
        if free_of_handles.contains(&probe.request) {
            assert_eq!(outcome, None, "{}", probe.request);
        }
    }
    // A federate that has resigned is connected and not a member again; one that disconnected is
    // not connected.
    a.resign(proto::ResignAction::NoAction);
    check(&a, &args, "after the resignation", |_| Some(FederateNotExecutionMember));
    a.call_ok(proto::DisconnectRequest {});
    check(&a, &args, "after the disconnection", |_| Some(NotConnected));
}

#[test]
fn support_services_during_a_federation_save_and_a_federation_restore() {
    let rti = TestRti::new();
    let (a, args) = federation(&rti);
    check(&a, &args, "in normal operation", |_| None);

    // Save in progress for the federate: from the request (it is the only federate, the save is
    // initiated at once) to Federation Saved.
    a.call_ok(proto::RequestFederationSaveRequest { label: "S".into() });
    let _: proto::InitiateFederateSave = a.expect();
    check(&a, &args, "during a save", |probe| probe.save.then_some(SaveInProgress));
    a.call_ok(proto::FederateSaveBegunRequest {});
    check(&a, &args, "after Federate Save Begun", |probe| probe.save.then_some(SaveInProgress));
    a.call_ok(proto::FederateSaveCompleteRequest {});
    let _: proto::FederationSaved = a.expect();
    check(&a, &args, "after the save", |_| None);

    // Restore in progress: from the accepted request to Federation Restored.
    a.call_ok(proto::RequestFederationRestoreRequest { label: "S".into() });
    let begun = a.callbacks();
    assert!(
        matches!(
            begun.as_slice(),
            [
                Callback::RequestFederationRestoreSucceeded(_),
                Callback::FederationRestoreBegun(_),
                Callback::InitiateFederateRestore(_)
            ]
        ),
        "{begun:?}"
    );
    check(&a, &args, "during a restore", |probe| probe.restore.then_some(RestoreInProgress));
    a.call_ok(proto::FederateRestoreCompleteRequest {});
    let _: proto::FederationRestored = a.expect();
    check(&a, &args, "after the restore", |_| None);
}

#[test]
fn a_save_or_a_restore_has_precedence_over_the_arguments() {
    // 1.6: of two exceptions whose conditions hold, the one listed later is raised. Save and restore in
    // progress are listed after every exception for an argument (10.26.5, 10.27.5, 10.28.5, 10.45.5,
    // 10.47.5).
    let rti = TestRti::new();
    let (a, args) = federation(&rti);
    a.subscribe_interaction(REPORT);
    let faulty = |a: &TestFederate, kind: ExceptionKind, with_argument_fault: Option<[ExceptionKind; 5]>| {
        let outcomes = [
            a.call(proto::GetDimensionHandleSetRequest { region: Some(region(999)) }).err(),
            a.call(proto::GetRangeBoundsRequest { region: Some(region(999)), dimension: None }).err(),
            a.call(proto::SetRangeBoundsRequest {
                region: Some(region(999)),
                dimension: args.dimension.clone(),
                range_bounds: Some(range(5, 5)),
            })
            .err(),
            a.call(proto::SetAutomaticResignDirectiveRequest { value: 99 }).err(),
            a.call(proto::SetServiceReportingSwitchRequest { value: true }).err(),
        ];
        let kinds = outcomes.map(|outcome| outcome.map(|e| e.kind));
        let expected = with_argument_fault.unwrap_or([kind; 5]);
        assert_eq!(kinds, expected.map(Some));
    };
    // Witness: without save or restore, each invocation is refused for its argument.
    let for_the_argument = [
        InvalidRegion,
        InvalidDimensionHandle,
        InvalidRegion,
        InvalidResignAction,
        ReportServiceInvocationsAreSubscribed,
    ];
    faulty(&a, InvalidRegion, Some(for_the_argument));
    a.call_ok(proto::RequestFederationSaveRequest { label: "S".into() });
    faulty(&a, SaveInProgress, None);
    a.call_ok(proto::FederateSaveBegunRequest {});
    a.call_ok(proto::FederateSaveCompleteRequest {});
    a.callbacks();
    faulty(&a, InvalidRegion, Some(for_the_argument));
    a.call_ok(proto::RequestFederationRestoreRequest { label: "S".into() });
    faulty(&a, RestoreInProgress, None);
    a.call_ok(proto::FederateRestoreCompleteRequest {});
    a.callbacks();
    faulty(&a, InvalidRegion, Some(for_the_argument));
}

// ---------------------------------------------------------------------------------------------------
// 10.29 Normalize Service Group

/// HLAunicodeString: the number of UTF-16 code units, then the units, big endian.
fn unicode(text: &str) -> Vec<u8> {
    let units: Vec<u16> = text.encode_utf16().collect();
    let mut octets = i32::try_from(units.len()).expect("a short text").to_be_bytes().to_vec();
    octets.extend(units.into_iter().flat_map(u16::to_be_bytes));
    octets
}

#[test]
fn normalize_service_group_10_29() {
    use proto::ServiceGroup as Group;
    let rti = TestRti::new();
    let [watcher, worker] = rti.restaurant("F");
    let normalize = |f: &TestFederate, group: i32| {
        f.call_ok(proto::NormalizeServiceGroupRequest { service_group: group }).result
    };
    let groups = [
        Group::FederationManagement,
        Group::DeclarationManagement,
        Group::ObjectManagement,
        Group::OwnershipManagement,
        Group::TimeManagement,
        Group::DataDistributionManagement,
        Group::SupportServices,
    ];
    let points = groups.map(|group| normalize(&watcher, group as i32));
    // Seven points of the dimension HLAserviceGroup, the same for every federate.
    let dimension =
        watcher.call_ok(proto::GetDimensionHandleRequest { dimension_name: "HLAserviceGroup".into() }).result;
    let bound = watcher.call_ok(proto::GetDimensionUpperBoundRequest { dimension }).result;
    assert_eq!(BTreeSet::from(points).len(), 7, "{points:?}");
    assert!(points.iter().all(|point| *point < bound), "{points:?} below {bound}");
    assert_eq!(groups.map(|group| normalize(&worker, group as i32)), points);
    for value in [7, -1, i32::MAX, i32::MIN] {
        watcher.expect_exception(
            proto::NormalizeServiceGroupRequest { service_group: value },
            InvalidServiceGroup,
        );
    }

    // What the value is for (10.1.3, 11.4.1 i): a subscription to the reports of service invocations
    // with the point of one service group gets the reports of the services of that group, and only
    // those. The worker invokes one service of each group, in the order of the groups.
    let report = watcher.interaction_class(REPORT);
    let service = watcher.parameter(report, "HLAservice");
    let water = worker.publish("Food.Drink.Water", &["NumberCups"]);
    let cups = worker.attribute(water, "NumberCups");
    let instance = worker.register("Food.Drink.Water");
    let main_course = worker.interaction_class(MAIN_COURSE);
    let flavor = worker.call_ok(proto::GetDimensionHandleRequest { dimension_name: "SodaFlavor".into() });
    let flavor: DimensionHandle = handle_of(flavor.result.as_ref());
    worker.call_ok(proto::SetServiceReportingSwitchRequest { value: true });
    let services = [
        "AbortFederationSave",
        "PublishInteractionClass",
        "UpdateAttributeValues",
        "IsAttributeOwnedByFederate",
        "EnableAsynchronousDelivery",
        "CreateRegion",
        "GetFederateHandle",
    ];
    for (index, point) in points.into_iter().enumerate() {
        let region = om::new_region(&watcher, &[("HLAserviceGroup", point, point + 1)]);
        watcher.call_ok(proto::SubscribeInteractionClassWithRegionsRequest {
            interaction_class: Some(report.to_proto()),
            active: true,
            regions: Some(convert::encode_handle_set([region])),
        });
        watcher.callbacks();

        // Services that cause no callback at the worker: a callback is reported as well (11.5).
        worker.expect_exception(proto::AbortFederationSaveRequest {}, SaveNotInProgress);
        worker.call_ok(proto::PublishInteractionClassRequest {
            interaction_class: Some(main_course.to_proto()),
        });
        worker.update(instance, &[(cups, "1")], "");
        worker.call_ok(proto::IsAttributeOwnedByFederateRequest {
            object_instance: Some(instance.to_proto()),
            attribute: Some(cups.to_proto()),
        });
        if index == 0 {
            worker.call_ok(proto::EnableAsynchronousDeliveryRequest {});
        } else {
            // Enabled already: the invocation is refused, and reported all the same (11.5).
            worker.expect_exception(
                proto::EnableAsynchronousDeliveryRequest {},
                AsynchronousDeliveryAlreadyEnabled,
            );
        }
        worker.call_ok(proto::CreateRegionRequest { dimensions: Some(convert::encode_handle_set([flavor])) });
        worker.call_ok(proto::GetFederateHandleRequest { federate_name: "A".into() });
        worker.expect_no_callbacks();

        let reported: Vec<Bytes> = watcher
            .take::<proto::ReceiveInteraction>()
            .iter()
            .map(|received| {
                parameter_values_of(received.parameter_values.as_ref().unwrap())[&service].clone()
            })
            .collect();
        assert_eq!(reported, [Bytes::from(unicode(services[index]))], "group {index} at point {point}");

        watcher.call_ok(proto::UnsubscribeInteractionClassWithRegionsRequest {
            interaction_class: Some(report.to_proto()),
            regions: Some(convert::encode_handle_set([region])),
        });
    }
}

// ---------------------------------------------------------------------------------------------------
// 10.34 to 10.56: every getter reads its own switch

/// The thirteen on/off switches in the order of their getters (10.34 to 10.56), by the name of their
/// element in the switches table of the FDD.
const SWITCHES: [&str; 13] = [
    "objectClassRelevanceAdvisory",
    "attributeRelevanceAdvisory",
    "attributeScopeAdvisory",
    "interactionRelevanceAdvisory",
    "conveyRegionDesignatorSets",
    "serviceReporting",
    "exceptionReporting",
    "sendServiceReportsToFile",
    "autoProvide",
    "delaySubscriptionEvaluation",
    "advisoriesUseKnownClass",
    "allowRelaxedDDM",
    "nonRegulatedGrant",
];

fn switches(f: &TestConn) -> [bool; 13] {
    [
        f.call_ok(proto::GetObjectClassRelevanceAdvisorySwitchRequest {}).result,
        f.call_ok(proto::GetAttributeRelevanceAdvisorySwitchRequest {}).result,
        f.call_ok(proto::GetAttributeScopeAdvisorySwitchRequest {}).result,
        f.call_ok(proto::GetInteractionRelevanceAdvisorySwitchRequest {}).result,
        f.call_ok(proto::GetConveyRegionDesignatorSetsSwitchRequest {}).result,
        f.call_ok(proto::GetServiceReportingSwitchRequest {}).result,
        f.call_ok(proto::GetExceptionReportingSwitchRequest {}).result,
        f.call_ok(proto::GetSendServiceReportsToFileSwitchRequest {}).result,
        f.call_ok(proto::GetAutoProvideSwitchRequest {}).result,
        f.call_ok(proto::GetDelaySubscriptionEvaluationSwitchRequest {}).result,
        f.call_ok(proto::GetAdvisoriesUseKnownClassSwitchRequest {}).result,
        f.call_ok(proto::GetAllowRelaxedDdmSwitchRequest {}).result,
        f.call_ok(proto::GetNonRegulatedGrantSwitchRequest {}).result,
    ]
}

/// A federation execution made from the vehicle FOM and a module that only has this switches table.
fn federation_with_switches(rti: &TestRti, name: &str, table: &str) -> TestFederate {
    let module = format!(
        r#"<objectModel xmlns="http://standards.ieee.org/IEEE1516-2025"><switches>{table}</switches></objectModel>"#
    );
    rti.create_federation(name, [file_module("V.xml", VEHICLE_FOM), file_module("Switches.xml", module)]);
    rti.join(name, "A")
}

#[test]
fn every_switch_getter_reads_its_own_switch_of_the_fdd() {
    let rti = TestRti::new();
    for (index, name) in SWITCHES.into_iter().enumerate() {
        // One switch enabled, all the others disabled explicitly: exactly its getter says so.
        let table: String =
            SWITCHES.iter().map(|other| format!(r#"<{other} isEnabled="{}"/>"#, *other == name)).collect();
        let a = federation_with_switches(&rti, &format!("one-{name}"), &table);
        let expected: [bool; 13] = std::array::from_fn(|position| position == index);
        assert_eq!(switches(&a), expected, "{name} alone");
        // And the other way round.
        let table: String =
            SWITCHES.iter().map(|other| format!(r#"<{other} isEnabled="{}"/>"#, *other != name)).collect();
        let a = federation_with_switches(&rti, &format!("all-but-{name}"), &table);
        assert_eq!(switches(&a), expected.map(|value| !value), "all but {name}");
    }
}

#[test]
fn the_automatic_resign_directive_starts_with_the_value_of_the_fdd() {
    use proto::ResignAction::*;
    let rti = TestRti::new();
    let actions = [
        ("UnconditionallyDivestAttributes", UnconditionallyDivestAttributes),
        ("DeleteObjects", DeleteObjects),
        ("CancelPendingOwnershipAcquisitions", CancelPendingOwnershipAcquisitions),
        ("DeleteObjectsThenDivest", DeleteObjectsThenDivest),
        ("CancelThenDeleteThenDivest", CancelThenDeleteThenDivest),
        ("NoAction", NoAction),
    ];
    for (name, action) in actions {
        let table = format!(r#"<automaticResignAction resignAction="{name}"/>"#);
        let a = federation_with_switches(&rti, name, &table);
        assert_eq!(a.call_ok(proto::GetAutomaticResignDirectiveRequest {}).result, action as i32, "{name}");
        assert_eq!(switches(&a), [false; 13], "{name}: a directive is not an on/off switch");
    }
}

#[test]
fn the_switches_of_the_federation_execution_are_not_set_by_a_federate() {
    // 10.52 to 10.56 have no setter: whatever a federate sets for itself (10.35 to 10.51), the five
    // switches of the federation execution keep the value of the FDD, for it and for the others.
    let rti = TestRti::new();
    let table = r#"<delaySubscriptionEvaluation isEnabled="true"/><allowRelaxedDDM isEnabled="true"/>"#;
    let a = federation_with_switches(&rti, "F", table);
    let b = rti.join("F", "B");
    let of_the_federation = |f: &TestFederate| switches(f)[8..].to_vec();
    let initial = vec![false, true, false, true, false];
    assert_eq!(of_the_federation(&a), initial);
    for value in [true, false] {
        a.call_ok(proto::SetObjectClassRelevanceAdvisorySwitchRequest { value });
        a.call_ok(proto::SetAttributeRelevanceAdvisorySwitchRequest { value });
        a.call_ok(proto::SetAttributeScopeAdvisorySwitchRequest { value });
        a.call_ok(proto::SetInteractionRelevanceAdvisorySwitchRequest { value });
        a.call_ok(proto::SetConveyRegionDesignatorSetsSwitchRequest { value });
        a.call_ok(proto::SetServiceReportingSwitchRequest { value });
        a.call_ok(proto::SetExceptionReportingSwitchRequest { value });
        a.call_ok(proto::SetSendServiceReportsToFileSwitchRequest { value });
        assert_eq!(switches(&a)[..8], [value; 8]);
        assert_eq!(of_the_federation(&a), initial);
        assert_eq!(switches(&b)[..8], [false; 8], "the switches of a federate are its own");
        assert_eq!(of_the_federation(&b), initial);
    }
}

#[test]
fn the_switches_of_a_federate_come_back_with_a_restore() {
    // 4.1.2, 10.1.2: the switches a federate has set are part of the saved state.
    let rti = TestRti::new();
    let [a] = rti.restaurant("F");
    a.call_ok(proto::SetAttributeScopeAdvisorySwitchRequest { value: true });
    a.call_ok(proto::SetAutomaticResignDirectiveRequest { value: proto::ResignAction::DeleteObjects as i32 });
    let saved = switches(&a);
    om::save_federation(&[&a], "S");
    a.call_ok(proto::SetAttributeScopeAdvisorySwitchRequest { value: false });
    a.call_ok(proto::SetExceptionReportingSwitchRequest { value: true });
    a.call_ok(proto::SetAutomaticResignDirectiveRequest { value: proto::ResignAction::NoAction as i32 });
    assert_ne!(switches(&a), saved);
    om::restore_federation(&[&a], "S");
    assert_eq!(switches(&a), saved);
    assert_eq!(
        a.call_ok(proto::GetAutomaticResignDirectiveRequest {}).result,
        proto::ResignAction::DeleteObjects as i32
    );
}

#[test]
fn the_switches_are_read_during_a_save_and_not_during_a_restore() {
    // 10.34.3 and 10.34.5 (and the same subclauses of 10.36, 10.38, 10.40, 10.42, 10.44, 10.46, 10.48,
    // 10.50, 10.52 to 10.56): the reads only require that no restore is in progress. The writes (10.35.5
    // and the like) are refused during both.
    let rti = TestRti::new();
    let [a] = rti.restaurant("F");
    a.call_ok(proto::SetAttributeScopeAdvisorySwitchRequest { value: true });
    a.call_ok(proto::SetAutomaticResignDirectiveRequest { value: proto::ResignAction::DeleteObjects as i32 });
    let directive = |f: &TestConn| f.call(proto::GetAutomaticResignDirectiveRequest {}).map(|r| r.result);
    let before = (switches(&a), directive(&a));
    assert_eq!(before.1, Ok(proto::ResignAction::DeleteObjects as i32));

    // From Initiate Federate Save to Federation Saved every read answers, with the values of before.
    a.call_ok(proto::RequestFederationSaveRequest { label: "S".into() });
    let _: proto::InitiateFederateSave = a.expect();
    assert_eq!((switches(&a), directive(&a)), before, "federate instructed to save");
    a.expect_exception(proto::SetAttributeScopeAdvisorySwitchRequest { value: false }, SaveInProgress);
    a.expect_exception(proto::SetAutomaticResignDirectiveRequest { value: 1 }, SaveInProgress);
    a.call_ok(proto::FederateSaveBegunRequest {});
    assert_eq!((switches(&a), directive(&a)), before, "federate saving");
    a.call_ok(proto::FederateSaveCompleteRequest {});
    let _: proto::FederationSaved = a.expect();

    // From the accepted restore request to Federation Restored every one of the fourteen is refused.
    a.call_ok(proto::RequestFederationRestoreRequest { label: "S".into() });
    let refused = [
        a.call(proto::GetObjectClassRelevanceAdvisorySwitchRequest {}).err(),
        a.call(proto::GetAttributeRelevanceAdvisorySwitchRequest {}).err(),
        a.call(proto::GetAttributeScopeAdvisorySwitchRequest {}).err(),
        a.call(proto::GetInteractionRelevanceAdvisorySwitchRequest {}).err(),
        a.call(proto::GetConveyRegionDesignatorSetsSwitchRequest {}).err(),
        a.call(proto::GetAutomaticResignDirectiveRequest {}).err(),
        a.call(proto::GetServiceReportingSwitchRequest {}).err(),
        a.call(proto::GetExceptionReportingSwitchRequest {}).err(),
        a.call(proto::GetSendServiceReportsToFileSwitchRequest {}).err(),
        a.call(proto::GetAutoProvideSwitchRequest {}).err(),
        a.call(proto::GetDelaySubscriptionEvaluationSwitchRequest {}).err(),
        a.call(proto::GetAdvisoriesUseKnownClassSwitchRequest {}).err(),
        a.call(proto::GetAllowRelaxedDdmSwitchRequest {}).err(),
        a.call(proto::GetNonRegulatedGrantSwitchRequest {}).err(),
    ];
    assert_eq!(refused.map(|e| e.map(|e| e.kind)), [Some(RestoreInProgress); 14]);
    a.call_ok(proto::FederateRestoreCompleteRequest {});
    a.callbacks();
    assert_eq!((switches(&a), directive(&a)), before, "after the restore");
}

// ---------------------------------------------------------------------------------------------------
// precedence between two faults of one invocation (1.6), where no other test has both

#[test]
fn the_exception_listed_later_wins() {
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    let soda = a.publish(SODA, &["NumberCups", "Flavor"]);
    let flavor = a.attribute(soda, "Flavor");
    let drink = b.subscribe("Food.Drink", &["NumberCups"]);
    let instance = a.register(SODA);
    let _: proto::DiscoverObjectInstance = b.expect();
    let served = a.interaction_class("CustomerTransactions.FoodServed");
    let temperature = a.parameter(a.interaction_class(MAIN_COURSE), "TemperatureOk");

    // 10.10: an attribute that is not available at the class is found out after the class handle and
    // after the attribute handle; witness that each fault alone is reported as itself.
    let name = |object_class, attribute| proto::GetAttributeNameRequest { object_class, attribute };
    b.expect_exception(name(Some(drink.to_proto()), Some(flavor.to_proto())), AttributeNotDefined);
    b.expect_exception(name(Some(drink.to_proto()), Some(attribute(9999))), InvalidAttributeHandle);
    b.expect_exception(name(Some(object_class(9999)), Some(flavor.to_proto())), InvalidObjectClassHandle);
    b.expect_exception(name(Some(object_class(9999)), Some(attribute(9999))), InvalidObjectClassHandle);
    assert_eq!(b.call_ok(name(Some(soda.to_proto()), Some(flavor.to_proto()))).result, "Flavor");

    // 10.16: the same for parameters.
    let name = |interaction_class, parameter| proto::GetParameterNameRequest { interaction_class, parameter };
    a.expect_exception(
        name(Some(served.to_proto()), Some(temperature.to_proto())),
        InteractionParameterNotDefined,
    );
    a.expect_exception(name(Some(served.to_proto()), Some(parameter(9999))), InvalidParameterHandle);
    a.expect_exception(
        name(Some(interaction_class(9999)), Some(temperature.to_proto())),
        InvalidInteractionClassHandle,
    );

    // 10.9, 10.15: the class handle before the name.
    a.expect_exception(
        proto::GetAttributeHandleRequest {
            object_class: Some(object_class(9999)),
            attribute_name: "Flavor".into(),
        },
        InvalidObjectClassHandle,
    );
    a.expect_exception(
        proto::GetParameterHandleRequest {
            interaction_class: Some(interaction_class(9999)),
            parameter_name: "TemperatureOk".into(),
        },
        InvalidInteractionClassHandle,
    );

    // 10.12: an attribute of the FDD that the known class of the caller does not have is reported for
    // an instance the caller knows; for an instance it does not know, the instance is reported.
    let rate = |object_instance, attribute| proto::GetUpdateRateValueForAttributeRequest {
        object_instance,
        attribute,
    };
    b.expect_exception(rate(Some(instance.to_proto()), Some(flavor.to_proto())), AttributeNotDefined);
    b.expect_exception(rate(Some(object_instance(9999)), Some(flavor.to_proto())), ObjectInstanceNotKnown);
    b.expect_exception(rate(Some(object_instance(9999)), Some(attribute(9999))), AttributeNotDefined);
    assert_eq!(a.call_ok(rate(Some(instance.to_proto()), Some(flavor.to_proto()))).result, 0.0);

    // 10.3: a handle that was never assigned is invalid, the handle of a federate that left is not
    // known; the two are told apart for the same service at the same time.
    let c = rti.join("F", "C");
    c.resign(proto::ResignAction::NoAction);
    let name = |federate| proto::GetFederateNameRequest { federate };
    a.expect_exception(name(Some(c.handle.to_proto())), FederateHandleNotKnown);
    a.expect_exception(name(Some(federate(c.handle.0 + 1))), InvalidFederateHandle);
    assert_eq!(a.call_ok(name(Some(b.handle.to_proto()))).result, "B");
    // 10.2: its name is not the name of a joined federate any more.
    a.expect_exception(proto::GetFederateHandleRequest { federate_name: "C".into() }, NameNotFound);
}

// ---------------------------------------------------------------------------------------------------
// 10.6 to 10.8, 10.33: object instances the caller does not know (any more)

#[test]
fn object_instance_lookups_follow_what_the_caller_knows() {
    let rti = TestRti::new();
    let [a, b] = rti.restaurant("F");
    a.publish(SODA, &["NumberCups"]);
    b.subscribe(SODA, &["NumberCups"]);
    let instance = a.register_named(SODA, "can");
    let _: proto::DiscoverObjectInstance = b.expect();
    let by_name = || proto::GetObjectInstanceHandleRequest { object_instance_name: "can".into() };
    let name = || proto::GetObjectInstanceNameRequest { object_instance: Some(instance.to_proto()) };
    let class = || proto::GetKnownObjectClassHandleRequest { object_instance: Some(instance.to_proto()) };
    let point = || proto::NormalizeObjectInstanceHandleRequest { object_instance: Some(instance.to_proto()) };
    assert_eq!(instance_of(&b.call_ok(by_name()).result), instance);
    assert_eq!(b.call_ok(name()).result, "can");
    b.call_ok(class());
    let normalized = b.call_ok(point()).result;

    // Witness: without subscription b still knows the instance (6.1.1: knowledge ends with a removal,
    // a local delete or the resignation, not with the subscription).
    om::unsubscribe_class(&b, SODA);
    assert_eq!(instance_of(&b.call_ok(by_name()).result), instance);
    assert_eq!(b.call_ok(name()).result, "can");
    b.call_ok(class());
    // Local Delete Object Instance (6.18): b does not know the instance any more, a still does.
    b.call_ok(om::local_delete(instance));
    b.expect_no_callbacks();
    b.expect_exception(by_name(), ObjectInstanceNotKnown);
    b.expect_exception(name(), ObjectInstanceNotKnown);
    b.expect_exception(class(), ObjectInstanceNotKnown);
    assert_eq!(instance_of(&a.call_ok(by_name()).result), instance);
    assert_eq!(a.call_ok(name()).result, "can");
    // 10.33 has no such exception: the handle is still a handle of the federation execution.
    assert_eq!(b.call_ok(point()).result, normalized);

    // Deleted (6.16): nobody knows it, the handle still normalizes to the same point.
    a.delete(instance, "");
    a.expect_exception(by_name(), ObjectInstanceNotKnown);
    a.expect_exception(name(), ObjectInstanceNotKnown);
    a.expect_exception(class(), ObjectInstanceNotKnown);
    assert_eq!(a.call_ok(point()).result, normalized);
}

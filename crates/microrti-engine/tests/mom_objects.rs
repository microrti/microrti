//! MOM objects through the standard object and ownership services (11.2).

use crate::common;
use crate::om;
use common::*;
use microrti_encoding::fom::{FomCodec, Value};

const FEDERATION: &str = "HLAmanager.HLAfederation";
const FEDERATE: &str = "HLAmanager.HLAfederate";
const EMPTY_FOM: &str = r#"<objectModel xmlns="http://standards.ieee.org/IEEE1516-2025"/>"#;
const EXTENSION_FOM: &str = r#"
<objectModel xmlns="http://standards.ieee.org/IEEE1516-2025">
  <objects><objectClass><name>HLAobjectRoot</name>
    <objectClass><name>HLAmanager</name><objectClass><name>HLAfederation</name>
      <attribute><name>LocalStatus</name><dataType>HLAunicodeString</dataType>
        <transportation>HLAreliable</transportation><order>Receive</order></attribute>
    </objectClass></objectClass>
  </objectClass></objects>
</objectModel>"#;

#[test]
fn a_late_fom_extension_is_unowned_on_the_existing_mom_instance() {
    let rti = TestRti::new();
    rti.create_federation("MOM", [file_module("Empty.xml", EMPTY_FOM)]);
    let observer = rti.join("MOM", "Observer");
    let class = observer.subscribe(FEDERATION, &["HLAfederationName"]);
    let discovery: proto::DiscoverObjectInstance = observer.expect();
    let contributor = rti.connect();
    contributor.call_ok(proto::JoinFederationExecutionWithNameAndModulesRequest {
        federate_name: "Contributor".into(),
        federate_type: "test".into(),
        federation_name: "MOM".into(),
        additional_fom_modules: Some(module_set([file_module("Extension.xml", EXTENSION_FOM)])),
    });
    let status = observer.attribute(class, "LocalStatus");
    let attributes = Some(attributes([status.0]));
    observer.call_ok(proto::QueryAttributeOwnershipRequest {
        object_instance: discovery.object_instance.clone(),
        attributes: attributes.clone(),
    });
    let unowned: proto::AttributeIsNotOwned = observer.expect();
    assert_eq!(unowned.object_instance, discovery.object_instance);
    assert_eq!(unowned.attributes, attributes);
    observer.publish(FEDERATION, &["LocalStatus"]);
    observer.call_ok(proto::AttributeOwnershipAcquisitionIfAvailableRequest {
        object_instance: discovery.object_instance.clone(),
        desired_attributes: attributes.clone(),
        user_supplied_tag: Bytes::new(),
    });
    let grant: proto::AttributeOwnershipAcquisitionNotification = observer.expect();
    assert_eq!(grant.object_instance, discovery.object_instance);
    assert_eq!(grant.secured_attributes, attributes);
}

#[test]
fn subscribing_discovers_one_rti_owned_federation_instance() {
    let rti = TestRti::new();
    rti.create_federation("MOM", [file_module("Empty.xml", EMPTY_FOM)]);
    let (first, second) = (rti.join("MOM", "A"), rti.join("MOM", "B"));
    first.expect_no_callbacks();
    second.expect_no_callbacks();
    let class = first.subscribe(FEDERATION, &["HLAfederationName"]);
    let discovery: proto::DiscoverObjectInstance = first.expect();
    assert_eq!(class_of(&discovery.object_class), class);
    let instance = instance_of(&discovery.object_instance);
    first.call_ok(proto::NormalizeObjectInstanceHandleRequest { object_instance: Some(instance.to_proto()) });
    assert_ne!(federate_of(&discovery.producing_federate), first.handle);
    second.expect_no_callbacks();
    second.subscribe(FEDERATION, &["HLAfederationName"]);
    let also: proto::DiscoverObjectInstance = second.expect();
    assert_eq!(also, discovery);
    first.subscribe(FEDERATION, &["HLAfederationName"]);
    first.expect_no_callbacks();

    let name = first.attribute(class, "HLAfederationName");
    first.call_ok(proto::QueryAttributeOwnershipRequest {
        object_instance: Some(instance.to_proto()),
        attributes: Some(attributes([name.0])),
    });
    let ownership: proto::AttributeIsOwnedByRti = first.expect();
    assert_eq!(ownership.object_instance, Some(instance.to_proto()));
    assert_eq!(ownership.attributes, Some(attributes([name.0])));
}

/// The Delay Subscription Evaluation switch (8.1.8) holds for the updates of the MOM object instances
/// too: 11.4.1 makes no exception for the RTI. Two time-constrained federates queue the receive-order
/// reflection (8.1.6); one subscribes and discovers the instance only after the update is generated.
#[test]
fn a_queued_mom_reflection_follows_the_delay_subscription_evaluation_switch() {
    for enabled in [false, true] {
        let fom = format!(
            r#"<objectModel xmlns="http://standards.ieee.org/IEEE1516-2025"><switches><delaySubscriptionEvaluation isEnabled="{enabled}"/></switches></objectModel>"#
        );
        let rti = TestRti::new();
        rti.create_federation("MOM", [file_module("Switch.xml", fom)]);
        let (requester, early, late) = (rti.join("MOM", "R"), rti.join("MOM", "E"), rti.join("MOM", "L"));
        for observer in [&early, &late] {
            observer.call_ok(proto::EnableTimeConstrainedRequest {});
            let _: proto::TimeConstrainedEnabled = observer.expect();
        }
        let class = requester.subscribe(FEDERATION, &["HLAfederationName"]);
        let discovery: proto::DiscoverObjectInstance = requester.expect();
        early.subscribe(FEDERATION, &["HLAfederationName"]);
        assert_eq!(early.expect::<proto::DiscoverObjectInstance>(), discovery);
        let name = requester.attribute(class, "HLAfederationName");

        requester.call_ok(proto::RequestInstanceAttributeValueUpdateRequest {
            object_instance: discovery.object_instance.clone(),
            attributes: Some(attributes([name.0])),
            user_supplied_tag: Bytes::new(),
        });
        let reflected = |update: proto::ReflectAttributeValues| {
            assert_eq!(update.object_instance, discovery.object_instance);
            let values = attribute_values_of(update.attribute_values.as_ref().unwrap());
            assert_eq!(values.keys().copied().collect::<Vec<_>>(), [name]);
        };
        reflected(requester.expect());
        early.expect_no_callbacks();
        late.expect_no_callbacks();
        late.subscribe(FEDERATION, &["HLAfederationName"]);
        assert_eq!(late.expect::<proto::DiscoverObjectInstance>(), discovery);

        // Asynchronous delivery hands over the queued receive-order messages (8.15).
        for observer in [&early, &late] {
            observer.call_ok(proto::EnableAsynchronousDeliveryRequest {});
        }
        // Subscribed when the update was generated: reflected whatever the switch.
        reflected(early.expect());
        // Subscribed only before delivery: the switch decides (8.1.8).
        if enabled {
            reflected(late.expect());
        } else {
            late.expect_no_callbacks();
        }
    }
}

#[test]
fn restoring_a_federation_preserves_mom_objects_and_their_normalized_handles() {
    let rti = TestRti::new();
    rti.create_federation("MOM", [file_module("Empty.xml", EMPTY_FOM)]);
    let (observer, member) = (rti.join("MOM", "Observer"), rti.join("MOM", "Member"));
    let class = observer.subscribe(FEDERATION, &["HLAfederationName"]);
    let discovery: proto::DiscoverObjectInstance = observer.expect();
    let handle = discovery.object_instance;
    let point = || {
        observer
            .call_ok(proto::NormalizeObjectInstanceHandleRequest { object_instance: handle.clone() })
            .result
    };
    let before = point();
    om::save_federation(&[&observer, &member], "MOM objects");
    observer.call_ok(proto::LocalDeleteObjectInstanceRequest { object_instance: handle.clone() });
    om::restore_federation(&[&observer, &member], "MOM objects");
    assert_eq!(point(), before);
    let attr = observer.attribute(class, "HLAfederationName");
    observer.call_ok(proto::QueryAttributeOwnershipRequest {
        object_instance: handle.clone(),
        attributes: Some(attributes([attr.0])),
    });
    let ownership: proto::AttributeIsOwnedByRti = observer.expect();
    assert_eq!(ownership.object_instance, handle);
}

#[test]
fn federate_instances_follow_explicit_and_lost_membership() {
    let rti = TestRti::new();
    rti.create_federation("MOM", [file_module("Empty.xml", EMPTY_FOM)]);
    let (observer, initial) = (rti.join("MOM", "A"), rti.join("MOM", "B"));
    let class = observer.subscribe(FEDERATE, &["HLAfederateName"]);
    let previous: Vec<proto::DiscoverObjectInstance> = observer.take();
    assert_eq!(previous.len(), 2, "one for each joined federate, including the observer");
    assert!(previous.iter().all(|d| d.object_class == Some(class.to_proto())));
    assert_ne!(previous[0].object_instance, previous[1].object_instance);
    initial.expect_no_callbacks();

    let departing = rti.join("MOM", "Visitor");
    let discovery: proto::DiscoverObjectInstance = observer.expect();
    assert_eq!(discovery.object_class, Some(class.to_proto()));
    assert!(!previous.contains(&discovery));
    let normalize =
        || proto::NormalizeObjectInstanceHandleRequest { object_instance: discovery.object_instance.clone() };
    let point = observer.call_ok(normalize()).result;
    departing.resign(proto::ResignAction::NoAction);
    let removal: proto::RemoveObjectInstance = observer.expect();
    assert_eq!(removal.object_instance, discovery.object_instance);
    assert_eq!(removal.producing_federate, discovery.producing_federate);
    assert!(removal.user_supplied_tag.is_empty());
    assert_eq!(observer.call_ok(normalize()).result, point, "normalize past MOM instances too");
    observer.expect_exception(
        proto::NormalizeObjectInstanceHandleRequest {
            object_instance: Some(ObjectInstanceHandle(u64::MAX).to_proto()),
        },
        ExceptionKind::InvalidObjectInstanceHandle,
    );
    observer.expect_exception(
        proto::GetKnownObjectClassHandleRequest { object_instance: discovery.object_instance.clone() },
        ExceptionKind::ObjectInstanceNotKnown,
    );

    let lost = rti.join("MOM", "Visitor");
    let discovery2: proto::DiscoverObjectInstance = observer.expect();
    assert_ne!(discovery2.object_instance, discovery.object_instance);
    lost.lose("lost");
    let removal2: proto::RemoveObjectInstance = observer.expect();
    assert_eq!(removal2.object_instance, discovery2.object_instance);

    let late = rti.join("MOM", "Late");
    let late_instance: proto::DiscoverObjectInstance = observer.expect();
    late.subscribe(FEDERATE, &["HLAfederateName"]);
    assert_eq!(late.take::<proto::DiscoverObjectInstance>(), [previous, vec![late_instance]].concat());
}

fn federate_dimension(f: &TestFederate) -> DimensionHandle {
    handle_of(
        f.call_ok(proto::GetDimensionHandleRequest { dimension_name: "HLAfederate".into() }).result.as_ref(),
    )
}

fn normalized_federate(f: &TestFederate, subject: &TestFederate) -> u32 {
    f.call_ok(proto::NormalizeFederateHandleRequest { federate: Some(subject.handle.to_proto()) }).result
}

fn point_region(f: &TestFederate, dimension: DimensionHandle, point: u32) -> RegionHandle {
    let result =
        f.call_ok(proto::CreateRegionRequest { dimensions: Some(convert::encode_handle_set([dimension])) });
    let region = handle_of(result.result.as_ref());
    set_point(f, dimension, region, point);
    commit_region(f, region);
    region
}

fn set_point(f: &TestFederate, dimension: DimensionHandle, region: RegionHandle, point: u32) {
    f.call_ok(proto::SetRangeBoundsRequest {
        region: Some(region.to_proto()),
        dimension: Some(dimension.to_proto()),
        range_bounds: Some(range(point, point.checked_add(1).unwrap())),
    });
}

fn commit_region(f: &TestFederate, region: RegionHandle) {
    f.call_ok(proto::CommitRegionModificationsRequest {
        regions: Some(convert::encode_handle_set([region])),
    });
}

fn region_pairs(
    attrs: &[AttributeHandle],
    region: RegionHandle,
) -> Option<proto::AttributeSetRegionSetPairList> {
    Some(convert::encode_attribute_region_pairs([(
        attrs.iter().copied().collect(),
        BTreeSet::from([region]),
    )]))
}

fn subscribe_mom_region(
    f: &TestFederate,
    class: ObjectClassHandle,
    attrs: &[AttributeHandle],
    region: RegionHandle,
) {
    f.call_ok(proto::SubscribeObjectClassAttributesWithRegionsRequest {
        object_class: Some(class.to_proto()),
        attributes_and_regions: region_pairs(attrs, region),
        active: true,
    });
}

#[test]
fn federate_point_controls_discovery_and_scope_on_committed_range_changes() {
    let rti = TestRti::new();
    rti.create_federation("MOM", [file_module("Empty.xml", EMPTY_FOM)]);
    let (matching, other, member) =
        (rti.join("MOM", "Matching"), rti.join("MOM", "Other"), rti.join("MOM", "Member"));
    let dim = federate_dimension(&matching);
    let member_point = normalized_federate(&matching, &member);
    let other_point = normalized_federate(&other, &other);
    assert_ne!(member_point, other_point);
    let region = point_region(&matching, dim, member_point);
    let other_region = point_region(&other, dim, other_point);
    let class = matching.object_class(FEDERATE);
    let name = matching.attribute(class, "HLAfederateName");
    subscribe_mom_region(&matching, class, &[name], region);
    let member_object: proto::DiscoverObjectInstance = matching.expect();
    subscribe_mom_region(&other, class, &[name], other_region);
    let other_object: proto::DiscoverObjectInstance = other.expect();
    assert_ne!(member_object.object_instance, other_object.object_instance);

    let _advisories = show_object_advisories();
    matching.call_ok(proto::SetAttributeScopeAdvisorySwitchRequest { value: true });
    set_point(&matching, dim, region, other_point);
    matching.expect_no_callbacks();
    commit_region(&matching, region);
    let callbacks = matching.callbacks();
    let [
        Callback::DiscoverObjectInstance(new),
        Callback::AttributesInScope(entered),
        Callback::AttributesOutOfScope(left),
    ] = callbacks.as_slice()
    else {
        panic!("expected discovery of the other object, then both scope changes; got {callbacks:?}");
    };
    assert_eq!(new, &other_object);
    assert_eq!(entered.object_instance, other_object.object_instance);
    assert_eq!(left.object_instance, member_object.object_instance);
    assert_eq!(entered.attributes, Some(attributes([name.0])));
    assert_eq!(left.attributes, entered.attributes);
    other.expect_no_callbacks();
    member.resign(proto::ResignAction::NoAction);
    assert_eq!(
        matching.expect::<proto::RemoveObjectInstance>().object_instance,
        member_object.object_instance
    );
    other.expect_no_callbacks();
}

#[test]
fn federate_point_routes_explicit_and_queued_reflections_across_restore() {
    let rti = TestRti::new();
    rti.create_federation("MOM", [file_module("Empty.xml", EMPTY_FOM)]);
    let (ordinary, matching, other, member) = (
        rti.join("MOM", "Ordinary"),
        rti.join("MOM", "Matching"),
        rti.join("MOM", "Other"),
        rti.join("MOM", "Mémber"),
    );
    let dim = federate_dimension(&matching);
    let point = normalized_federate(&matching, &member);
    let other_point = normalized_federate(&other, &other);
    let region = point_region(&matching, dim, point);
    let other_region = point_region(&other, dim, other_point);
    let fields = ["HLAfederateName", "HLAfederateHandle", "HLAupdatesSent"];
    let class = ordinary.subscribe(FEDERATE, &fields);
    let discoveries = ordinary.take::<proto::DiscoverObjectInstance>();
    assert_eq!(discoveries.len(), 4);
    let attrs = fields.map(|field| ordinary.attribute(class, field));
    subscribe_mom_region(&matching, class, &attrs, region);
    let target: proto::DiscoverObjectInstance = matching.expect();
    subscribe_mom_region(&other, class, &attrs, other_region);
    let other_object: proto::DiscoverObjectInstance = other.expect();
    assert_ne!(target.object_instance, other_object.object_instance);
    matching.call_ok(proto::SetConveyRegionDesignatorSetsSwitchRequest { value: true });

    let codec = FomCodec::new(&microrti_fom::Fdd::with_standard_mim()).unwrap();
    let extent = BTreeMap::from([(dim, convert::Range::new(point, point + 1).unwrap())]);
    let check = |update: proto::ReflectAttributeValues, conveys: bool| {
        assert_eq!(update.object_instance, target.object_instance);
        assert_eq!(update.producing_federate, target.producing_federate);
        assert!(update.user_supplied_tag.is_empty());
        let values = attribute_values_of(update.attribute_values.as_ref().unwrap());
        assert_eq!(values.len(), 3);
        // The member has not updated anything: HLAupdatesSent is the HLAcount 0 (Table 8).
        assert_eq!(codec.decode("HLAcount", &values[&attrs[2]]).unwrap(), Value::integer(0));
        assert_eq!(codec.decode("HLAunicodeString", &values[&attrs[0]]).unwrap(), Value::string("Mémber"));
        assert_eq!(
            codec.decode("HLAfederateHandle", &values[&attrs[1]]).unwrap(),
            Value::handle(member.handle.encode().to_vec()),
        );
        if conveys {
            let sent = update.optional_sent_regions.unwrap();
            assert_eq!(convert::decode_conveyed_region_set(&sent), Some(BTreeSet::from([extent.clone()])));
        } else {
            assert!(update.optional_sent_regions.is_none());
        }
    };
    matching.call_ok(proto::RequestAttributeValueUpdateWithRegionsRequest {
        object_class: Some(class.to_proto()),
        attributes_and_regions: region_pairs(&attrs, region),
        user_supplied_tag: bytes("do not echo"),
    });
    check(matching.expect(), true);
    check(ordinary.expect(), false);
    other.expect_no_callbacks();
    member.expect_no_callbacks();

    let participants = [&ordinary, &matching, &other, &member];
    om::save_federation(&participants, "MOM regions");
    let constrain = || {
        matching.call_ok(proto::EnableTimeConstrainedRequest {});
        matching.expect::<proto::TimeConstrainedEnabled>();
    };
    constrain();
    let refresh = || {
        ordinary.call_ok(proto::RequestInstanceAttributeValueUpdateRequest {
            object_instance: target.object_instance.clone(),
            attributes: Some(convert::encode_handle_set(attrs)),
            user_supplied_tag: bytes("do not echo"),
        })
    };
    refresh();
    check(ordinary.expect(), false);
    matching.expect_no_callbacks(); // receive-order reflection waits behind time constraint

    set_point(&matching, dim, region, other_point);
    commit_region(&matching, region);
    assert_eq!(matching.expect::<proto::DiscoverObjectInstance>(), other_object);
    let flush = || matching.call_ok(proto::EnableAsynchronousDeliveryRequest {});
    flush();
    matching.expect_no_callbacks(); // queued update now misses; the object is still known
    refresh();
    check(ordinary.expect(), false);
    matching.expect_no_callbacks(); // the current range does not match at send time either
    other.expect_no_callbacks();

    om::restore_federation(&participants, "MOM regions");
    constrain();
    refresh();
    check(ordinary.expect(), false);
    matching.expect_no_callbacks();
    flush();
    check(matching.expect(), true);
    other.expect_no_callbacks();
}

/// Snapshot format 5 and later: one restore brings back the MOM objects, the point region routing of the
/// HLAfederate attributes (11.4.1 h) and an ownership negotiation that was pending on a MOM object.
#[test]
fn restore_combines_mom_objects_point_regions_and_a_pending_negotiation() {
    let rti = TestRti::new();
    rti.create_federation("MOM", [file_module("Extension.xml", EXTENSION_FOM)]);
    let (owner, acquirer, member) =
        (rti.join("MOM", "Owner"), rti.join("MOM", "Acquirer"), rti.join("MOM", "Member"));

    // A negotiation on the FOM extension attribute of the HLAfederation object: owned, then requested.
    let federation = owner.subscribe(FEDERATION, &["HLAfederationName", "LocalStatus"]);
    let federation_object = owner.expect::<proto::DiscoverObjectInstance>().object_instance;
    let status = Some(attributes([owner.attribute(federation, "LocalStatus").0]));
    owner.publish(FEDERATION, &["LocalStatus"]);
    owner.call_ok(proto::AttributeOwnershipAcquisitionIfAvailableRequest {
        object_instance: federation_object.clone(),
        desired_attributes: status.clone(),
        user_supplied_tag: Bytes::new(),
    });
    let _: proto::AttributeOwnershipAcquisitionNotification = owner.expect();
    acquirer.subscribe(FEDERATION, &["HLAfederationName", "LocalStatus"]);
    assert_eq!(acquirer.expect::<proto::DiscoverObjectInstance>().object_instance, federation_object);
    acquirer.publish(FEDERATION, &["LocalStatus"]);
    acquirer.call_ok(proto::AttributeOwnershipAcquisitionRequest {
        object_instance: federation_object.clone(),
        desired_attributes: status.clone(),
        user_supplied_tag: bytes("before save"),
    });
    let _: proto::RequestAttributeOwnershipRelease = owner.expect();

    // A region subscription at the point of the member's HLAfederate object.
    let dim = federate_dimension(&acquirer);
    let point = normalized_federate(&acquirer, &member);
    let own_point = normalized_federate(&acquirer, &acquirer);
    let region = point_region(&acquirer, dim, point);
    let class = acquirer.object_class(FEDERATE);
    let name = acquirer.attribute(class, "HLAfederateName");
    subscribe_mom_region(&acquirer, class, &[name], region);
    let member_object = acquirer.expect::<proto::DiscoverObjectInstance>().object_instance;
    acquirer.call_ok(proto::SetConveyRegionDesignatorSetsSwitchRequest { value: true });

    let participants = [&owner, &acquirer, &member];
    om::save_federation(&participants, "combined");
    // Undo all three after the save: the negotiation, the region bounds and the known objects.
    acquirer.call_ok(proto::CancelAttributeOwnershipAcquisitionRequest {
        object_instance: federation_object.clone(),
        attributes: status.clone(),
    });
    let _: proto::ConfirmAttributeOwnershipAcquisitionCancellation = acquirer.expect();
    set_point(&acquirer, dim, region, own_point);
    commit_region(&acquirer, region);
    let own_object = acquirer.expect::<proto::DiscoverObjectInstance>().object_instance;
    assert_ne!(own_object, member_object);
    om::restore_federation(&participants, "combined");

    assert_eq!(normalized_federate(&acquirer, &member), point);
    acquirer.call_ok(proto::RequestAttributeValueUpdateWithRegionsRequest {
        object_class: Some(class.to_proto()),
        attributes_and_regions: region_pairs(&[name], region),
        user_supplied_tag: Bytes::new(),
    });
    let update: proto::ReflectAttributeValues = acquirer.expect();
    assert_eq!(update.object_instance, member_object);
    let values = attribute_values_of(update.attribute_values.as_ref().unwrap());
    let codec = FomCodec::new(&microrti_fom::Fdd::with_standard_mim()).unwrap();
    assert_eq!(codec.decode("HLAunicodeString", &values[&name]).unwrap(), Value::string("Member"));
    let extent = BTreeMap::from([(dim, convert::Range::new(point, point + 1).unwrap())]);
    let sent = update.optional_sent_regions.unwrap();
    assert_eq!(convert::decode_conveyed_region_set(&sent), Some(BTreeSet::from([extent])));
    acquirer.expect_no_callbacks(); // its own HLAfederate object is outside the restored range
    owner.expect_no_callbacks();

    owner.call_ok(proto::AttributeOwnershipDivestitureIfWantedRequest {
        object_instance: federation_object.clone(),
        attributes: status.clone(),
        user_supplied_tag: bytes("after restore"),
    });
    let acquired: proto::AttributeOwnershipAcquisitionNotification = acquirer.expect();
    assert_eq!(acquired.object_instance, federation_object);
    assert_eq!(acquired.secured_attributes, status);
}

#[test]
fn class_requests_route_only_implemented_subscribed_federation_identity() {
    let rti = TestRti::new();
    let name = "Fédération 水";
    rti.connect().call_ok(proto::CreateFederationExecutionWithMimAndTimeRequest {
        federation_name: name.into(),
        fom_modules: Some(module_set([file_module("Empty.xml", EMPTY_FOM)])),
        mim_module: Some(file_module("CustomMim.xml", microrti_fom::STANDARD_MIM_XML)),
        logical_time_implementation_name: "HLAinteger64Time".into(),
    });
    let (requester, all, one) = (rti.join(name, "requester"), rti.join(name, "all"), rti.join(name, "one"));
    let fields = [
        "HLAfederationName",
        "HLARTIversion",
        "HLAMIMdesignator",
        "HLAtimeImplementationName",
        "HLAlastSaveName",
    ];
    let class = all.subscribe(FEDERATION, &fields);
    let discovery: proto::DiscoverObjectInstance = all.expect();
    one.subscribe(FEDERATION, &fields[..1]);
    assert_eq!(one.expect::<proto::DiscoverObjectInstance>(), discovery);
    requester.call_ok(proto::RequestClassAttributeValueUpdateRequest {
        object_class: Some(class.to_proto()),
        attributes: Some(all.attribute_set(class, &fields)),
        user_supplied_tag: bytes("MOM must not echo this"),
    });
    requester.expect_no_callbacks();

    let codec = FomCodec::new(&microrti_fom::Fdd::with_standard_mim()).unwrap();
    let decode = |f: &TestFederate| {
        let update: proto::ReflectAttributeValues = f.expect();
        assert_eq!(update.object_instance, discovery.object_instance);
        assert_eq!(update.producing_federate, discovery.producing_federate);
        assert!(update.user_supplied_tag.is_empty());
        attribute_values_of(update.attribute_values.as_ref().unwrap())
            .into_iter()
            .map(|(id, data)| (id, codec.decode("HLAunicodeString", &data).unwrap()))
            .collect::<BTreeMap<_, _>>()
    };
    assert_eq!(
        decode(&all),
        BTreeMap::from([
            (all.attribute(class, fields[0]), Value::string(name)),
            (all.attribute(class, fields[1]), Value::string(env!("CARGO_PKG_VERSION"))),
            (all.attribute(class, fields[2]), Value::string("CustomMim.xml")),
            (all.attribute(class, fields[3]), Value::string("HLAinteger64Time")),
            // No federation save has succeeded yet: the name is empty (Table 19).
            (all.attribute(class, fields[4]), Value::string("")),
        ]),
    );
    assert_eq!(decode(&one), BTreeMap::from([(all.attribute(class, fields[0]), Value::string(name))]));
}

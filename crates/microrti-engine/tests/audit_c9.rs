//! Audit of clause 9 (data distribution management) against IEEE 1516.1-2025, through the public API.
//!
//! One test per service alternative of 9.2 to 9.13: the normal case and every exception of the clause,
//! each named next to the request it is raised for, in the precedence order of the exception list
//! (1.5: of the exceptions whose conditions are met, the one listed last is raised). The tests at the
//! end are about the rules of 9.1 that no single service owns.
//!
//! `tests/ddm.rs` holds the larger scenarios (routing matrices, conveyed regions, save and restore).

use crate::common;

use common::*;

/// Object classes `Track` (dimensions X, Y; attributes Position, Speed, Label), `Track.AirTrack` (adds
/// Level and Altitude), `Note` (no dimension), `Tagged` (Tag and X); interaction classes `Event` (X),
/// `Event.Alarm` (adds Y), `Notice` (none), `Report` (Tag). X and Y are [0, 100) and whole when
/// unspecified, Level is [0, 10) and [3, 4) when unspecified, Tag is [0, 50) and excluded when
/// unspecified. Update rate `Slow`.
const DDM_FOM: &str = include_str!("data/DdmFOM.xml");

const REPORTS: &str = "HLAmanager.HLAfederate.HLAreport.HLAreportServiceInvocation";

// ---------------------------------------------------------------------------------------------------
// helpers

/// Federates "A", "B", "C"... joined to a federation execution with the DDM test FOM.
fn federation<const N: usize>(rti: &TestRti) -> [TestFederate; N] {
    rti.create_federation("F", [file_module("DdmFOM.xml", DDM_FOM)]);
    std::array::from_fn(|index| {
        let letter = char::from(b'A' + u8::try_from(index).expect("few federates"));
        rti.join("F", &letter.to_string())
    })
}

fn dim(f: &TestFederate, name: &str) -> DimensionHandle {
    handle_of(f.call_ok(proto::GetDimensionHandleRequest { dimension_name: name.to_owned() }).result.as_ref())
}

fn dimension_set(f: &TestFederate, names: &[&str]) -> Option<proto::DimensionHandleSet> {
    Some(convert::encode_handle_set(names.iter().map(|name| dim(f, name))))
}

/// Create Region (9.2): a region template.
#[track_caller]
fn template(f: &TestFederate, dimensions: &[&str]) -> RegionHandle {
    let dimensions = dimension_set(f, dimensions);
    handle_of(f.call_ok(proto::CreateRegionRequest { dimensions }).result.as_ref())
}

/// Set Range Bounds (10.28).
#[track_caller]
fn set_bounds(f: &TestFederate, region: RegionHandle, dimension: &str, lower: u32, upper: u32) {
    f.call_ok(proto::SetRangeBoundsRequest {
        region: Some(region.to_proto()),
        dimension: Some(dim(f, dimension).to_proto()),
        range_bounds: Some(range(lower, upper)),
    });
}

/// Get Range Bounds (10.27).
#[track_caller]
fn bounds(f: &TestFederate, region: RegionHandle, dimension: &str) -> (u32, u32) {
    let request = proto::GetRangeBoundsRequest {
        region: Some(region.to_proto()),
        dimension: Some(dim(f, dimension).to_proto()),
    };
    let result = f.call_ok(request).result.expect("range bounds");
    (result.lower, result.upper)
}

fn region_set(regions: &[RegionHandle]) -> Option<proto::RegionHandleSet> {
    Some(convert::encode_handle_set(regions.iter().copied()))
}

/// Commit Region Modifications (9.3).
#[track_caller]
fn commit(f: &TestFederate, regions: &[RegionHandle]) {
    f.call_ok(proto::CommitRegionModificationsRequest { regions: region_set(regions) });
}

/// A region specification: Create Region, Set Range Bounds for every range, Commit Region
/// Modifications (9.1.3.1 a).
#[track_caller]
fn spec(f: &TestFederate, ranges: &[(&str, u32, u32)]) -> RegionHandle {
    let names: Vec<&str> = ranges.iter().map(|(name, _, _)| *name).collect();
    let region = template(f, &names);
    for (name, lower, upper) in ranges {
        set_bounds(f, region, name, *lower, *upper);
    }
    commit(f, &[region]);
    region
}

/// A collection of attribute set / region set pairs.
fn pairs(list: &[(&[AttributeHandle], &[RegionHandle])]) -> Option<proto::AttributeSetRegionSetPairList> {
    Some(convert::encode_attribute_region_pairs(list.iter().map(|(attributes, regions)| {
        (attributes.iter().copied().collect(), regions.iter().copied().collect())
    })))
}

fn malformed_region() -> proto::RegionHandle {
    proto::RegionHandle { data: bytes([1, 2, 3]) }
}

/// The object instances `f` discovered since the last look; it got no other callback.
#[track_caller]
fn discovered(f: &TestFederate) -> Vec<ObjectInstanceHandle> {
    f.take::<proto::DiscoverObjectInstance>().iter().map(|d| instance_of(&d.object_instance)).collect()
}

/// All attribute values reflected at `f` since the last look; it got no other callback.
#[track_caller]
fn reflected(f: &TestFederate) -> BTreeMap<AttributeHandle, String> {
    let callbacks = f.take::<proto::ReflectAttributeValues>();
    callbacks.iter().flat_map(|reflect| values_of(&reflect.attribute_values)).collect()
}

/// The user-supplied tags of the interactions `f` received since the last look; no other callback.
#[track_caller]
fn received(f: &TestFederate) -> Vec<String> {
    let callbacks = f.take::<proto::ReceiveInteraction>();
    callbacks.iter().map(|r| String::from_utf8_lossy(&r.user_supplied_tag).into_owned()).collect()
}

fn values(list: &[(AttributeHandle, &str)]) -> BTreeMap<AttributeHandle, String> {
    list.iter().map(|(attribute, value)| (*attribute, (*value).to_owned())).collect()
}

/// Subscribe Object Class Attributes With Regions (9.8), actively.
#[track_caller]
fn subscribe_with(
    f: &TestFederate,
    class: ObjectClassHandle,
    list: &[(&[AttributeHandle], &[RegionHandle])],
) {
    f.call_ok(proto::SubscribeObjectClassAttributesWithRegionsRequest {
        object_class: Some(class.to_proto()),
        attributes_and_regions: pairs(list),
        active: true,
    });
}

/// Federates A, B and C; A publishes Position and Speed of `Track` (not Label) and all four attributes
/// of `Track.AirTrack`.
struct Tracks {
    a: TestFederate,
    b: TestFederate,
    c: TestFederate,
    track: ObjectClassHandle,
    air_track: ObjectClassHandle,
    position: AttributeHandle,
    speed: AttributeHandle,
    label: AttributeHandle,
    altitude: AttributeHandle,
}

fn tracks(rti: &TestRti) -> Tracks {
    let [a, b, c] = federation(rti);
    let track = a.publish("Track", &["Position", "Speed"]);
    let air_track = a.publish("Track.AirTrack", &["Position", "Speed", "Label", "Altitude"]);
    let (position, speed) = (a.attribute(track, "Position"), a.attribute(track, "Speed"));
    let (label, altitude) = (a.attribute(track, "Label"), a.attribute(air_track, "Altitude"));
    Tracks { a, b, c, track, air_track, position, speed, label, altitude }
}

/// The region arguments that every service of 9.5 to 9.13 refuses, made for the federates of
/// [`tracks`] or of a test about interactions.
struct BadRegions {
    /// A region specification of the caller with the dimension Level, which only `Track.AirTrack` has.
    level: RegionHandle,
    /// A region specification of the caller with the dimension Tag, which no `Event` class has.
    tag: RegionHandle,
    /// A region specification of another federate.
    foreign: RegionHandle,
    /// A region template of the caller: bounds set but never committed.
    template: RegionHandle,
    /// No region has this designator.
    unknown: RegionHandle,
}

fn bad_regions(caller: &TestFederate, other: &TestFederate) -> BadRegions {
    let pending = template(caller, &["X"]);
    set_bounds(caller, pending, "X", 0, 10);
    BadRegions {
        level: spec(caller, &[("Level", 0, 5)]),
        tag: spec(caller, &[("Tag", 0, 5)]),
        foreign: spec(other, &[("X", 0, 10)]),
        template: pending,
        unknown: RegionHandle(999),
    }
}

// ---------------------------------------------------------------------------------------------------
// 9.2 Create Region

#[test]
fn create_region_9_2() {
    let rti = TestRti::new();
    let [a, b] = federation(&rti);

    // A region template with the specified dimensions, also with none (9.1.3.1 g).
    let dimensions = dimension_set(&a, &["X", "Level"]);
    let created = a.call_ok(proto::CreateRegionRequest { dimensions: dimensions.clone() });
    let region: RegionHandle = handle_of(created.result.as_ref());
    let listed = a.call_ok(proto::GetDimensionHandleSetRequest { region: Some(region.to_proto()) });
    assert_eq!(listed.result, dimensions);
    let empty = a.call_ok(proto::CreateRegionRequest { dimensions: dimension_set(&a, &[]) });
    let empty: RegionHandle = handle_of(empty.result.as_ref());
    assert_ne!(empty, region, "every region has its own designator");
    let other = b.call_ok(proto::CreateRegionRequest { dimensions: dimension_set(&b, &["X"]) });
    let other: RegionHandle = handle_of(other.result.as_ref());
    assert!(other != region && other != empty, "designators are unique in the federation execution");
    // It is a template: only a region specification can be used (9.1.3.1 a).
    let event = a.publish_interaction("Event");
    a.expect_exception(
        proto::SendInteractionWithRegionsRequest {
            interaction_class: Some(event.to_proto()),
            parameter_values: None,
            regions: region_set(&[empty]),
            user_supplied_tag: bytes("tag"),
        },
        ExceptionKind::InvalidRegion,
    );

    // 9.2.5 a: a designator that is no dimension of the FDD, alone or next to dimensions.
    for dimensions in [
        proto::DimensionHandleSet { dimension_handle: vec![dimension(9999)] },
        proto::DimensionHandleSet { dimension_handle: vec![dim(&a, "X").to_proto(), dimension(9999)] },
        proto::DimensionHandleSet { dimension_handle: vec![proto::DimensionHandle { data: bytes([1]) }] },
    ] {
        a.expect_exception(
            proto::CreateRegionRequest { dimensions: Some(dimensions) },
            ExceptionKind::InvalidDimensionHandle,
        );
    }
    // Nothing was created by the refused invocations: the next designator follows the last one.
    let next = template(&a, &["Y"]);
    assert_eq!(next.0, other.0 + 1);

    // 9.2.5 d: the federate is not a federation execution member.
    let outsider = rti.connect();
    outsider.expect_exception(
        proto::CreateRegionRequest { dimensions: None },
        ExceptionKind::FederateNotExecutionMember,
    );
}

// ---------------------------------------------------------------------------------------------------
// 9.3 Commit Region Modifications

#[test]
fn commit_region_modifications_9_3() {
    let rti = TestRti::new();
    let [a, b] = federation(&rti);
    let commit_request =
        |regions: &[RegionHandle]| proto::CommitRegionModificationsRequest { regions: region_set(regions) };

    // A template with bounds for all its dimensions becomes a region specification (9.1.3.1 a, e 1).
    let region = template(&a, &["X", "Y"]);
    set_bounds(&a, region, "X", 1, 2);
    // 9.1.3.1 h: bounds for only some dimensions; the bounds that were set stay pending.
    a.expect_exception(commit_request(&[region]), ExceptionKind::InvalidRegion);
    set_bounds(&a, region, "Y", 3, 4);
    set_bounds(&a, region, "Y", 5, 6);
    a.call_ok(commit_request(&[region]));
    // The most recent bounds of a dimension count (9.1.3.1, last paragraph).
    assert_eq!((bounds(&a, region, "X"), bounds(&a, region, "Y")), ((1, 2), (5, 6)));
    // A specification is modified by a later commit (9.1.3.1 e 2); a dimension without new bounds keeps
    // its range, and nothing changes before the commit.
    set_bounds(&a, region, "X", 7, 9);
    assert_eq!(bounds(&a, region, "X"), (1, 2));
    a.call_ok(commit_request(&[region]));
    assert_eq!((bounds(&a, region, "X"), bounds(&a, region, "Y")), ((7, 9), (5, 6)));
    // A region without dimensions needs the commit too, and an empty set of regions is accepted.
    let empty = template(&a, &[]);
    a.call_ok(commit_request(&[empty]));
    a.call_ok(commit_request(&[]));

    // 9.3.5 a: a region another federate created.
    let foreign = spec(&b, &[("X", 0, 10)]);
    set_bounds(&a, region, "X", 20, 30);
    a.expect_exception(commit_request(&[region, foreign]), ExceptionKind::RegionNotCreatedByThisFederate);
    // 9.3.5 b ranks above it: a region that does not exist, a template without bounds.
    let bare = template(&a, &["X"]);
    for invalid in [RegionHandle(999), bare] {
        a.expect_exception(commit_request(&[region, foreign, invalid]), ExceptionKind::InvalidRegion);
    }
    let malformed = proto::RegionHandleSet { region_handle: vec![malformed_region()] };
    a.expect_exception(
        proto::CommitRegionModificationsRequest { regions: Some(malformed) },
        ExceptionKind::InvalidRegion,
    );
    // The refused invocations committed nothing, not even the valid region of the set.
    assert_eq!(bounds(&a, region, "X"), (7, 9));
    a.call_ok(commit_request(&[region]));
    assert_eq!(bounds(&a, region, "X"), (20, 30));
}

/// 9.3.4 b and c: the realizations derived from a committed region specification follow it, on the
/// update side and on the subscription side.
#[test]
fn commit_region_modifications_moves_the_realizations_in_use() {
    let rti = TestRti::new();
    let Tracks { a, b, track, position, .. } = tracks(&rti);
    let update = spec(&a, &[("X", 0, 10)]);
    let wanted = spec(&b, &[("X", 50, 60)]);
    subscribe_with(&b, track, &[(&[position], &[wanted])]);
    let registered = a.call_ok(proto::RegisterObjectInstanceWithRegionsRequest {
        object_class: Some(track.to_proto()),
        attributes_and_regions: pairs(&[(&[position], &[update])]),
    });
    let instance = instance_of(&registered.result);
    b.expect_no_callbacks();

    // The update region moves into the subscription region: discovery, then reflection.
    set_bounds(&a, update, "X", 55, 56);
    a.update(instance, &[(position, "pending")], "");
    b.expect_no_callbacks();
    a.call_ok(proto::CommitRegionModificationsRequest { regions: region_set(&[update]) });
    assert_eq!(discovered(&b), [instance]);
    a.update(instance, &[(position, "p1")], "");
    assert_eq!(reflected(&b), values(&[(position, "p1")]));
    // The subscription region moves away.
    set_bounds(&b, wanted, "X", 80, 90);
    b.call_ok(proto::CommitRegionModificationsRequest { regions: region_set(&[wanted]) });
    a.update(instance, &[(position, "p2")], "");
    b.expect_no_callbacks();
}

// ---------------------------------------------------------------------------------------------------
// 9.4 Delete Region

#[test]
fn delete_region_9_4() {
    let rti = TestRti::new();
    let Tracks { a, b, c, track, position, speed, .. } = tracks(&rti);
    let delete = |region: RegionHandle| proto::DeleteRegionRequest { region: Some(region.to_proto()) };

    // A region template and a region specification can be deleted (9.1.1); the region is gone.
    let pending = template(&a, &["X"]);
    a.call_ok(delete(pending));
    let unused = spec(&a, &[("X", 0, 10)]);
    a.call_ok(delete(unused));
    for gone in [pending, unused] {
        a.expect_exception(delete(gone), ExceptionKind::InvalidRegion);
        a.expect_exception(
            proto::GetDimensionHandleSetRequest { region: Some(gone.to_proto()) },
            ExceptionKind::InvalidRegion,
        );
    }

    // 9.4.5 a: in use for update ...
    let update = spec(&a, &[("X", 0, 10)]);
    let registered = a.call_ok(proto::RegisterObjectInstanceWithRegionsRequest {
        object_class: Some(track.to_proto()),
        attributes_and_regions: pairs(&[(&[position], &[update])]),
    });
    let instance = instance_of(&registered.result);
    a.expect_exception(delete(update), ExceptionKind::RegionInUseForUpdateOrSubscription);
    // ... for subscription of a class attribute ...
    let wanted = spec(&b, &[("X", 0, 10)]);
    subscribe_with(&b, track, &[(&[position, speed], &[wanted])]);
    b.callbacks();
    b.expect_exception(delete(wanted), ExceptionKind::RegionInUseForUpdateOrSubscription);
    // ... for subscription of an interaction class.
    let event = c.interaction_class("Event");
    let heard = spec(&c, &[("X", 0, 10)]);
    c.call_ok(proto::SubscribeInteractionClassWithRegionsRequest {
        interaction_class: Some(event.to_proto()),
        active: true,
        regions: region_set(&[heard]),
    });
    c.expect_exception(delete(heard), ExceptionKind::RegionInUseForUpdateOrSubscription);

    // 9.4.5 b ranks above a: the region of another federate, used or not.
    a.expect_exception(delete(wanted), ExceptionKind::RegionNotCreatedByThisFederate);
    b.expect_exception(delete(update), ExceptionKind::RegionNotCreatedByThisFederate);
    // 9.4.5 c: no such region.
    a.expect_exception(delete(RegionHandle(999)), ExceptionKind::InvalidRegion);
    a.expect_exception(
        proto::DeleteRegionRequest { region: Some(malformed_region()) },
        ExceptionKind::InvalidRegion,
    );
    a.expect_exception(proto::DeleteRegionRequest { region: None }, ExceptionKind::InvalidRegion);

    // The region is free once every use of it has ended: a part of the subscription is not enough.
    let unsubscribe =
        |attributes: &[AttributeHandle]| proto::UnsubscribeObjectClassAttributesWithRegionsRequest {
            object_class: Some(track.to_proto()),
            attributes_and_regions: pairs(&[(attributes, &[wanted])]),
        };
    b.call_ok(unsubscribe(&[position]));
    b.expect_exception(delete(wanted), ExceptionKind::RegionInUseForUpdateOrSubscription);
    b.call_ok(unsubscribe(&[speed]));
    b.call_ok(delete(wanted));
    a.call_ok(proto::UnassociateRegionsForUpdatesRequest {
        object_instance: Some(instance.to_proto()),
        attributes_and_regions: pairs(&[(&[position], &[update])]),
    });
    a.call_ok(delete(update));
    c.call_ok(proto::UnsubscribeInteractionClassWithRegionsRequest {
        interaction_class: Some(event.to_proto()),
        regions: region_set(&[heard]),
    });
    c.call_ok(delete(heard));
}

// ---------------------------------------------------------------------------------------------------
// 9.5 Register Object Instance With Regions

#[test]
fn register_object_instance_with_regions_9_5() {
    let rti = TestRti::new();
    let Tracks { a, b, c, track, air_track, position, speed, label, altitude } = tracks(&rti);
    let register = |class: ObjectClassHandle, list: &[(&[AttributeHandle], &[RegionHandle])]| {
        proto::RegisterObjectInstanceWithRegionsRequest {
            object_class: Some(class.to_proto()),
            attributes_and_regions: pairs(list),
        }
    };
    let near = spec(&a, &[("X", 0, 10)]);
    let far = spec(&b, &[("X", 50, 60)]);
    subscribe_with(&b, air_track, &[(&[position, speed, label], &[far])]);
    c.subscribe("Track", &["Position"]);

    // Position uses the region; Speed is paired with an empty region set and Label is not supplied:
    // both use the default region (9.5), which overlaps every region with a dimension.
    let registered = a.call_ok(register(air_track, &[(&[position], &[near]), (&[speed], &[])]));
    let instance = instance_of(&registered.result);
    assert_eq!(discovered(&b), [instance]);
    assert_eq!(discovered(&c), [instance]);
    a.update(instance, &[(position, "p"), (speed, "s"), (label, "l")], "");
    assert_eq!(reflected(&b), values(&[(speed, "s"), (label, "l")]));
    assert_eq!(reflected(&c), values(&[(position, "p")]));
    // The federate owns what it publishes, as with Register Object Instance (9.5.4 b).
    let name = a.call_ok(proto::GetObjectInstanceNameRequest { object_instance: Some(instance.to_proto()) });
    assert!(!name.result.is_empty(), "the RTI created a name");

    let bad = bad_regions(&a, &b);
    // 9.5.5 c: Level is no available dimension of Track. A region that is paired with no attribute
    // makes no (attribute, region) pair and has no context (9.1.1 g).
    a.expect_exception(
        register(track, &[(&[position], &[near, bad.level])]),
        ExceptionKind::InvalidRegionContext,
    );
    a.call_ok(register(track, &[(&[], &[bad.level])]));
    a.call_ok(register(air_track, &[(&[position], &[bad.level])]));
    // 9.5.5 d ranks above c, e above d.
    a.expect_exception(
        register(track, &[(&[position], &[bad.level, bad.foreign])]),
        ExceptionKind::RegionNotCreatedByThisFederate,
    );
    for invalid in [bad.unknown, bad.template] {
        a.expect_exception(
            register(track, &[(&[position], &[bad.level, bad.foreign]), (&[], &[invalid])]),
            ExceptionKind::InvalidRegion,
        );
    }
    // 9.5.5 f: A does not publish Label of Track.
    a.expect_exception(
        register(track, &[(&[position, label], &[bad.unknown])]),
        ExceptionKind::AttributeNotPublished,
    );
    // 9.5.5 g: B publishes nothing.
    b.expect_exception(
        register(track, &[(&[position, label], &[bad.unknown])]),
        ExceptionKind::ObjectClassNotPublished,
    );
    // 9.5.5 h: Altitude is an attribute of the subclass only.
    for undefined in [altitude, AttributeHandle(9999)] {
        b.expect_exception(
            register(track, &[(&[position, undefined], &[bad.unknown])]),
            ExceptionKind::AttributeNotDefined,
        );
    }
    // 9.5.5 i.
    for class in [Some(object_class(9999)), None] {
        let request = proto::RegisterObjectInstanceWithRegionsRequest {
            object_class: class,
            ..register(track, &[(&[AttributeHandle(9999)], &[bad.unknown])])
        };
        b.expect_exception(request, ExceptionKind::ObjectClassNotDefined);
    }
    // No refused invocation registered anything.
    assert_eq!(discovered(&c).len(), 2, "the two registrations that succeeded");
    b.callbacks();
}

#[test]
fn register_object_instance_with_name_and_regions_9_5() {
    let rti = TestRti::new();
    let Tracks { a, b, c, track, position, label, altitude, .. } = tracks(&rti);
    let register =
        |name: &str, class: ObjectClassHandle, attributes: &[AttributeHandle], regions: &[RegionHandle]| {
            proto::RegisterObjectInstanceWithNameAndRegionsRequest {
                object_class: Some(class.to_proto()),
                attributes_and_regions: pairs(&[(attributes, regions)]),
                object_instance_name: name.to_owned(),
            }
        };
    let reserve = |f: &TestFederate, name: &str| {
        f.call_ok(proto::ReserveObjectInstanceNameRequest { object_instance_name: name.to_owned() });
        let reserved: proto::ObjectInstanceNameReservationSucceeded = f.expect();
        assert_eq!(reserved.object_instance_name, name);
    };
    let near = spec(&a, &[("X", 0, 10)]);
    let far = spec(&c, &[("X", 50, 60)]);
    subscribe_with(&c, track, &[(&[position], &[far])]);

    // The reserved name is the name of the object instance (9.5.4 d), and the region is in use.
    reserve(&a, "first");
    let registered = a.call_ok(register("first", track, &[position], &[near]));
    let instance = instance_of(&registered.result);
    let name = a.call_ok(proto::GetObjectInstanceNameRequest { object_instance: Some(instance.to_proto()) });
    assert_eq!(name.result, "first");
    c.expect_no_callbacks();
    a.expect_exception(
        proto::DeleteRegionRequest { region: Some(near.to_proto()) },
        ExceptionKind::RegionInUseForUpdateOrSubscription,
    );

    // 9.5.5 a: the name belongs to an object instance already.
    a.expect_exception(
        register("first", track, &[position], &[near]),
        ExceptionKind::ObjectInstanceNameInUse,
    );
    // 9.5.5 b: a name nobody reserved, a name another federate reserved.
    reserve(&b, "of B");
    for name in ["free", "of B"] {
        a.expect_exception(
            register(name, track, &[position], &[near]),
            ExceptionKind::ObjectInstanceNameNotReserved,
        );
    }
    // The exceptions for the name have the lowest precedence: 9.5.5 c to i rank above.
    let bad = bad_regions(&a, &b);
    reserve(&a, "second");
    for name in ["first", "free", "second"] {
        a.expect_exception(
            register(name, track, &[position], &[bad.level]),
            ExceptionKind::InvalidRegionContext,
        );
        a.expect_exception(
            register(name, track, &[position], &[bad.level, bad.foreign]),
            ExceptionKind::RegionNotCreatedByThisFederate,
        );
        for invalid in [bad.unknown, bad.template] {
            a.expect_exception(
                register(name, track, &[position], &[bad.level, bad.foreign, invalid]),
                ExceptionKind::InvalidRegion,
            );
        }
        a.expect_exception(
            register(name, track, &[position, label], &[bad.unknown]),
            ExceptionKind::AttributeNotPublished,
        );
        b.expect_exception(
            register(name, track, &[position, label], &[bad.unknown]),
            ExceptionKind::ObjectClassNotPublished,
        );
        b.expect_exception(
            register(name, track, &[position, altitude], &[bad.unknown]),
            ExceptionKind::AttributeNotDefined,
        );
        let request = proto::RegisterObjectInstanceWithNameAndRegionsRequest {
            object_class: Some(object_class(9999)),
            ..register(name, track, &[AttributeHandle(9999)], &[bad.unknown])
        };
        b.expect_exception(request, ExceptionKind::ObjectClassNotDefined);
    }
    // The refused invocations did not use up the reservation.
    a.call_ok(register("second", track, &[position], &[near]));
    c.expect_no_callbacks();
}

// ---------------------------------------------------------------------------------------------------
// 9.6 Associate Regions For Updates, 9.7 Unassociate Regions For Updates

#[test]
fn associate_regions_for_updates_9_6() {
    let rti = TestRti::new();
    let Tracks { a, b, c, track, position, speed, altitude, .. } = tracks(&rti);
    let associate = |instance: ObjectInstanceHandle, list: &[(&[AttributeHandle], &[RegionHandle])]| {
        proto::AssociateRegionsForUpdatesRequest {
            object_instance: Some(instance.to_proto()),
            attributes_and_regions: pairs(list),
        }
    };
    let far = spec(&c, &[("X", 50, 60)]);
    subscribe_with(&c, track, &[(&[position, speed], &[far])]);
    let instance = a.register("Track");
    assert_eq!(discovered(&c), [instance], "the default region is used for update");
    let near = spec(&a, &[("X", 0, 10)]);
    let inside = spec(&a, &[("X", 55, 56)]);

    // The region replaces the default region for Position; Speed keeps it (9.6).
    a.call_ok(associate(instance, &[(&[position], &[near])]));
    a.update(instance, &[(position, "p1"), (speed, "s1")], "");
    assert_eq!(reflected(&c), values(&[(speed, "s1")]));
    // More regions are added to the update region set; a region that is associated changes nothing.
    a.call_ok(associate(instance, &[(&[position], &[near, inside])]));
    a.update(instance, &[(position, "p2")], "");
    assert_eq!(reflected(&c), values(&[(position, "p2")]));
    // An empty region set adds no association and leaves the others alone.
    a.call_ok(associate(instance, &[(&[position, speed], &[])]));
    a.update(instance, &[(position, "p3"), (speed, "s3")], "");
    assert_eq!(reflected(&c), values(&[(position, "p3"), (speed, "s3")]));

    let bad = bad_regions(&a, &b);
    // 9.6.5 a: Level is no available dimension of the known class.
    a.expect_exception(
        associate(instance, &[(&[speed], &[near, bad.level])]),
        ExceptionKind::InvalidRegionContext,
    );
    // 9.6.5 b ranks above a, c above b.
    a.expect_exception(
        associate(instance, &[(&[speed], &[bad.level, bad.foreign])]),
        ExceptionKind::RegionNotCreatedByThisFederate,
    );
    for invalid in [bad.unknown, bad.template] {
        a.expect_exception(
            associate(instance, &[(&[speed], &[bad.level, bad.foreign, invalid])]),
            ExceptionKind::InvalidRegion,
        );
    }
    // 9.6.5 d.
    for undefined in [altitude, AttributeHandle(9999)] {
        a.expect_exception(
            associate(instance, &[(&[speed, undefined], &[bad.unknown])]),
            ExceptionKind::AttributeNotDefined,
        );
    }
    // 9.6.5 e: B does not know the object instance; nobody knows an instance that does not exist.
    b.expect_exception(
        associate(instance, &[(&[AttributeHandle(9999)], &[bad.unknown])]),
        ExceptionKind::ObjectInstanceNotKnown,
    );
    a.expect_exception(
        associate(ObjectInstanceHandle(999), &[(&[AttributeHandle(9999)], &[bad.unknown])]),
        ExceptionKind::ObjectInstanceNotKnown,
    );
    // The refused invocations associated nothing with Speed.
    a.update(instance, &[(speed, "s4")], "");
    assert_eq!(reflected(&c), values(&[(speed, "s4")]));
}

#[test]
fn unassociate_regions_for_updates_9_7() {
    let rti = TestRti::new();
    let Tracks { a, b, c, track, position, speed, altitude, .. } = tracks(&rti);
    let unassociate = |instance: ObjectInstanceHandle, list: &[(&[AttributeHandle], &[RegionHandle])]| {
        proto::UnassociateRegionsForUpdatesRequest {
            object_instance: Some(instance.to_proto()),
            attributes_and_regions: pairs(list),
        }
    };
    let far = spec(&c, &[("X", 50, 60)]);
    subscribe_with(&c, track, &[(&[position, speed], &[far])]);
    let near = spec(&a, &[("X", 0, 10)]);
    let low = spec(&a, &[("X", 20, 30)]);
    let registered = a.call_ok(proto::RegisterObjectInstanceWithRegionsRequest {
        object_class: Some(track.to_proto()),
        attributes_and_regions: pairs(&[(&[position, speed], &[near, low])]),
    });
    let instance = instance_of(&registered.result);
    c.expect_no_callbacks();
    let bad = bad_regions(&a, &b);

    // An empty region set removes nothing; a region that is not associated is ignored, also one whose
    // dimensions the class does not have: the service has no exception for the context.
    a.call_ok(unassociate(instance, &[(&[position, speed], &[])]));
    a.call_ok(unassociate(instance, &[(&[position], &[bad.level, bad.tag])]));
    a.update(instance, &[(position, "p1")], "");
    c.expect_no_callbacks();
    // One of two regions: the other one is still used for update.
    a.call_ok(unassociate(instance, &[(&[position], &[near])]));
    a.update(instance, &[(position, "p2")], "");
    c.expect_no_callbacks();
    // The last region: Position uses the default region again (9.7.4 b); Speed is not concerned.
    a.call_ok(unassociate(instance, &[(&[position], &[low])]));
    assert_eq!(discovered(&c), [instance]);
    a.update(instance, &[(position, "p3"), (speed, "s3")], "");
    assert_eq!(reflected(&c), values(&[(position, "p3")]));
    // Speed keeps one region, `near`, the one the refused invocations below name: were it removed by
    // one of them, Speed would use the default region and reach C.
    a.call_ok(unassociate(instance, &[(&[speed], &[low])]));
    a.update(instance, &[(speed, "s3")], "");
    c.expect_no_callbacks();

    // 9.7.5 a.
    a.expect_exception(
        unassociate(instance, &[(&[speed], &[near, bad.foreign])]),
        ExceptionKind::RegionNotCreatedByThisFederate,
    );
    // 9.7.5 b ranks above a.
    for invalid in [bad.unknown, bad.template] {
        a.expect_exception(
            unassociate(instance, &[(&[speed], &[near, bad.foreign, invalid])]),
            ExceptionKind::InvalidRegion,
        );
    }
    // 9.7.5 c.
    for undefined in [altitude, AttributeHandle(9999)] {
        a.expect_exception(
            unassociate(instance, &[(&[speed, undefined], &[bad.unknown])]),
            ExceptionKind::AttributeNotDefined,
        );
    }
    // 9.7.5 d.
    b.expect_exception(
        unassociate(instance, &[(&[AttributeHandle(9999)], &[bad.unknown])]),
        ExceptionKind::ObjectInstanceNotKnown,
    );
    a.expect_exception(
        unassociate(ObjectInstanceHandle(999), &[(&[speed], &[near])]),
        ExceptionKind::ObjectInstanceNotKnown,
    );
    // The refused invocations removed nothing from Speed: it still has its only region.
    a.update(instance, &[(speed, "s4")], "");
    c.expect_no_callbacks();
    // Witness: the same request without the bad region does remove it.
    a.call_ok(unassociate(instance, &[(&[speed], &[near])]));
    a.update(instance, &[(speed, "s5")], "");
    assert_eq!(reflected(&c), values(&[(speed, "s5")]));
}

// ---------------------------------------------------------------------------------------------------
// 9.8 Subscribe Object Class Attributes With Regions, 9.9 Unsubscribe Object Class Attributes With
// Regions

#[test]
fn subscribe_object_class_attributes_with_regions_9_8() {
    let rti = TestRti::new();
    let Tracks { a, b, c, track, position, speed, altitude, .. } = tracks(&rti);
    let subscribe =
        |class: ObjectClassHandle, list: &[(&[AttributeHandle], &[RegionHandle])], active: bool| {
            proto::SubscribeObjectClassAttributesWithRegionsRequest {
                object_class: Some(class.to_proto()),
                attributes_and_regions: pairs(list),
                active,
            }
        };
    let update = spec(&a, &[("X", 0, 10)]);
    let registered = a.call_ok(proto::RegisterObjectInstanceWithRegionsRequest {
        object_class: Some(track.to_proto()),
        attributes_and_regions: pairs(&[(&[position, speed], &[update])]),
    });
    let instance = instance_of(&registered.result);
    let far = spec(&b, &[("X", 50, 60)]);
    let inside = spec(&b, &[("X", 5, 6)]);

    // An empty region set subscribes nothing, not even with the default region (9.8).
    b.call_ok(subscribe(track, &[(&[position, speed], &[])], true));
    b.expect_no_callbacks();
    // A region that does not overlap the update region: no discovery.
    b.call_ok(subscribe(track, &[(&[position], &[far])], true));
    b.expect_no_callbacks();
    // The collection is the union of the cross products of its pairs (9.1.1 g): Position gets the
    // second region and overlaps now; Speed has no region that overlaps.
    b.call_ok(subscribe(track, &[(&[position], &[inside]), (&[speed], &[far])], false));
    assert_eq!(discovered(&b), [instance]);
    a.update(instance, &[(position, "p1"), (speed, "s1")], "");
    assert_eq!(reflected(&b), values(&[(position, "p1")]));
    // A region that is subscribed already changes nothing.
    b.call_ok(subscribe(track, &[(&[position], &[inside, far])], true));
    b.expect_no_callbacks();

    let bad = bad_regions(&b, &a);
    // 9.8.5 a.
    b.expect_exception(
        subscribe(track, &[(&[speed], &[inside, bad.level])], true),
        ExceptionKind::InvalidRegionContext,
    );
    // 9.8.5 b ranks above a, c above b.
    b.expect_exception(
        subscribe(track, &[(&[speed], &[bad.level, bad.foreign])], true),
        ExceptionKind::RegionNotCreatedByThisFederate,
    );
    for invalid in [bad.unknown, bad.template] {
        b.expect_exception(
            subscribe(track, &[(&[speed], &[bad.level, bad.foreign, invalid])], true),
            ExceptionKind::InvalidRegion,
        );
    }
    // 9.8.5 d.
    for undefined in [altitude, AttributeHandle(9999)] {
        b.expect_exception(
            subscribe(track, &[(&[speed, undefined], &[bad.unknown])], true),
            ExceptionKind::AttributeNotDefined,
        );
    }
    // 9.8.5 e.
    for class in [Some(object_class(9999)), None] {
        let request = proto::SubscribeObjectClassAttributesWithRegionsRequest {
            object_class: class,
            ..subscribe(track, &[(&[AttributeHandle(9999)], &[bad.unknown])], true)
        };
        b.expect_exception(request, ExceptionKind::ObjectClassNotDefined);
    }
    // The refused invocations subscribed nothing: Speed of B still has the region `far` only, although
    // the first one named `inside`, which overlaps, next to the bad region. Nor for C, which never
    // succeeded.
    c.expect_exception(
        subscribe(track, &[(&[speed], &[bad.foreign])], true),
        ExceptionKind::RegionNotCreatedByThisFederate,
    );
    a.update(instance, &[(speed, "s3")], "");
    b.expect_no_callbacks();
    c.expect_no_callbacks();
    // Witness: the same request without the bad region does subscribe.
    b.call_ok(subscribe(track, &[(&[speed], &[inside])], true));
    a.update(instance, &[(speed, "s4")], "");
    assert_eq!(reflected(&b), values(&[(speed, "s4")]));
    // The subscription does not touch one made with Subscribe Object Class Attributes, and the
    // update is reflected once whatever the number of subscriptions that cover it (9.1.5 s).
    b.subscribe("Track", &["Position", "Speed"]);
    a.update(instance, &[(position, "p2"), (speed, "s2")], "");
    assert_eq!(b.take::<proto::ReflectAttributeValues>().len(), 1);
}

#[test]
fn subscribe_object_class_attributes_with_regions_and_rate_9_8() {
    let rti = TestRti::new();
    let Tracks { a, b, track, position, speed, altitude, .. } = tracks(&rti);
    let subscribe = |class: ObjectClassHandle, list: &[(&[AttributeHandle], &[RegionHandle])], rate: &str| {
        proto::SubscribeObjectClassAttributesWithRegionsAndRateRequest {
            object_class: Some(class.to_proto()),
            attributes_and_regions: pairs(list),
            active: true,
            update_rate_designator: rate.to_owned(),
        }
    };
    let instance = a.register("Track");
    let inside = spec(&b, &[("X", 5, 6)]);

    // The attribute is subscribed with the update rate of the invocation (9.8, 10.12).
    b.call_ok(subscribe(track, &[(&[position], &[inside])], "Slow"));
    assert_eq!(discovered(&b), [instance]);
    let rate = |attribute: AttributeHandle| {
        let request = proto::GetUpdateRateValueForAttributeRequest {
            object_instance: Some(instance.to_proto()),
            attribute: Some(attribute.to_proto()),
        };
        b.call_ok(request).result
    };
    assert_eq!((rate(position), rate(speed)), (0.5, 0.0));
    // An empty region set subscribes nothing with the rate either.
    b.call_ok(subscribe(track, &[(&[speed], &[])], "Slow"));
    assert_eq!(rate(speed), 0.0);

    let bad = bad_regions(&b, &a);
    // 9.8.5 a, b, c, d, e, each ranking above the one before.
    b.expect_exception(
        subscribe(track, &[(&[speed], &[inside, bad.level])], "Slow"),
        ExceptionKind::InvalidRegionContext,
    );
    b.expect_exception(
        subscribe(track, &[(&[speed], &[bad.level, bad.foreign])], "Slow"),
        ExceptionKind::RegionNotCreatedByThisFederate,
    );
    for invalid in [bad.unknown, bad.template] {
        b.expect_exception(
            subscribe(track, &[(&[speed], &[bad.level, bad.foreign, invalid])], "Slow"),
            ExceptionKind::InvalidRegion,
        );
    }
    b.expect_exception(
        subscribe(track, &[(&[speed, altitude], &[bad.unknown])], "Slow"),
        ExceptionKind::AttributeNotDefined,
    );
    let undefined = proto::SubscribeObjectClassAttributesWithRegionsAndRateRequest {
        object_class: Some(object_class(9999)),
        ..subscribe(track, &[(&[AttributeHandle(9999)], &[bad.unknown])], "Slow")
    };
    b.expect_exception(undefined.clone(), ExceptionKind::ObjectClassNotDefined);
    // 9.8.5 f has the highest precedence of the service.
    let no_rate = proto::SubscribeObjectClassAttributesWithRegionsAndRateRequest {
        update_rate_designator: "Fast".to_owned(),
        ..undefined
    };
    b.expect_exception(no_rate, ExceptionKind::InvalidUpdateRateDesignator);
    b.expect_exception(
        subscribe(track, &[(&[speed], &[inside])], ""),
        ExceptionKind::InvalidUpdateRateDesignator,
    );
    assert_eq!(rate(speed), 0.0, "no refused invocation subscribed Speed");
}

#[test]
fn unsubscribe_object_class_attributes_with_regions_9_9() {
    let rti = TestRti::new();
    let Tracks { a, b, track, position, speed, altitude, .. } = tracks(&rti);
    let unsubscribe = |class: ObjectClassHandle, list: &[(&[AttributeHandle], &[RegionHandle])]| {
        proto::UnsubscribeObjectClassAttributesWithRegionsRequest {
            object_class: Some(class.to_proto()),
            attributes_and_regions: pairs(list),
        }
    };
    let instance = a.register("Track");
    let (one, two) = (spec(&b, &[("X", 5, 6)]), spec(&b, &[("Y", 5, 6)]));
    subscribe_with(&b, track, &[(&[position, speed], &[one, two])]);
    assert_eq!(discovered(&b), [instance]);
    let bad = bad_regions(&b, &a);

    // An empty region set removes nothing; a region that is not subscribed is ignored, whatever its
    // dimensions (the service has no exception for the context).
    b.call_ok(unsubscribe(track, &[(&[position, speed], &[])]));
    b.call_ok(unsubscribe(track, &[(&[position], &[bad.level, bad.tag])]));
    // Only the (class, region, attribute) triples named are removed (9.9).
    b.call_ok(unsubscribe(track, &[(&[position], &[one])]));
    a.update(instance, &[(position, "p1"), (speed, "s1")], "");
    assert_eq!(reflected(&b), values(&[(position, "p1"), (speed, "s1")]), "the second region is left");
    b.call_ok(unsubscribe(track, &[(&[position], &[two])]));
    a.update(instance, &[(position, "p2"), (speed, "s2")], "");
    assert_eq!(reflected(&b), values(&[(speed, "s2")]));
    // The regions of Position are free, the ones of Speed are not.
    b.expect_exception(
        proto::DeleteRegionRequest { region: Some(one.to_proto()) },
        ExceptionKind::RegionInUseForUpdateOrSubscription,
    );
    // Speed keeps one region, `one`, the one the refused invocations below name.
    b.call_ok(unsubscribe(track, &[(&[speed], &[two])]));

    // 9.9.5 a.
    b.expect_exception(
        unsubscribe(track, &[(&[speed], &[one, bad.foreign])]),
        ExceptionKind::RegionNotCreatedByThisFederate,
    );
    // 9.9.5 b ranks above a.
    for invalid in [bad.unknown, bad.template] {
        b.expect_exception(
            unsubscribe(track, &[(&[speed], &[one, bad.foreign, invalid])]),
            ExceptionKind::InvalidRegion,
        );
    }
    // 9.9.5 c.
    for undefined in [altitude, AttributeHandle(9999)] {
        b.expect_exception(
            unsubscribe(track, &[(&[speed, undefined], &[bad.unknown])]),
            ExceptionKind::AttributeNotDefined,
        );
    }
    // 9.9.5 d.
    for class in [Some(object_class(9999)), None] {
        let request = proto::UnsubscribeObjectClassAttributesWithRegionsRequest {
            object_class: class,
            ..unsubscribe(track, &[(&[AttributeHandle(9999)], &[bad.unknown])])
        };
        b.expect_exception(request, ExceptionKind::ObjectClassNotDefined);
    }
    // The refused invocations removed nothing from Speed: its only region is still subscribed.
    a.update(instance, &[(speed, "s3")], "");
    assert_eq!(reflected(&b), values(&[(speed, "s3")]));
    // Witness: the same request without the bad region does remove it.
    b.call_ok(unsubscribe(track, &[(&[speed], &[one])]));
    a.update(instance, &[(speed, "s4")], "");
    b.expect_no_callbacks();
}

// ---------------------------------------------------------------------------------------------------
// 9.10 Subscribe Interaction Class With Regions, 9.11 Unsubscribe Interaction Class With Regions

#[test]
fn subscribe_interaction_class_with_regions_9_10() {
    let rti = TestRti::new();
    let [a, b, c] = federation(&rti);
    let event = a.publish_interaction("Event");
    let subscribe = |class: InteractionClassHandle, regions: &[RegionHandle], active: bool| {
        proto::SubscribeInteractionClassWithRegionsRequest {
            interaction_class: Some(class.to_proto()),
            active,
            regions: region_set(regions),
        }
    };
    let send = |regions: &[RegionHandle], tag: &str| {
        a.call_ok(proto::SendInteractionWithRegionsRequest {
            interaction_class: Some(event.to_proto()),
            parameter_values: None,
            regions: region_set(regions),
            user_supplied_tag: bytes(tag),
        });
    };
    let sent = spec(&a, &[("X", 0, 10)]);
    let (far, inside) = (spec(&b, &[("X", 50, 60)]), spec(&b, &[("X", 5, 6)]));

    // An empty region set subscribes nothing, not even with the default region (9.10).
    b.call_ok(subscribe(event, &[], true));
    a.send(event, &[], "plain");
    b.expect_no_callbacks();
    // The regions are added to the subscription region set; one of them has to overlap.
    b.call_ok(subscribe(event, &[far], true));
    send(&[sent], "far");
    b.expect_no_callbacks();
    b.call_ok(subscribe(event, &[inside, far], false));
    send(&[sent], "inside");
    assert_eq!(received(&b), ["inside"]);
    // Send Interaction uses the default region, which overlaps both regions (9.1.6).
    a.send(event, &[], "default");
    assert_eq!(received(&b), ["default"]);
    // With a plain subscription next to it the interaction is still received once (9.1.5 g).
    b.subscribe_interaction("Event");
    send(&[sent], "once");
    assert_eq!(received(&b), ["once"]);

    let bad = bad_regions(&b, &a);
    // 9.10.5 b: Tag is no available dimension of Event.
    b.expect_exception(subscribe(event, &[inside, bad.tag], true), ExceptionKind::InvalidRegionContext);
    // 9.10.5 c ranks above b, d above c.
    b.expect_exception(
        subscribe(event, &[bad.tag, bad.foreign], true),
        ExceptionKind::RegionNotCreatedByThisFederate,
    );
    for invalid in [bad.unknown, bad.template] {
        b.expect_exception(
            subscribe(event, &[bad.tag, bad.foreign, invalid], true),
            ExceptionKind::InvalidRegion,
        );
    }
    // 9.10.5 e.
    for class in [Some(interaction_class(9999)), None] {
        let request = proto::SubscribeInteractionClassWithRegionsRequest {
            interaction_class: class,
            ..subscribe(event, &[bad.unknown], true)
        };
        b.expect_exception(request, ExceptionKind::InteractionClassNotDefined);
    }

    // 9.10.5 a: a federate whose service invocations are reported cannot subscribe to the reports,
    // also not with an empty region set. The exception has the lowest precedence of the service.
    let reports = c.interaction_class(REPORTS);
    let whole = spec(&c, &[]);
    let of_b = spec(&b, &[]);
    c.call_ok(proto::SetServiceReportingSwitchRequest { value: true });
    for regions in [&[whole][..], &[]] {
        c.expect_exception(
            subscribe(reports, regions, true),
            ExceptionKind::FederateServiceInvocationsAreBeingReportedViaMOM,
        );
    }
    c.expect_exception(subscribe(reports, &[of_b], true), ExceptionKind::RegionNotCreatedByThisFederate);
    c.expect_exception(subscribe(reports, &[bad.unknown], true), ExceptionKind::InvalidRegion);
    c.call_ok(proto::DeleteRegionRequest { region: Some(whole.to_proto()) });
    // The precondition is about the invoking federate and this class only (9.10.3 h).
    b.call_ok(subscribe(reports, &[of_b], true));
    c.call_ok(subscribe(event, &[spec(&c, &[("X", 0, 1)])], true));
}

#[test]
fn unsubscribe_interaction_class_with_regions_9_11() {
    let rti = TestRti::new();
    let [a, b] = federation(&rti);
    let event = a.publish_interaction("Event");
    let unsubscribe = |class: InteractionClassHandle, regions: &[RegionHandle]| {
        proto::UnsubscribeInteractionClassWithRegionsRequest {
            interaction_class: Some(class.to_proto()),
            regions: region_set(regions),
        }
    };
    let (one, two) = (spec(&b, &[("X", 5, 6)]), spec(&b, &[("X", 7, 8)]));
    b.call_ok(proto::SubscribeInteractionClassWithRegionsRequest {
        interaction_class: Some(event.to_proto()),
        active: true,
        regions: region_set(&[one, two]),
    });
    let bad = bad_regions(&b, &a);

    // An empty region set removes nothing; a region that is not subscribed is ignored, whatever its
    // dimensions (the service has no exception for the context).
    b.call_ok(unsubscribe(event, &[]));
    b.call_ok(unsubscribe(event, &[bad.tag, bad.level]));
    b.call_ok(unsubscribe(event, &[one]));
    a.send(event, &[], "one left");
    assert_eq!(received(&b), ["one left"]);

    // 9.11.5 a.
    b.expect_exception(
        unsubscribe(event, &[two, bad.foreign]),
        ExceptionKind::RegionNotCreatedByThisFederate,
    );
    // 9.11.5 b ranks above a.
    for invalid in [bad.unknown, bad.template] {
        b.expect_exception(unsubscribe(event, &[two, bad.foreign, invalid]), ExceptionKind::InvalidRegion);
    }
    // 9.11.5 c.
    for class in [Some(interaction_class(9999)), None] {
        let request = proto::UnsubscribeInteractionClassWithRegionsRequest {
            interaction_class: class,
            ..unsubscribe(event, &[bad.unknown])
        };
        b.expect_exception(request, ExceptionKind::InteractionClassNotDefined);
    }
    // The refused invocations removed nothing.
    a.send(event, &[], "still");
    assert_eq!(received(&b), ["still"]);
    // Without its last region the class is not subscribed any more (9.11.4 a), and the region is free.
    b.call_ok(unsubscribe(event, &[two]));
    a.send(event, &[], "gone");
    b.expect_no_callbacks();
    b.call_ok(proto::DeleteRegionRequest { region: Some(two.to_proto()) });
}

// ---------------------------------------------------------------------------------------------------
// 9.12 Send Interaction With Regions

#[test]
fn send_interaction_with_regions_9_12() {
    let rti = TestRti::new();
    let [a, b, c] = federation(&rti);
    let event = a.publish_interaction("Event");
    let alarm = a.interaction_class("Event.Alarm");
    let (text, severity) = (a.parameter(event, "Text"), a.parameter(alarm, "Severity"));
    let send =
        |class: InteractionClassHandle, parameters: &[(ParameterHandle, &str)], regions: &[RegionHandle]| {
            proto::SendInteractionWithRegionsRequest {
                interaction_class: Some(class.to_proto()),
                parameter_values: Some(parameter_values(
                    parameters.iter().map(|(handle, value)| (handle.0, *value)),
                )),
                regions: region_set(regions),
                user_supplied_tag: bytes("tag"),
            }
        };
    let (low, high) = (spec(&a, &[("X", 0, 10)]), spec(&a, &[("X", 90, 100)]));
    let wanted = spec(&b, &[("X", 5, 6)]);
    b.call_ok(proto::SubscribeInteractionClassWithRegionsRequest {
        interaction_class: Some(event.to_proto()),
        active: true,
        regions: region_set(&[wanted]),
    });
    c.subscribe_interaction("Event");

    // The regions limit the receivers; a plain subscription receives whatever the regions (9.12).
    a.call_ok(send(event, &[(text, "t")], &[low, high]));
    let interaction: proto::ReceiveInteraction = b.expect();
    assert_eq!(parameters_of(&interaction.parameter_values), BTreeMap::from([(text, "t".to_owned())]));
    assert_eq!(interaction.user_supplied_tag, bytes("tag"));
    assert_eq!(received(&c), ["tag"]);
    a.call_ok(send(event, &[], &[high]));
    b.expect_no_callbacks();
    assert_eq!(received(&c), ["tag"]);
    // With an empty region set the interaction is not sent at all (9.12).
    a.call_ok(send(event, &[(text, "t")], &[]));
    b.expect_no_callbacks();
    c.expect_no_callbacks();

    let bad = bad_regions(&a, &b);
    // 9.12.5 b: Tag is no available dimension of Event.
    a.expect_exception(send(event, &[], &[low, bad.tag]), ExceptionKind::InvalidRegionContext);
    // 9.12.5 c ranks above b, d above c.
    a.expect_exception(
        send(event, &[], &[bad.tag, bad.foreign]),
        ExceptionKind::RegionNotCreatedByThisFederate,
    );
    for invalid in [bad.unknown, bad.template] {
        a.expect_exception(send(event, &[], &[bad.tag, bad.foreign, invalid]), ExceptionKind::InvalidRegion);
    }
    // 9.12.5 e: A publishes Event, not its subclass; B publishes nothing.
    a.expect_exception(send(alarm, &[], &[bad.unknown]), ExceptionKind::InteractionClassNotPublished);
    b.expect_exception(
        send(event, &[(text, "t")], &[bad.unknown]),
        ExceptionKind::InteractionClassNotPublished,
    );
    // 9.12.5 f: Severity is a parameter of the subclass.
    for undefined in [severity, ParameterHandle(9999)] {
        b.expect_exception(
            send(event, &[(undefined, "9")], &[bad.unknown]),
            ExceptionKind::InteractionParameterNotDefined,
        );
    }
    // 9.12.5 g.
    for class in [Some(interaction_class(9999)), None] {
        let request = proto::SendInteractionWithRegionsRequest {
            interaction_class: class,
            ..send(event, &[(ParameterHandle(9999), "9")], &[bad.unknown])
        };
        b.expect_exception(request, ExceptionKind::InteractionClassNotDefined);
    }
    // No refused invocation sent anything.
    b.expect_no_callbacks();
    c.expect_no_callbacks();
}

#[test]
fn send_interaction_with_regions_and_time_9_12() {
    let rti = TestRti::new();
    let [a, b, c] = federation(&rti);
    let event = a.publish_interaction("Event");
    let alarm = a.interaction_class("Event.Alarm");
    let (text, severity) = (a.parameter(event, "Text"), a.parameter(alarm, "Severity"));
    let send = |class: InteractionClassHandle,
                parameters: &[(ParameterHandle, &str)],
                regions: &[RegionHandle],
                time: Option<proto::LogicalTime>| {
        proto::SendInteractionWithRegionsAndTimeRequest {
            interaction_class: Some(class.to_proto()),
            parameter_values: Some(parameter_values(
                parameters.iter().map(|(handle, value)| (handle.0, *value)),
            )),
            regions: region_set(regions),
            user_supplied_tag: bytes("timed"),
            time,
        }
    };
    let low = spec(&a, &[("X", 0, 10)]);
    let wanted = spec(&b, &[("X", 5, 6)]);
    b.call_ok(proto::SubscribeInteractionClassWithRegionsRequest {
        interaction_class: Some(event.to_proto()),
        active: true,
        regions: region_set(&[wanted]),
    });
    let elsewhere = spec(&c, &[("X", 50, 60)]);
    c.call_ok(proto::SubscribeInteractionClassWithRegionsRequest {
        interaction_class: Some(event.to_proto()),
        active: true,
        regions: region_set(&[elsewhere]),
    });

    // The sender is not time-regulating: the interaction is delivered in receive order with its
    // timestamp, and no message retraction designator is returned (9.12).
    let response = a.call_ok(send(event, &[(text, "t")], &[low], Some(time_f64(3.5))));
    let retraction = response.result.expect("the message retraction return");
    assert!(!retraction.retraction_handle_is_valid);
    let interaction: proto::ReceiveInteractionWithTime = b.expect();
    assert_eq!(time_of(TimeKind::Float64, interaction.time.as_ref()), LogicalTime::Float64(3.5));
    assert_eq!(parameters_of(&interaction.parameter_values), BTreeMap::from([(text, "t".to_owned())]));
    c.expect_no_callbacks();
    // With an empty region set nothing is sent.
    let response = a.call_ok(send(event, &[(text, "t")], &[], Some(time_f64(4.0))));
    assert!(!response.result.expect("the message retraction return").retraction_handle_is_valid);
    b.expect_no_callbacks();

    let bad = bad_regions(&a, &b);
    // 9.12.5 a: the timestamp is missing or is no value of the logical time of the federation
    // execution. It has the lowest precedence, and is checked also when nothing would be sent.
    for time in [None, Some(proto::LogicalTime { data: bytes([1, 2, 3]) })] {
        a.expect_exception(send(event, &[], &[low], time.clone()), ExceptionKind::InvalidLogicalTime);
        a.expect_exception(send(event, &[], &[], time.clone()), ExceptionKind::InvalidLogicalTime);
        // 9.12.5 b to g rank above it, in this order.
        a.expect_exception(
            send(event, &[], &[low, bad.tag], time.clone()),
            ExceptionKind::InvalidRegionContext,
        );
        a.expect_exception(
            send(event, &[], &[bad.tag, bad.foreign], time.clone()),
            ExceptionKind::RegionNotCreatedByThisFederate,
        );
        for invalid in [bad.unknown, bad.template] {
            a.expect_exception(
                send(event, &[], &[bad.tag, bad.foreign, invalid], time.clone()),
                ExceptionKind::InvalidRegion,
            );
        }
        b.expect_exception(
            send(event, &[(text, "t")], &[bad.unknown], time.clone()),
            ExceptionKind::InteractionClassNotPublished,
        );
        b.expect_exception(
            send(event, &[(severity, "9")], &[bad.unknown], time.clone()),
            ExceptionKind::InteractionParameterNotDefined,
        );
        let request = proto::SendInteractionWithRegionsAndTimeRequest {
            interaction_class: Some(interaction_class(9999)),
            ..send(event, &[(ParameterHandle(9999), "9")], &[bad.unknown], time)
        };
        b.expect_exception(request, ExceptionKind::InteractionClassNotDefined);
    }
    b.expect_no_callbacks();
    c.expect_no_callbacks();
}

/// 9.12 with 8.1.5: a time-regulating sender of a timestamp-order interaction gets a message
/// retraction designator, and a timestamp it may not use is `InvalidLogicalTime`.
#[test]
fn send_interaction_with_regions_and_time_of_a_time_regulating_federate() {
    let rti = TestRti::new();
    let [a, b] = federation(&rti);
    let event = a.publish_interaction("Event");
    let low = spec(&a, &[("X", 0, 10)]);
    let wanted = spec(&b, &[("X", 5, 6)]);
    b.call_ok(proto::SubscribeInteractionClassWithRegionsRequest {
        interaction_class: Some(event.to_proto()),
        active: true,
        regions: region_set(&[wanted]),
    });
    a.call_ok(proto::ChangeInteractionOrderTypeRequest {
        interaction_class: Some(event.to_proto()),
        order_type: proto::OrderType::Timestamp as i32,
    });
    a.call_ok(proto::EnableTimeRegulationRequest { lookahead: Some(interval_f64(1.0)) });
    a.callbacks();
    let send = |regions: &[RegionHandle], time: f64| proto::SendInteractionWithRegionsAndTimeRequest {
        interaction_class: Some(event.to_proto()),
        parameter_values: None,
        regions: region_set(regions),
        user_supplied_tag: bytes("tso"),
        time: Some(time_f64(time)),
    };

    let response = a.call_ok(send(&[low], 5.0));
    let retraction = response.result.expect("the message retraction return");
    assert!(retraction.retraction_handle_is_valid);
    assert!(retraction.message_retraction_handle.is_some());
    // B is not time-constrained: it receives the interaction in receive order.
    assert_eq!(b.callbacks().len(), 1);
    // Below the logical time of the sender plus its lookahead.
    a.expect_exception(send(&[low], 0.5), ExceptionKind::InvalidLogicalTime);
    a.expect_exception(send(&[], 0.5), ExceptionKind::InvalidLogicalTime);
    b.expect_no_callbacks();
}

// ---------------------------------------------------------------------------------------------------
// 9.13 Request Attribute Value Update With Regions

#[test]
fn request_attribute_value_update_with_regions_9_13() {
    let rti = TestRti::new();
    let Tracks { a, b, c, track, air_track, position, speed, altitude, .. } = tracks(&rti);
    let request = |class: ObjectClassHandle, list: &[(&[AttributeHandle], &[RegionHandle])]| {
        proto::RequestAttributeValueUpdateWithRegionsRequest {
            object_class: Some(class.to_proto()),
            attributes_and_regions: pairs(list),
            user_supplied_tag: bytes("please"),
        }
    };
    let asked = |f: &TestFederate| -> Vec<(ObjectInstanceHandle, BTreeSet<AttributeHandle>)> {
        let callbacks = f.take::<proto::ProvideAttributeValueUpdate>();
        let provide = |p: &proto::ProvideAttributeValueUpdate| {
            assert_eq!(p.user_supplied_tag, bytes("please"), "the tag of the request (9.13)");
            (instance_of(&p.object_instance), set_of(p.attributes.as_ref().expect("the attributes")))
        };
        callbacks.iter().map(provide).collect()
    };
    let near = spec(&a, &[("X", 0, 10)]);
    let register = |class: ObjectClassHandle, attributes: &[AttributeHandle], regions: &[RegionHandle]| {
        let registered = a.call_ok(proto::RegisterObjectInstanceWithRegionsRequest {
            object_class: Some(class.to_proto()),
            attributes_and_regions: pairs(&[(attributes, regions)]),
        });
        instance_of(&registered.result)
    };
    // Position of `in_region` uses the region, everything else the default region.
    let in_region = register(track, &[position], &[near]);
    let air = register(air_track, &[], &[]);
    let (inside, outside) = (spec(&b, &[("X", 5, 6)]), spec(&b, &[("X", 50, 60)]));

    // The owners are asked for the instance attributes whose update region set overlaps the regions
    // of the request, for the instances of the class and of its subclasses (9.13).
    b.call_ok(request(track, &[(&[position, speed], &[outside])]));
    assert_eq!(
        asked(&a),
        [(in_region, BTreeSet::from([speed])), (air, BTreeSet::from([position, speed]))],
        "the default region overlaps, the update region of Position does not"
    );
    b.call_ok(request(track, &[(&[position], &[inside, outside])]));
    assert_eq!(asked(&a), [(in_region, BTreeSet::from([position])), (air, BTreeSet::from([position]))]);
    b.call_ok(request(air_track, &[(&[altitude], &[inside])]));
    assert_eq!(asked(&a), [(air, BTreeSet::from([altitude]))]);
    // An empty region set asks for nothing, not even with the default region (9.13).
    b.call_ok(request(track, &[(&[position, speed], &[])]));
    a.expect_no_callbacks();
    // The owner itself is not asked for what it owns (9.13).
    let own = spec(&a, &[("X", 0, 100)]);
    a.call_ok(request(track, &[(&[position, speed], &[own])]));
    a.expect_no_callbacks();
    c.expect_no_callbacks();

    let bad = bad_regions(&b, &a);
    // 9.13.5 a.
    b.expect_exception(
        request(track, &[(&[speed], &[inside, bad.level])]),
        ExceptionKind::InvalidRegionContext,
    );
    // 9.13.5 b ranks above a, c above b.
    b.expect_exception(
        request(track, &[(&[speed], &[bad.level, bad.foreign])]),
        ExceptionKind::RegionNotCreatedByThisFederate,
    );
    for invalid in [bad.unknown, bad.template] {
        b.expect_exception(
            request(track, &[(&[speed], &[bad.level, bad.foreign, invalid])]),
            ExceptionKind::InvalidRegion,
        );
    }
    // 9.13.5 d.
    for undefined in [altitude, AttributeHandle(9999)] {
        b.expect_exception(
            request(track, &[(&[speed, undefined], &[bad.unknown])]),
            ExceptionKind::AttributeNotDefined,
        );
    }
    // 9.13.5 e.
    for class in [Some(object_class(9999)), None] {
        let undefined = proto::RequestAttributeValueUpdateWithRegionsRequest {
            object_class: class,
            ..request(track, &[(&[AttributeHandle(9999)], &[bad.unknown])])
        };
        b.expect_exception(undefined, ExceptionKind::ObjectClassNotDefined);
    }
    a.expect_no_callbacks();
}

// ---------------------------------------------------------------------------------------------------
// 9.1: rules that belong to no single service

/// 9.1.4: ranges are semi-open, so two ranges that only touch do not overlap; regions overlap when
/// all dimensions they have in common do; a realization without dimensions overlaps nothing, not even
/// the default region (9.1.3.1 g).
#[test]
fn region_overlap_9_1_4() {
    let rti = TestRti::new();
    let [a, b, c] = federation(&rti);
    let alarm = a.publish_interaction("Event.Alarm");
    let report = a.publish_interaction("Report");
    let send = |class: InteractionClassHandle, regions: &[RegionHandle]| {
        a.call_ok(proto::SendInteractionWithRegionsRequest {
            interaction_class: Some(class.to_proto()),
            parameter_values: None,
            regions: region_set(regions),
            user_supplied_tag: bytes("tag"),
        });
        b.callbacks().len()
    };
    let wanted = spec(&b, &[("X", 10, 20), ("Y", 10, 20)]);
    b.call_ok(proto::SubscribeInteractionClassWithRegionsRequest {
        interaction_class: Some(alarm.to_proto()),
        active: true,
        regions: region_set(&[wanted]),
    });
    let sent = template(&a, &["X", "Y"]);
    let reaches = |x: (u32, u32), y: (u32, u32)| {
        set_bounds(&a, sent, "X", x.0, x.1);
        set_bounds(&a, sent, "Y", y.0, y.1);
        commit(&a, &[sent]);
        send(alarm, &[sent]) == 1
    };
    assert!(reaches((10, 20), (10, 20)), "equal ranges");
    assert!(reaches((19, 30), (0, 11)), "one point in common in both dimensions");
    assert!(reaches((0, 100), (15, 16)), "one range inside the other");
    assert!(!reaches((20, 30), (10, 20)), "X only touches: the upper bound is not part of the range");
    assert!(!reaches((0, 10), (10, 20)), "X only touches from below");
    assert!(!reaches((10, 20), (30, 40)), "Y does not overlap");
    // A region with X only: Y takes its default range, the whole dimension (9.1.3.1 f).
    let only_x = spec(&a, &[("X", 15, 16)]);
    assert_eq!(send(alarm, &[only_x]), 1);
    // An update region set overlaps when one of its regions does.
    assert_eq!(send(alarm, &[sent, only_x]), 1, "received once");

    // Report has the dimension Tag only, which is excluded when unspecified: the realization of a
    // region without dimensions has no dimension there and overlaps nothing.
    let nothing = spec(&b, &[]);
    b.call_ok(proto::SubscribeInteractionClassWithRegionsRequest {
        interaction_class: Some(report.to_proto()),
        active: true,
        regions: region_set(&[nothing]),
    });
    // Witness: C subscribes Report with a region that has the dimension Tag.
    let tagged = spec(&c, &[("Tag", 10, 20)]);
    c.call_ok(proto::SubscribeInteractionClassWithRegionsRequest {
        interaction_class: Some(report.to_proto()),
        active: true,
        regions: region_set(&[tagged]),
    });
    let whole_tag = spec(&a, &[("Tag", 0, 50)]);
    let no_dimension = spec(&a, &[]);
    assert_eq!(send(report, &[whole_tag]), 0);
    assert_eq!(received(&c), ["tag"], "the witness overlaps in Tag");
    assert_eq!(send(report, &[no_dimension]), 0);
    c.expect_no_callbacks();
    a.send(report, &[], "default region");
    b.expect_no_callbacks();
    assert_eq!(received(&c), ["default region"], "the default region has every dimension (9.1.6)");
    // The same region does overlap where the unspecified dimensions have a default range. B first
    // drops its other subscription of Alarm, which would receive the interaction anyway.
    let subscription = |region: RegionHandle| proto::SubscribeInteractionClassWithRegionsRequest {
        interaction_class: Some(alarm.to_proto()),
        active: true,
        regions: region_set(&[region]),
    };
    b.call_ok(proto::UnsubscribeInteractionClassWithRegionsRequest {
        interaction_class: Some(alarm.to_proto()),
        regions: region_set(&[wanted]),
    });
    assert_eq!(send(alarm, &[no_dimension]), 0, "B does not subscribe Alarm any more");
    b.call_ok(subscription(nothing));
    assert_eq!(send(alarm, &[no_dimension]), 1);
    assert_eq!(send(alarm, &[only_x]), 1);
}

/// 9.1.3.2 a: an association with an instance attribute the federate does not own takes effect when
/// it acquires the attribute, and is lost for good when it divests the attribute.
#[test]
fn update_region_associations_follow_ownership_9_1_3_2() {
    let rti = TestRti::new();
    let [a, b, c] = federation(&rti);
    let track = a.publish("Track", &["Position"]);
    b.publish("Track", &["Position"]);
    let position = a.attribute(track, "Position");
    b.subscribe("Track", &["Position"]);
    a.subscribe("Track", &["Position"]);
    let far = spec(&c, &[("X", 50, 60)]);
    subscribe_with(&c, track, &[(&[position], &[far])]);
    let instance = a.register("Track");
    assert_eq!(discovered(&b), [instance]);
    assert_eq!(discovered(&c), [instance]);
    let hand_over = |from: &TestFederate, to: &TestFederate| {
        from.call_ok(proto::UnconditionalAttributeOwnershipDivestitureRequest {
            object_instance: Some(instance.to_proto()),
            attributes: Some(convert::encode_handle_set([position])),
            user_supplied_tag: bytes(""),
        });
        to.call_ok(proto::AttributeOwnershipAcquisitionIfAvailableRequest {
            object_instance: Some(instance.to_proto()),
            desired_attributes: Some(convert::encode_handle_set([position])),
            user_supplied_tag: bytes(""),
        });
        let acquired = |callback: &Callback| match callback {
            Callback::AttributeOwnershipAcquisitionNotification(acquired) => {
                set_of(acquired.secured_attributes.as_ref().expect("attributes"))
                    == BTreeSet::from([position])
            }
            _ => false,
        };
        assert!(to.callbacks().iter().any(acquired), "the attribute was acquired");
        from.callbacks();
        c.callbacks();
    };

    // B associates two regions with an attribute A owns: the association waits.
    let near = spec(&b, &[("X", 0, 10)]);
    let spare = spec(&b, &[("X", 55, 56)]);
    b.call_ok(proto::AssociateRegionsForUpdatesRequest {
        object_instance: Some(instance.to_proto()),
        attributes_and_regions: pairs(&[(&[position], &[near, spare])]),
    });
    a.update(instance, &[(position, "of A")], "");
    assert_eq!(reflected(&c), values(&[(position, "of A")]));
    b.callbacks();
    // A waiting association does not use its regions (9.4): one of them can be deleted, the association
    // keeps the other.
    b.call_ok(proto::DeleteRegionRequest { region: Some(spare.to_proto()) });

    // B acquires the attribute: its association is in effect at once.
    hand_over(&a, &b);
    b.update(instance, &[(position, "of B")], "");
    c.expect_no_callbacks();
    a.callbacks();

    // B divests: the association is lost, as if it had been unassociated, and the region is free.
    hand_over(&b, &a);
    b.call_ok(proto::DeleteRegionRequest { region: Some(near.to_proto()) });
    a.update(instance, &[(position, "of A again")], "");
    assert_eq!(reflected(&c), values(&[(position, "of A again")]));
    b.callbacks();
    // It does not come back when B acquires the attribute again.
    hand_over(&a, &b);
    b.update(instance, &[(position, "of B again")], "");
    assert_eq!(reflected(&c), values(&[(position, "of B again")]));
}

/// 10.1.2.1 with 9.9: a federate that removes its last subscription of a class attribute knows that
/// the instance attributes go out of scope and is not told; while it is still subscribed with another
/// region it cannot know, and is told.
#[test]
fn out_of_scope_after_unsubscribing_with_regions_10_1_2_1() {
    let _advisories = show_object_advisories();
    let rti = TestRti::new();
    let Tracks { a, b, track, position, .. } = tracks(&rti);
    b.call_ok(proto::SetAttributeScopeAdvisorySwitchRequest { value: true });
    let update = spec(&a, &[("X", 0, 10)]);
    let registered = a.call_ok(proto::RegisterObjectInstanceWithRegionsRequest {
        object_class: Some(track.to_proto()),
        attributes_and_regions: pairs(&[(&[position], &[update])]),
    });
    let instance = instance_of(&registered.result);
    let (inside, outside) = (spec(&b, &[("X", 5, 6)]), spec(&b, &[("X", 50, 60)]));
    let unsubscribe = |regions: &[RegionHandle]| {
        b.call_ok(proto::UnsubscribeObjectClassAttributesWithRegionsRequest {
            object_class: Some(track.to_proto()),
            attributes_and_regions: pairs(&[(&[position], regions)]),
        });
    };
    let scope_changes = || -> Vec<&'static str> {
        let callbacks = b.callbacks();
        let name = |callback: &Callback| match callback {
            Callback::DiscoverObjectInstance(_) => Some("discover"),
            Callback::AttributesInScope(_) => Some("in"),
            Callback::AttributesOutOfScope(_) => Some("out"),
            _ => None,
        };
        callbacks.iter().filter_map(name).collect()
    };

    subscribe_with(&b, track, &[(&[position], &[inside, outside])]);
    assert_eq!(scope_changes(), ["discover", "in"]);
    // Still subscribed with the other region: the RTI tells.
    unsubscribe(&[inside]);
    assert_eq!(scope_changes(), ["out"]);
    subscribe_with(&b, track, &[(&[position], &[inside])]);
    assert_eq!(scope_changes(), ["in"]);
    // The last regions: an implicit out-of-scope situation.
    unsubscribe(&[inside, outside]);
    assert_eq!(scope_changes(), Vec::<&str>::new());
    // Subscribed with and without region: removing the regions leaves the attribute in scope.
    subscribe_with(&b, track, &[(&[position], &[inside])]);
    assert_eq!(scope_changes(), ["in"]);
    b.subscribe("Track", &["Position"]);
    unsubscribe(&[inside]);
    assert_eq!(scope_changes(), Vec::<&str>::new());
    a.update(instance, &[(position, "p")], "");
    assert_eq!(b.callbacks().len(), 1, "still reflected through the plain subscription");
}

/// 9.1.2 c says that DDM services are not invoked for classes without available dimensions, and no
/// service has an exception for it. A region without specified dimensions is accepted for such a
/// class; its realization has no dimension and overlaps nothing (9.1.3.1 g). A region with a dimension
/// is `InvalidRegionContext`, as for every dimension that is not available.
#[test]
fn classes_without_available_dimensions_9_1_2() {
    let rti = TestRti::new();
    let [a, b, c] = federation(&rti);
    let notice = a.publish_interaction("Notice");
    let note = a.publish("Note", &["Text"]);
    let text = a.attribute(note, "Text");
    // Witness: C is subscribed to both classes without regions.
    c.subscribe_interaction("Notice");
    c.subscribe("Note", &["Text"]);
    let available = b.call_ok(proto::GetAvailableDimensionsForInteractionClassRequest {
        interaction_class: Some(notice.to_proto()),
    });
    assert_eq!(available.result, Some(proto::DimensionHandleSet::default()));
    let (bare, with_x) = (spec(&b, &[]), spec(&b, &[("X", 0, 100)]));

    let subscribe = |regions: &[RegionHandle]| proto::SubscribeInteractionClassWithRegionsRequest {
        interaction_class: Some(notice.to_proto()),
        active: true,
        regions: region_set(regions),
    };
    b.expect_exception(subscribe(&[with_x]), ExceptionKind::InvalidRegionContext);
    b.call_ok(subscribe(&[bare]));
    // The subscription exists: it keeps its region in use (9.4).
    let in_use = ExceptionKind::RegionInUseForUpdateOrSubscription;
    b.expect_exception(proto::DeleteRegionRequest { region: Some(bare.to_proto()) }, in_use);
    a.send(notice, &[], "plain");
    b.expect_no_callbacks();
    let witness: proto::ReceiveInteraction = c.expect();
    assert_eq!(witness.user_supplied_tag, bytes("plain"));
    let subscribe_note = |regions: &[RegionHandle]| proto::SubscribeObjectClassAttributesWithRegionsRequest {
        object_class: Some(note.to_proto()),
        attributes_and_regions: pairs(&[(&[text], regions)]),
        active: true,
    };
    b.expect_exception(subscribe_note(&[with_x]), ExceptionKind::InvalidRegionContext);
    b.call_ok(subscribe_note(&[bare]));
    let instance = a.register("Note");
    b.expect_no_callbacks();
    assert_eq!(discovered(&c), [instance]);
    // Without the subscription of the interaction class the region is still in use for the object
    // class, and B gets both once it subscribes without regions as well.
    b.call_ok(proto::UnsubscribeInteractionClassWithRegionsRequest {
        interaction_class: Some(notice.to_proto()),
        regions: region_set(&[bare]),
    });
    b.expect_exception(proto::DeleteRegionRequest { region: Some(bare.to_proto()) }, in_use);
    b.subscribe_interaction("Notice");
    b.subscribe("Note", &["Text"]);
    assert_eq!(discovered(&b), [instance]);
    a.send(notice, &[], "again");
    let received: proto::ReceiveInteraction = b.expect();
    assert_eq!(received.user_supplied_tag, bytes("again"));
}

/// 9.2.3 e, f and the same preconditions of the other services: `SaveInProgress` while a federation
/// save is in progress, for every service of the clause, ranking above the exceptions for arguments.
#[test]
fn ddm_services_are_refused_while_a_save_is_in_progress() {
    let rti = TestRti::new();
    let [a] = federation(&rti);
    let region = spec(&a, &[("X", 0, 10)]);
    a.call_ok(proto::RequestFederationSaveRequest { label: "save".to_owned() });
    a.callbacks();
    a.call_ok(proto::FederateSaveBegunRequest {});
    let saving = ExceptionKind::SaveInProgress;
    a.expect_exception(proto::CreateRegionRequest { dimensions: None }, saving);
    a.expect_exception(
        proto::CommitRegionModificationsRequest { regions: region_set(&[RegionHandle(999)]) },
        saving,
    );
    a.expect_exception(proto::DeleteRegionRequest { region: Some(region.to_proto()) }, saving);
    a.expect_exception(
        proto::RegisterObjectInstanceWithRegionsRequest { object_class: None, attributes_and_regions: None },
        saving,
    );
    a.expect_exception(
        proto::RegisterObjectInstanceWithNameAndRegionsRequest {
            object_class: None,
            attributes_and_regions: None,
            object_instance_name: String::new(),
        },
        saving,
    );
    a.expect_exception(
        proto::AssociateRegionsForUpdatesRequest { object_instance: None, attributes_and_regions: None },
        saving,
    );
    a.expect_exception(
        proto::UnassociateRegionsForUpdatesRequest { object_instance: None, attributes_and_regions: None },
        saving,
    );
    a.expect_exception(
        proto::SubscribeObjectClassAttributesWithRegionsRequest {
            object_class: None,
            attributes_and_regions: None,
            active: true,
        },
        saving,
    );
    a.expect_exception(
        proto::SubscribeObjectClassAttributesWithRegionsAndRateRequest {
            object_class: None,
            attributes_and_regions: None,
            active: true,
            update_rate_designator: String::new(),
        },
        saving,
    );
    a.expect_exception(
        proto::UnsubscribeObjectClassAttributesWithRegionsRequest {
            object_class: None,
            attributes_and_regions: None,
        },
        saving,
    );
    a.expect_exception(
        proto::SubscribeInteractionClassWithRegionsRequest {
            interaction_class: None,
            active: true,
            regions: None,
        },
        saving,
    );
    a.expect_exception(
        proto::UnsubscribeInteractionClassWithRegionsRequest { interaction_class: None, regions: None },
        saving,
    );
    a.expect_exception(
        proto::SendInteractionWithRegionsRequest {
            interaction_class: None,
            parameter_values: None,
            regions: None,
            user_supplied_tag: bytes(""),
        },
        saving,
    );
    a.expect_exception(
        proto::SendInteractionWithRegionsAndTimeRequest {
            interaction_class: None,
            parameter_values: None,
            regions: None,
            user_supplied_tag: bytes(""),
            time: None,
        },
        saving,
    );
    a.expect_exception(
        proto::RequestAttributeValueUpdateWithRegionsRequest {
            object_class: None,
            attributes_and_regions: None,
            user_supplied_tag: bytes(""),
        },
        saving,
    );
    // The save ends: the region is still there and can be deleted.
    a.call_ok(proto::FederateSaveCompleteRequest {});
    a.callbacks();
    a.call_ok(proto::DeleteRegionRequest { region: Some(region.to_proto()) });
}

/// 9.1.3.2 a, "in all cases": an owner that stops publishing a class attribute divests the instance
/// attribute (5.3) and loses its update region association with it, for good.
#[test]
fn unpublishing_loses_the_update_region_association_9_1_3_2() {
    let rti = TestRti::new();
    let Tracks { a, c, track, position, speed, .. } = tracks(&rti);
    let far = spec(&c, &[("X", 50, 60)]);
    subscribe_with(&c, track, &[(&[position, speed], &[far])]);
    let near = spec(&a, &[("X", 0, 10)]);
    let registered = a.call_ok(proto::RegisterObjectInstanceWithRegionsRequest {
        object_class: Some(track.to_proto()),
        attributes_and_regions: pairs(&[(&[position, speed], &[near])]),
    });
    let instance = instance_of(&registered.result);
    c.expect_no_callbacks();
    let delete = proto::DeleteRegionRequest { region: Some(near.to_proto()) };

    a.call_ok(proto::UnpublishObjectClassAttributesRequest {
        object_class: Some(track.to_proto()),
        attributes: Some(convert::encode_handle_set([position])),
    });
    // Speed still uses the region.
    a.expect_exception(delete.clone(), ExceptionKind::RegionInUseForUpdateOrSubscription);
    a.call_ok(proto::UnassociateRegionsForUpdatesRequest {
        object_instance: Some(instance.to_proto()),
        attributes_and_regions: pairs(&[(&[speed], &[near])]),
    });
    assert_eq!(discovered(&c), [instance], "Speed uses the default region now");
    a.call_ok(delete);

    // The owner of Position again: the association is not restored, the default region is used.
    a.call_ok(proto::PublishObjectClassAttributesRequest {
        object_class: Some(track.to_proto()),
        attributes: Some(convert::encode_handle_set([position])),
    });
    a.call_ok(proto::AttributeOwnershipAcquisitionIfAvailableRequest {
        object_instance: Some(instance.to_proto()),
        desired_attributes: Some(convert::encode_handle_set([position])),
        user_supplied_tag: bytes(""),
    });
    let acquired =
        |callback: &Callback| matches!(callback, Callback::AttributeOwnershipAcquisitionNotification(_));
    assert!(a.callbacks().iter().any(acquired), "the attribute was acquired");
    c.callbacks();
    a.update(instance, &[(position, "p")], "");
    assert_eq!(reflected(&c), values(&[(position, "p")]));
}

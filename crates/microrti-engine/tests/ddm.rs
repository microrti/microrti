//! Data distribution management (clause 9) and the range bounds services (10.26 to 10.28) through the
//! public API: every service with its normal case and each of its exceptions, the routing of updates
//! and interactions by region overlap, discovery, conveyed regions, the life cycle of regions, the
//! relevance advisories of declaration management with regions, and federation save and restore.

use crate::common;

use common::*;

/// Object classes `Track` (dimensions X, Y), `Track.AirTrack` (adds Level), `Note` (none), `Tagged`
/// (Tag and X); interaction classes `Event` (X), `Event.Alarm` (adds Y), `Notice` (none), `Report` (Tag).
/// X and Y are [0, 100) and whole when unspecified, Level is [0, 10) and [3, 4) when unspecified, Tag is
/// [0, 50) and excluded when unspecified.
const DDM_FOM: &str = include_str!("data/DdmFOM.xml");

// ---------------------------------------------------------------------------------------------------
// helpers

/// Federates "A", "B", "C"... joined to a federation execution with the DDM test FOM.
fn federation<const N: usize>(rti: &TestRti) -> [TestFederate; N] {
    federation_with(rti, DDM_FOM)
}

fn federation_with<const N: usize>(rti: &TestRti, fom: &str) -> [TestFederate; N] {
    rti.create_federation("F", [file_module("DdmFOM.xml", fom)]);
    std::array::from_fn(|index| {
        let letter = char::from(b'A' + u8::try_from(index).expect("few federates"));
        rti.join("F", &letter.to_string())
    })
}

/// Ranges of a region by dimension name: `(dimension, lower, upper)`.
type Ranges<'a> = &'a [(&'a str, u32, u32)];

fn dim(f: &TestFederate, name: &str) -> DimensionHandle {
    handle_of(f.call_ok(proto::GetDimensionHandleRequest { dimension_name: name.to_owned() }).result.as_ref())
}

/// Create Region (9.2) with the named dimensions: a region template.
fn create(f: &TestFederate, dimensions: &[&str]) -> RegionHandle {
    let dimensions = convert::encode_handle_set(dimensions.iter().map(|name| dim(f, name)));
    handle_of(f.call_ok(proto::CreateRegionRequest { dimensions: Some(dimensions) }).result.as_ref())
}

fn set_request(
    f: &TestFederate,
    region: RegionHandle,
    dimension: &str,
    lower: u32,
    upper: u32,
) -> proto::SetRangeBoundsRequest {
    proto::SetRangeBoundsRequest {
        region: Some(region.to_proto()),
        dimension: Some(dim(f, dimension).to_proto()),
        range_bounds: Some(range(lower, upper)),
    }
}

/// Set Range Bounds (10.28).
#[track_caller]
fn set_bounds(f: &TestFederate, region: RegionHandle, dimension: &str, lower: u32, upper: u32) {
    f.call_ok(set_request(f, region, dimension, lower, upper));
}

fn get_request(f: &TestFederate, region: RegionHandle, dimension: &str) -> proto::GetRangeBoundsRequest {
    proto::GetRangeBoundsRequest {
        region: Some(region.to_proto()),
        dimension: Some(dim(f, dimension).to_proto()),
    }
}

/// Get Range Bounds (10.27).
#[track_caller]
fn bounds(f: &TestFederate, region: RegionHandle, dimension: &str) -> (u32, u32) {
    let result = f.call_ok(get_request(f, region, dimension)).result.expect("range bounds");
    (result.lower, result.upper)
}

fn region_set(regions: &[RegionHandle]) -> Option<proto::RegionHandleSet> {
    Some(convert::encode_handle_set(regions.iter().copied()))
}

fn commit_request(regions: &[RegionHandle]) -> proto::CommitRegionModificationsRequest {
    proto::CommitRegionModificationsRequest { regions: region_set(regions) }
}

/// Commit Region Modifications (9.3).
#[track_caller]
fn commit(f: &TestFederate, regions: &[RegionHandle]) {
    f.call_ok(commit_request(regions));
}

/// A region specification: Create Region, Set Range Bounds for every range, Commit Region Modifications.
#[track_caller]
fn spec(f: &TestFederate, ranges: Ranges) -> RegionHandle {
    let names: Vec<&str> = ranges.iter().map(|(name, _, _)| *name).collect();
    let region = create(f, &names);
    for (name, lower, upper) in ranges {
        set_bounds(f, region, name, *lower, *upper);
    }
    commit(f, &[region]);
    region
}

fn delete_request(region: RegionHandle) -> proto::DeleteRegionRequest {
    proto::DeleteRegionRequest { region: Some(region.to_proto()) }
}

/// A collection of attribute set / region set pairs.
fn pairs(list: &[(&[AttributeHandle], &[RegionHandle])]) -> Option<proto::AttributeSetRegionSetPairList> {
    Some(convert::encode_attribute_region_pairs(list.iter().map(|(attributes, regions)| {
        (attributes.iter().copied().collect(), regions.iter().copied().collect())
    })))
}

fn subscribe_request(
    class: ObjectClassHandle,
    attributes: &[AttributeHandle],
    regions: &[RegionHandle],
    active: bool,
) -> proto::SubscribeObjectClassAttributesWithRegionsRequest {
    proto::SubscribeObjectClassAttributesWithRegionsRequest {
        object_class: Some(class.to_proto()),
        attributes_and_regions: pairs(&[(attributes, regions)]),
        active,
    }
}

/// Subscribe Object Class Attributes With Regions (9.8), actively.
#[track_caller]
fn subscribe_with(
    f: &TestFederate,
    class: ObjectClassHandle,
    attributes: &[AttributeHandle],
    regions: &[RegionHandle],
) {
    f.call_ok(subscribe_request(class, attributes, regions, true));
}

fn unsubscribe_request(
    class: ObjectClassHandle,
    attributes: &[AttributeHandle],
    regions: &[RegionHandle],
) -> proto::UnsubscribeObjectClassAttributesWithRegionsRequest {
    proto::UnsubscribeObjectClassAttributesWithRegionsRequest {
        object_class: Some(class.to_proto()),
        attributes_and_regions: pairs(&[(attributes, regions)]),
    }
}

fn register_request(
    class: ObjectClassHandle,
    attributes: &[AttributeHandle],
    regions: &[RegionHandle],
) -> proto::RegisterObjectInstanceWithRegionsRequest {
    proto::RegisterObjectInstanceWithRegionsRequest {
        object_class: Some(class.to_proto()),
        attributes_and_regions: pairs(&[(attributes, regions)]),
    }
}

/// Register Object Instance With Regions (9.5) with a name the RTI creates.
#[track_caller]
fn register_with(
    f: &TestFederate,
    class: ObjectClassHandle,
    attributes: &[AttributeHandle],
    regions: &[RegionHandle],
) -> ObjectInstanceHandle {
    instance_of(&f.call_ok(register_request(class, attributes, regions)).result)
}

fn associate_request(
    instance: ObjectInstanceHandle,
    attributes: &[AttributeHandle],
    regions: &[RegionHandle],
) -> proto::AssociateRegionsForUpdatesRequest {
    proto::AssociateRegionsForUpdatesRequest {
        object_instance: Some(instance.to_proto()),
        attributes_and_regions: pairs(&[(attributes, regions)]),
    }
}

fn unassociate_request(
    instance: ObjectInstanceHandle,
    attributes: &[AttributeHandle],
    regions: &[RegionHandle],
) -> proto::UnassociateRegionsForUpdatesRequest {
    proto::UnassociateRegionsForUpdatesRequest {
        object_instance: Some(instance.to_proto()),
        attributes_and_regions: pairs(&[(attributes, regions)]),
    }
}

fn subscribe_interaction_request(
    class: InteractionClassHandle,
    regions: &[RegionHandle],
    active: bool,
) -> proto::SubscribeInteractionClassWithRegionsRequest {
    proto::SubscribeInteractionClassWithRegionsRequest {
        interaction_class: Some(class.to_proto()),
        active,
        regions: region_set(regions),
    }
}

fn unsubscribe_interaction_request(
    class: InteractionClassHandle,
    regions: &[RegionHandle],
) -> proto::UnsubscribeInteractionClassWithRegionsRequest {
    proto::UnsubscribeInteractionClassWithRegionsRequest {
        interaction_class: Some(class.to_proto()),
        regions: region_set(regions),
    }
}

fn send_request(
    class: InteractionClassHandle,
    values: &[(ParameterHandle, &str)],
    regions: &[RegionHandle],
    tag: &str,
) -> proto::SendInteractionWithRegionsRequest {
    proto::SendInteractionWithRegionsRequest {
        interaction_class: Some(class.to_proto()),
        parameter_values: Some(parameter_values(values.iter().map(|(handle, value)| (handle.0, *value)))),
        regions: region_set(regions),
        user_supplied_tag: bytes(tag),
    }
}

fn request_update(
    class: ObjectClassHandle,
    attributes: &[AttributeHandle],
    regions: &[RegionHandle],
    tag: &str,
) -> proto::RequestAttributeValueUpdateWithRegionsRequest {
    proto::RequestAttributeValueUpdateWithRegionsRequest {
        object_class: Some(class.to_proto()),
        attributes_and_regions: pairs(&[(attributes, regions)]),
        user_supplied_tag: bytes(tag),
    }
}

/// Set Convey Region Designator Sets Switch (10.43).
fn convey(f: &TestFederate, value: bool) {
    f.call_ok(proto::SetConveyRegionDesignatorSetsSwitchRequest { value });
}

/// The extents of the regions conveyed with a callback; `None` when the argument is absent.
#[track_caller]
fn conveyed(set: &Option<proto::ConveyedRegionSet>) -> Extents {
    set.as_ref().map(|set| convert::decode_conveyed_region_set(set).expect("well formed conveyed regions"))
}

fn extent(f: &TestFederate, ranges: Ranges) -> convert::Extent {
    ranges
        .iter()
        .map(|(name, lower, upper)| (dim(f, name), convert::Range::new(*lower, *upper).expect("a range")))
        .collect()
}

fn malformed_region() -> Option<proto::RegionHandle> {
    Some(proto::RegionHandle { data: bytes([1, 2, 3]) })
}

/// Federates A, B and C; A publishes all attributes of `Track` and of `Track.AirTrack`.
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
    let track = a.publish("Track", &["Position", "Speed", "Label"]);
    let air_track = a.publish("Track.AirTrack", &["Position", "Speed", "Label", "Altitude"]);
    let (position, speed) = (a.attribute(track, "Position"), a.attribute(track, "Speed"));
    let (label, altitude) = (a.attribute(track, "Label"), a.attribute(air_track, "Altitude"));
    Tracks { a, b, c, track, air_track, position, speed, label, altitude }
}

/// Federates A, B and C; A publishes the interaction classes `Event`, `Event.Alarm`, `Notice`, `Report`.
struct Events {
    a: TestFederate,
    b: TestFederate,
    c: TestFederate,
    event: InteractionClassHandle,
    alarm: InteractionClassHandle,
    notice: InteractionClassHandle,
    report: InteractionClassHandle,
    text: ParameterHandle,
    severity: ParameterHandle,
}

fn events(rti: &TestRti) -> Events {
    let [a, b, c] = federation(rti);
    let event = a.publish_interaction("Event");
    let alarm = a.publish_interaction("Event.Alarm");
    let notice = a.publish_interaction("Notice");
    let report = a.publish_interaction("Report");
    let (text, severity) = (a.parameter(event, "Text"), a.parameter(alarm, "Severity"));
    Events { a, b, c, event, alarm, notice, report, text, severity }
}

// ---------------------------------------------------------------------------------------------------
// Create Region (9.2), Get Dimension Handle Set (10.26)

#[test]
fn create_region_returns_templates_with_their_dimensions() {
    let rti = TestRti::new();
    let [a, b] = federation(&rti);
    let (x, y) = (dim(&a, "X"), dim(&a, "Y"));
    let first = create(&a, &["X", "Y"]);
    let second = create(&b, &["Y"]);
    let without = create(&a, &[]);
    assert_eq!(BTreeSet::from([first, second, without]).len(), 3, "every region has its own handle");

    let dimensions =
        |f: &TestFederate, region: RegionHandle| -> Result<BTreeSet<DimensionHandle>, RtiError> {
            let request = proto::GetDimensionHandleSetRequest { region: Some(region.to_proto()) };
            f.call(request).map(|response| set_of(&response.result.expect("a set")))
        };
    assert_eq!(dimensions(&a, first), Ok(BTreeSet::from([x, y])));
    assert_eq!(dimensions(&b, second), Ok(BTreeSet::from([y])));
    assert_eq!(dimensions(&a, without), Ok(BTreeSet::new()));
    // A region specification has the same dimensions (9.1.3.1 c).
    set_bounds(&a, first, "X", 1, 2);
    set_bounds(&a, first, "Y", 3, 4);
    commit(&a, &[first]);
    assert_eq!(dimensions(&a, first), Ok(BTreeSet::from([x, y])));

    // The region of another federate, a region that does not exist, a malformed or missing handle.
    assert_eq!(dimensions(&b, first).unwrap_err().kind, ExceptionKind::InvalidRegion);
    for region in [Some(region(999)), malformed_region(), None] {
        a.expect_exception(proto::GetDimensionHandleSetRequest { region }, ExceptionKind::InvalidRegion);
    }
}

#[test]
fn create_region_refuses_what_is_not_a_dimension() {
    let rti = TestRti::new();
    let [a] = federation(&rti);
    let x = dim(&a, "X");
    let unknown = dimensions([x.0, 9999]);
    a.expect_exception(
        proto::CreateRegionRequest { dimensions: Some(unknown) },
        ExceptionKind::InvalidDimensionHandle,
    );
    let malformed = proto::DimensionHandleSet {
        dimension_handle: vec![x.to_proto(), proto::DimensionHandle { data: bytes([7]) }],
    };
    a.expect_exception(
        proto::CreateRegionRequest { dimensions: Some(malformed) },
        ExceptionKind::InvalidDimensionHandle,
    );
    // Nothing was created by the refused invocations: the next region is the first one.
    let first = create(&a, &["X"]);
    assert_eq!(create(&a, &[]).0, first.0 + 1);
    // A missing set is an empty set.
    a.call_ok(proto::CreateRegionRequest { dimensions: None });
}

#[test]
fn a_join_with_a_new_dimension_makes_it_usable_for_regions() {
    let rti = TestRti::new();
    let [a] = federation(&rti);
    let module = r#"<?xml version="1.0" encoding="UTF-8"?>
<objectModel xmlns="http://standards.ieee.org/IEEE1516-2025">
  <dimensions>
    <dimension>
      <name>Extra</name>
      <upperBound>7</upperBound>
      <value>Excluded</value>
    </dimension>
  </dimensions>
</objectModel>"#;
    let before = spec(&a, &[("X", 1, 2)]);
    let late = rti.connect();
    late.call_ok(proto::JoinFederationExecutionWithNameAndModulesRequest {
        federate_name: "Late".to_owned(),
        federate_type: "test".to_owned(),
        federation_name: "F".to_owned(),
        additional_fom_modules: Some(module_set([file_module("Extra.xml", module)])),
    });
    let region = create(&a, &["Extra", "X"]);
    set_bounds(&a, region, "Extra", 0, 7);
    a.expect_exception(set_request(&a, region, "Extra", 0, 8), ExceptionKind::InvalidRangeBound);
    set_bounds(&a, region, "X", 0, 1);
    commit(&a, &[region]);
    assert_eq!(bounds(&a, region, "Extra"), (0, 7));
    assert_eq!(bounds(&a, before, "X"), (1, 2), "the regions that existed are untouched");
}

// ---------------------------------------------------------------------------------------------------
// Set Range Bounds (10.28), Get Range Bounds (10.27), Commit Region Modifications (9.3)

#[test]
fn range_bounds_are_pending_until_they_are_committed() {
    let rti = TestRti::new();
    let [a] = federation(&rti);
    let region = create(&a, &["X", "Y"]);
    set_bounds(&a, region, "X", 5, 10);
    set_bounds(&a, region, "X", 7, 8);
    set_bounds(&a, region, "Y", 0, 100);
    // Still a template: it has no range bounds to get.
    a.expect_exception(get_request(&a, region, "X"), ExceptionKind::InvalidRegion);
    commit(&a, &[region]);
    assert_eq!(bounds(&a, region, "X"), (7, 8), "the last invocation for a dimension wins");
    assert_eq!(bounds(&a, region, "Y"), (0, 100));

    // A modification of a region specification is not visible before the commit either.
    set_bounds(&a, region, "X", 50, 60);
    assert_eq!(bounds(&a, region, "X"), (7, 8));
    commit(&a, &[]);
    assert_eq!(bounds(&a, region, "X"), (7, 8), "an empty set commits nothing");
    commit(&a, &[region]);
    assert_eq!(bounds(&a, region, "X"), (50, 60));
    assert_eq!(bounds(&a, region, "Y"), (0, 100), "a dimension without new bounds keeps its range");
    commit(&a, &[region]);
    assert_eq!(bounds(&a, region, "X"), (50, 60));
}

#[test]
fn set_range_bounds_exceptions_in_precedence_order() {
    let rti = TestRti::new();
    let [a, b] = federation(&rti);
    let own = create(&a, &["X", "Level"]);
    let foreign = create(&b, &["X"]);
    let unknown = RegionHandle(999);

    // Invalid range bounds: not a range, or beyond the upper bound of the dimension.
    for (lower, upper) in [(5, 5), (6, 5), (0, 0), (0, 101), (100, 101)] {
        a.expect_exception(set_request(&a, own, "X", lower, upper), ExceptionKind::InvalidRangeBound);
    }
    a.expect_exception(set_request(&a, own, "Level", 0, 11), ExceptionKind::InvalidRangeBound);
    let missing = proto::SetRangeBoundsRequest { range_bounds: None, ..set_request(&a, own, "X", 0, 1) };
    a.expect_exception(missing, ExceptionKind::InvalidRangeBound);
    set_bounds(&a, own, "X", 99, 100);
    set_bounds(&a, own, "Level", 0, 10);

    // Each exception wins over the ones of lower precedence (here: also invalid bounds).
    let not_contained = ExceptionKind::RegionDoesNotContainSpecifiedDimension;
    a.expect_exception(set_request(&a, own, "Y", 0, 1), not_contained);
    a.expect_exception(set_request(&a, own, "Y", 9, 1), not_contained);
    let not_created = ExceptionKind::RegionNotCreatedByThisFederate;
    a.expect_exception(set_request(&a, foreign, "X", 0, 1), not_created);
    a.expect_exception(set_request(&a, foreign, "Y", 9, 1), not_created);
    a.expect_exception(set_request(&a, unknown, "X", 0, 1), ExceptionKind::InvalidRegion);
    a.expect_exception(set_request(&a, unknown, "Y", 9, 1), ExceptionKind::InvalidRegion);
    for region in [malformed_region(), None] {
        let request = proto::SetRangeBoundsRequest { region, ..set_request(&a, own, "X", 0, 1) };
        a.expect_exception(request, ExceptionKind::InvalidRegion);
    }
    // The clause lists the exception for the dimension handle, the API of the service does not.
    for region in [own, foreign, unknown] {
        for dimension in [Some(dimension(9999)), Some(proto::DimensionHandle { data: bytes([1]) }), None] {
            let request = proto::SetRangeBoundsRequest { dimension, ..set_request(&a, region, "X", 9, 1) };
            assert_eq!(a.call_err(request).kind, ExceptionKind::InvalidDimensionHandle);
        }
    }

    // None of the refused invocations left bounds behind.
    commit(&a, &[own]);
    assert_eq!(bounds(&a, own, "X"), (99, 100));
    assert_eq!(bounds(&a, own, "Level"), (0, 10));
}

#[test]
fn get_range_bounds_exceptions_in_precedence_order() {
    let rti = TestRti::new();
    let [a, b] = federation(&rti);
    let own = spec(&a, &[("X", 1, 2)]);
    let foreign = spec(&b, &[("X", 3, 4)]);
    let template = create(&a, &["X"]);
    set_bounds(&a, template, "X", 5, 6);
    assert_eq!(bounds(&a, own, "X"), (1, 2));
    assert_eq!(bounds(&b, foreign, "X"), (3, 4));

    let not_contained = ExceptionKind::RegionDoesNotContainSpecifiedDimension;
    a.expect_exception(get_request(&a, own, "Y"), not_contained);
    // A region that does not exist, the region of another federate, a region template: whatever the
    // dimension.
    for region in [RegionHandle(999), foreign, template] {
        a.expect_exception(get_request(&a, region, "X"), ExceptionKind::InvalidRegion);
        a.expect_exception(get_request(&a, region, "Y"), ExceptionKind::InvalidRegion);
    }
    for region in [malformed_region(), None] {
        let request = proto::GetRangeBoundsRequest { region, ..get_request(&a, own, "X") };
        a.expect_exception(request, ExceptionKind::InvalidRegion);
    }
    for region in [own, foreign, template, RegionHandle(999)] {
        for dimension in [Some(dimension(9999)), Some(proto::DimensionHandle { data: bytes([1]) }), None] {
            let request = proto::GetRangeBoundsRequest { dimension, ..get_request(&a, region, "X") };
            assert_eq!(a.call_err(request).kind, ExceptionKind::InvalidDimensionHandle);
        }
    }
}

#[test]
fn commit_exceptions_in_precedence_order_and_without_partial_effect() {
    let rti = TestRti::new();
    let [a, b] = federation(&rti);
    let good = spec(&a, &[("X", 0, 10)]);
    set_bounds(&a, good, "X", 20, 30);
    let incomplete = create(&a, &["X", "Y"]);
    set_bounds(&a, incomplete, "X", 1, 2);
    let foreign = spec(&b, &[("X", 0, 10)]);
    let foreign_template = create(&b, &["X"]);
    let unknown = RegionHandle(999);

    a.expect_exception(commit_request(&[good, unknown]), ExceptionKind::InvalidRegion);
    a.expect_exception(commit_request(&[good, incomplete]), ExceptionKind::InvalidRegion);
    a.expect_exception(commit_request(&[good, foreign]), ExceptionKind::RegionNotCreatedByThisFederate);
    // Invalid region has the higher precedence, wherever the regions are in the set.
    a.expect_exception(commit_request(&[foreign, unknown]), ExceptionKind::InvalidRegion);
    a.expect_exception(commit_request(&[incomplete, foreign]), ExceptionKind::InvalidRegion);
    a.expect_exception(commit_request(&[foreign_template]), ExceptionKind::InvalidRegion);
    let malformed =
        proto::RegionHandleSet { region_handle: vec![good.to_proto(), malformed_region().unwrap()] };
    a.expect_exception(
        proto::CommitRegionModificationsRequest { regions: Some(malformed) },
        ExceptionKind::InvalidRegion,
    );

    // The valid region of the refused sets was not committed, and its pending bounds are still there.
    assert_eq!(bounds(&a, good, "X"), (0, 10));
    commit(&a, &[good]);
    assert_eq!(bounds(&a, good, "X"), (20, 30));
    // The bounds the template got so far stay pending (9.1.3.1 h).
    a.expect_exception(get_request(&a, incomplete, "X"), ExceptionKind::InvalidRegion);
    set_bounds(&a, incomplete, "Y", 3, 4);
    commit(&a, &[incomplete]);
    assert_eq!(bounds(&a, incomplete, "X"), (1, 2));
    assert_eq!(bounds(&a, incomplete, "Y"), (3, 4));
    // A region without dimensions needs the commit too, and nothing else.
    let without = create(&a, &[]);
    a.expect_exception(register_request_for_template(&a, without), ExceptionKind::InvalidRegion);
    commit(&a, &[without]);
    a.call_ok(register_request_for_template(&a, without));
}

/// A registration of a `Note` (published on the way) that names the region for the attribute `Text`.
fn register_request_for_template(
    f: &TestFederate,
    region: RegionHandle,
) -> proto::RegisterObjectInstanceWithRegionsRequest {
    let note = f.publish("Note", &["Text"]);
    register_request(note, &[f.attribute(note, "Text")], &[region])
}

// ---------------------------------------------------------------------------------------------------
// Delete Region (9.4)

#[test]
fn delete_region_removes_templates_and_specifications() {
    let rti = TestRti::new();
    let [a, b] = federation(&rti);
    let template = create(&a, &["X"]);
    let specification = spec(&a, &[("X", 0, 1)]);
    let foreign = spec(&b, &[("X", 0, 1)]);
    a.expect_exception(delete_request(foreign), ExceptionKind::RegionNotCreatedByThisFederate);
    a.call_ok(delete_request(template));
    a.call_ok(delete_request(specification));

    // The handles designate nothing any more, in every service.
    for region in [template, specification, RegionHandle(999)] {
        a.expect_exception(delete_request(region), ExceptionKind::InvalidRegion);
        a.expect_exception(get_request(&a, region, "X"), ExceptionKind::InvalidRegion);
        a.expect_exception(set_request(&a, region, "X", 0, 1), ExceptionKind::InvalidRegion);
        a.expect_exception(commit_request(&[region]), ExceptionKind::InvalidRegion);
    }
    for region in [malformed_region(), None] {
        a.expect_exception(proto::DeleteRegionRequest { region }, ExceptionKind::InvalidRegion);
    }
    // Handles are not used again.
    assert!(create(&a, &["X"]).0 > foreign.0);
    assert_eq!(bounds(&b, foreign, "X"), (0, 1));
}

#[test]
fn delete_region_is_refused_while_the_region_is_in_use() {
    let rti = TestRti::new();
    let Tracks { a, b, track, position, speed, .. } = tracks(&rti);
    let in_use = ExceptionKind::RegionInUseForUpdateOrSubscription;

    // Used for update of an instance attribute.
    let update = spec(&a, &[("X", 0, 10)]);
    let instance = register_with(&a, track, &[position], &[update]);
    a.expect_exception(delete_request(update), in_use);
    a.call_ok(associate_request(instance, &[speed], &[update]));
    a.call_ok(unassociate_request(instance, &[position], &[update]));
    a.expect_exception(delete_request(update), in_use);
    // The creator check comes first, also for a region that is in use.
    b.expect_exception(delete_request(update), ExceptionKind::RegionNotCreatedByThisFederate);
    a.call_ok(unassociate_request(instance, &[speed], &[update]));
    a.call_ok(delete_request(update));

    // Used for subscription of a class attribute.
    let subscription = spec(&b, &[("X", 0, 10)]);
    subscribe_with(&b, track, &[position, speed], &[subscription]);
    b.callbacks();
    b.expect_exception(delete_request(subscription), in_use);
    b.call_ok(unsubscribe_request(track, &[position], &[subscription]));
    b.expect_exception(delete_request(subscription), in_use);
    b.call_ok(unsubscribe_request(track, &[speed], &[subscription]));
    b.call_ok(delete_request(subscription));

    // Used for subscription of an interaction class.
    let event = b.interaction_class("Event");
    let interaction = spec(&b, &[("X", 0, 10)]);
    b.call_ok(subscribe_interaction_request(event, &[interaction], false));
    b.expect_exception(delete_request(interaction), in_use);
    b.call_ok(unsubscribe_interaction_request(event, &[interaction]));
    b.call_ok(delete_request(interaction));

    // An association that waits for ownership does not use the region (9.1.3.2 a): b knows the instance
    // and associates a region with an attribute a owns. A subscription with the same region does.
    let waiting = spec(&b, &[("Y", 0, 10)]);
    b.subscribe("Track", &["Position"]);
    b.callbacks();
    b.call_ok(associate_request(instance, &[position], &[waiting]));
    subscribe_with(&b, track, &[speed], &[waiting]);
    b.expect_exception(delete_request(waiting), in_use);
    b.call_ok(unsubscribe_request(track, &[speed], &[waiting]));
    b.call_ok(delete_request(waiting));
}

/// 9.4 with 9.1.3.2 a: a region that only associations waiting for ownership use is not in use, and Delete
/// Region takes it. The associations lose it: when the federate acquires the attribute, its other regions
/// are in effect, or the default region when it had no other.
#[test]
fn a_region_only_waiting_associations_use_is_deleted_with_them() {
    let rti = TestRti::new();
    let Tracks { a, b, c, track, position, speed, .. } = tracks(&rti);
    b.publish("Track", &["Position", "Speed"]);
    b.subscribe("Track", &["Position"]);
    // C hears updates from the X range [50, 60) only.
    let far = spec(&c, &[("X", 50, 60)]);
    subscribe_with(&c, track, &[position, speed], &[far]);
    let instance = a.register("Track");
    assert_eq!(discovered(&b), [instance]);
    assert_eq!(discovered(&c), [instance]);

    // B associates regions with attributes A owns: the associations wait. Position gets a region away from
    // C alone, Speed the same region and one that overlaps C.
    let near = spec(&b, &[("X", 0, 10)]);
    let overlapping = spec(&b, &[("X", 55, 56)]);
    b.call_ok(associate_request(instance, &[position], &[near]));
    b.call_ok(associate_request(instance, &[speed], &[near, overlapping]));
    b.call_ok(delete_request(near));
    b.expect_exception(delete_request(near), ExceptionKind::InvalidRegion);

    // B acquires both attributes: Position uses the default region, which overlaps every region, Speed the
    // region left in its association. Had `near` stayed in the association of Position, the update would
    // not reach C.
    a.call_ok(proto::UnconditionalAttributeOwnershipDivestitureRequest {
        object_instance: Some(instance.to_proto()),
        attributes: Some(convert::encode_handle_set([position, speed])),
        user_supplied_tag: bytes(""),
    });
    b.call_ok(proto::AttributeOwnershipAcquisitionIfAvailableRequest {
        object_instance: Some(instance.to_proto()),
        desired_attributes: Some(convert::encode_handle_set([position, speed])),
        user_supplied_tag: bytes(""),
    });
    let acquired = b.callbacks().iter().any(|callback| {
        matches!(callback, Callback::AttributeOwnershipAcquisitionNotification(acquired)
            if acquired.secured_attributes.as_ref().map(set_of) == Some(BTreeSet::from([position, speed])))
    });
    assert!(acquired, "B owns both attributes");
    a.callbacks();
    c.callbacks();
    b.update(instance, &[(position, "p")], "position");
    expect_reflected(&c, &[&[(position, "p")]]);
    b.update(instance, &[(speed, "s")], "speed");
    expect_reflected(&c, &[&[(speed, "s")]]);
    // The region that overlaps C is in use now, in effect for Speed.
    b.expect_exception(delete_request(overlapping), ExceptionKind::RegionInUseForUpdateOrSubscription);
}

#[test]
fn a_region_is_free_again_when_what_used_it_is_gone() {
    let rti = TestRti::new();
    let Tracks { a, b, track, position, speed, .. } = tracks(&rti);
    let in_use = ExceptionKind::RegionInUseForUpdateOrSubscription;
    let first = spec(&a, &[("X", 0, 10)]);
    let second = spec(&a, &[("X", 0, 10)]);
    b.subscribe("Track", &["Position", "Speed"]);

    // The object instance is deleted.
    let deleted = register_with(&a, track, &[position, speed], &[first]);
    a.expect_exception(delete_request(first), in_use);
    a.delete(deleted, "gone");
    a.call_ok(delete_request(first));

    // The federate stops owning the instance attributes: the associations are lost (9.1.3.2 a).
    let instance = register_with(&a, track, &[position, speed], &[second]);
    a.expect_exception(delete_request(second), in_use);
    a.call_ok(proto::UnpublishObjectClassAttributesRequest {
        object_class: Some(track.to_proto()),
        attributes: Some(attributes([position.0])),
    });
    a.expect_exception(delete_request(second), in_use);
    a.call_ok(proto::UnpublishObjectClassAttributesRequest {
        object_class: Some(track.to_proto()),
        attributes: Some(attributes([speed.0])),
    });
    a.call_ok(delete_request(second));
    let known =
        b.call_ok(proto::GetKnownObjectClassHandleRequest { object_instance: Some(instance.to_proto()) });
    assert_eq!(class_of(&known.result), track, "the instance itself is still there");
}

// ---------------------------------------------------------------------------------------------------
// reading callbacks

/// Attribute values by attribute, as text.
type Values = BTreeMap<AttributeHandle, String>;

/// The regions conveyed with a callback, or `None` when the argument is absent.
type Extents = Option<BTreeSet<convert::Extent>>;

fn values(list: &[(AttributeHandle, &str)]) -> Values {
    list.iter().map(|(attribute, value)| (*attribute, (*value).to_owned())).collect()
}

fn tag_of(tag: &Bytes) -> String {
    String::from_utf8_lossy(tag).into_owned()
}

/// The object instances `f` has discovered since the last look, in order; it got no other callback.
#[track_caller]
fn discovered(f: &TestFederate) -> Vec<ObjectInstanceHandle> {
    f.take::<proto::DiscoverObjectInstance>().iter().map(|d| instance_of(&d.object_instance)).collect()
}

/// Asserts that `f` got exactly these Reflect Attribute Values callbacks since the last look, in any
/// order, and no other callback. One element per callback: the values of one passel.
#[track_caller]
fn expect_reflected(f: &TestFederate, expected: &[&[(AttributeHandle, &str)]]) {
    let mut reflected: Vec<Values> =
        f.take::<proto::ReflectAttributeValues>().iter().map(|r| values_of(&r.attribute_values)).collect();
    reflected.sort();
    let mut expected: Vec<Values> = expected.iter().map(|passel| values(passel)).collect();
    expected.sort();
    assert_eq!(reflected, expected);
}

/// The user-supplied tags of the interactions `f` received since the last look, in order; it got no
/// other callback.
#[track_caller]
fn received(f: &TestFederate) -> Vec<String> {
    f.take::<proto::ReceiveInteraction>().iter().map(|r| tag_of(&r.user_supplied_tag)).collect()
}

/// One attribute set / region set pair.
fn pair(
    attributes: &[AttributeHandle],
    regions: &[RegionHandle],
) -> Option<proto::AttributeSetRegionSetPairList> {
    pairs(&[(attributes, regions)])
}

const CONTEXT: ExceptionKind = ExceptionKind::InvalidRegionContext;
const NOT_CREATED: ExceptionKind = ExceptionKind::RegionNotCreatedByThisFederate;
const INVALID: ExceptionKind = ExceptionKind::InvalidRegion;
const IN_USE: ExceptionKind = ExceptionKind::RegionInUseForUpdateOrSubscription;

// ---------------------------------------------------------------------------------------------------
// Register Object Instance With Regions (9.5)

#[test]
fn register_with_regions_associates_the_regions_from_the_start() {
    let rti = TestRti::new();
    let Tracks { a, b, c, track, position, speed, label, .. } = tracks(&rti);
    let near = spec(&b, &[("X", 0, 10)]);
    let far = spec(&c, &[("X", 50, 60)]);
    subscribe_with(&b, track, &[position, speed], &[near]);
    subscribe_with(&c, track, &[position, speed], &[far]);
    let update = spec(&a, &[("X", 5, 6)]);
    let wide = spec(&a, &[("X", 55, 56)]);

    // Position uses the region, the other attributes the default region.
    let first = register_with(&a, track, &[position], &[update]);
    let discovery: proto::DiscoverObjectInstance = b.expect();
    assert_eq!(instance_of(&discovery.object_instance), first);
    assert_eq!(class_of(&discovery.object_class), track);
    assert_eq!(federate_of(&discovery.producing_federate), a.handle);
    assert_eq!(discovered(&c), [first], "through Speed, whose default region overlaps every region");
    a.update(first, &[(position, "p"), (speed, "s")], "tag");
    expect_reflected(&b, &[&[(position, "p")], &[(speed, "s")]]);
    expect_reflected(&c, &[&[(speed, "s")]]);

    // An instance all of whose attributes use the region is discovered only where it overlaps.
    let second = register_with(&a, track, &[position, speed, label], &[update]);
    assert_eq!(discovered(&b), [second]);
    c.expect_no_callbacks();

    // The pairs are united per attribute (9.1.1): Speed uses both regions.
    let request = proto::RegisterObjectInstanceWithRegionsRequest {
        object_class: Some(track.to_proto()),
        attributes_and_regions: pairs(&[
            (&[position, speed, label][..], &[update][..]),
            (&[speed][..], &[wide][..]),
        ]),
    };
    let third = instance_of(&a.call_ok(request).result);
    assert_eq!(discovered(&b), [third]);
    assert_eq!(discovered(&c), [third]);
    a.update(third, &[(position, "p"), (speed, "s")], "tag");
    expect_reflected(&b, &[&[(position, "p")], &[(speed, "s")]]);
    expect_reflected(&c, &[&[(speed, "s")]]);

    // An empty region set leaves the attributes with the default region.
    let fourth = register_with(&a, track, &[position, speed, label], &[]);
    assert_eq!(discovered(&b), [fourth]);
    assert_eq!(discovered(&c), [fourth]);

    a.expect_exception(delete_request(update), IN_USE);
    a.expect_exception(delete_request(wide), IN_USE);
    a.expect_no_callbacks();
}

#[test]
fn register_with_name_and_regions_checks_the_name_last() {
    let rti = TestRti::new();
    let Tracks { a, b, track, position, .. } = tracks(&rti);
    let region = spec(&a, &[("X", 0, 10)]);
    let level = spec(&a, &[("Level", 0, 1)]);
    let near = spec(&b, &[("X", 5, 6)]);
    subscribe_with(&b, track, &[position], &[near]);
    let named =
        |regions: &[RegionHandle], name: &str| proto::RegisterObjectInstanceWithNameAndRegionsRequest {
            object_class: Some(track.to_proto()),
            attributes_and_regions: pair(&[position], regions),
            object_instance_name: name.to_owned(),
        };
    a.call_ok(proto::ReserveObjectInstanceNameRequest { object_instance_name: "tango".to_owned() });
    let _: proto::ObjectInstanceNameReservationSucceeded = a.expect();
    b.call_ok(proto::ReserveObjectInstanceNameRequest { object_instance_name: "of b".to_owned() });
    let _: proto::ObjectInstanceNameReservationSucceeded = b.expect();

    for name in ["free", "of b"] {
        a.expect_exception(named(&[region], name), ExceptionKind::ObjectInstanceNameNotReserved);
        a.expect_exception(named(&[level], name), CONTEXT);
    }
    b.expect_no_callbacks();
    let instance = instance_of(&a.call_ok(named(&[region], "tango")).result);
    let discovery: proto::DiscoverObjectInstance = b.expect();
    assert_eq!(instance_of(&discovery.object_instance), instance);
    assert_eq!(discovery.object_instance_name, "tango");
    // The reservation is still held, but the name is in use; the regions are checked before.
    a.expect_exception(named(&[region], "tango"), ExceptionKind::ObjectInstanceNameInUse);
    a.expect_exception(named(&[RegionHandle(999)], "tango"), INVALID);
    a.expect_exception(named(&[near], "tango"), NOT_CREATED);
    b.expect_no_callbacks();
}

#[test]
fn register_with_regions_exceptions_in_precedence_order() {
    let rti = TestRti::new();
    let Tracks { a, b, c, track, air_track, position, speed, altitude, .. } = tracks(&rti);
    b.publish("Track", &["Position"]);
    c.subscribe("Track", &["Position", "Speed"]);
    let own = spec(&a, &[("X", 0, 10)]);
    let level = spec(&a, &[("Level", 0, 1)]);
    let template = create(&a, &["X"]);
    let foreign = spec(&b, &[("X", 0, 10)]);
    let unknown = RegionHandle(999);

    // The regions: a dimension that is not available at the class, the region of another federate, no
    // region specification. Each wins over the ones before.
    a.expect_exception(register_request(track, &[position], &[own, level]), CONTEXT);
    a.expect_exception(register_request(track, &[position], &[level, foreign]), NOT_CREATED);
    for region in [unknown, template] {
        a.expect_exception(register_request(track, &[position], &[level, foreign, region]), INVALID);
    }
    let mut malformed = register_request(track, &[position], &[level, foreign]);
    let list = malformed.attributes_and_regions.as_mut().expect("the pairs");
    let set = list.attribute_set_region_set_pair[0].region_set.as_mut().expect("the regions");
    set.region_handle.push(malformed_region().expect("a handle"));
    a.expect_exception(malformed, INVALID);

    // The publication ranks above the regions, the definitions above the publication.
    b.expect_exception(
        register_request(track, &[position, speed], &[unknown]),
        ExceptionKind::AttributeNotPublished,
    );
    c.expect_exception(
        register_request(track, &[position], &[unknown]),
        ExceptionKind::ObjectClassNotPublished,
    );
    for attribute in [altitude, AttributeHandle(9999)] {
        c.expect_exception(
            register_request(track, &[attribute], &[unknown]),
            ExceptionKind::AttributeNotDefined,
        );
    }
    for class in [Some(object_class(9999)), None] {
        let request = proto::RegisterObjectInstanceWithRegionsRequest {
            object_class: class,
            ..register_request(track, &[AttributeHandle(9999)], &[unknown])
        };
        c.expect_exception(request, ExceptionKind::ObjectClassNotDefined);
    }
    c.expect_no_callbacks();

    // Level is an available dimension of the subclass.
    let air = register_with(&a, air_track, &[altitude], &[level]);
    // A region that is paired with no attribute is not used: its dimensions do not matter.
    let plain = register_with(&a, track, &[], &[level]);
    // Nothing else was registered, and the regions of the refused invocations are not in use.
    assert_eq!(discovered(&c), [air, plain]);
    a.call_ok(delete_request(own));
    a.call_ok(delete_request(template));
    a.expect_exception(delete_request(level), IN_USE);
}

// ---------------------------------------------------------------------------------------------------
// Associate Regions For Updates (9.6), Unassociate Regions For Updates (9.7)

#[test]
fn associate_and_unassociate_change_what_an_update_reaches() {
    let rti = TestRti::new();
    let Tracks { a, b, c, track, position, speed, .. } = tracks(&rti);
    let middle = spec(&b, &[("X", 20, 30)]);
    subscribe_with(&b, track, &[position, speed], &[middle]);
    let instance = a.register("Track");
    assert_eq!(discovered(&b), [instance], "the default region overlaps every region with a dimension");
    let update = |text: &str| a.update(instance, &[(position, text), (speed, text)], "tag");
    update("1");
    expect_reflected(&b, &[&[(position, "1"), (speed, "1")]]);

    let low = spec(&a, &[("X", 0, 10)]);
    let inside = spec(&a, &[("X", 25, 26)]);
    a.call_ok(associate_request(instance, &[position], &[low]));
    update("2");
    expect_reflected(&b, &[&[(speed, "2")]]);
    // A second region is added to the first one; associating a region twice changes nothing.
    a.call_ok(associate_request(instance, &[position], &[inside]));
    a.call_ok(associate_request(instance, &[position], &[inside, low]));
    update("3");
    expect_reflected(&b, &[&[(position, "3")], &[(speed, "3")]]);
    a.call_ok(unassociate_request(instance, &[position], &[inside]));
    update("4");
    expect_reflected(&b, &[&[(speed, "4")]]);
    // Without associated region the attribute uses the default region again; a region that is not
    // associated with an attribute is ignored.
    a.call_ok(unassociate_request(instance, &[position, speed], &[low, inside]));
    update("5");
    expect_reflected(&b, &[&[(position, "5"), (speed, "5")]]);
    a.call_ok(delete_request(low));
    a.call_ok(delete_request(inside));
    // An empty region set changes nothing.
    a.call_ok(associate_request(instance, &[position], &[]));
    a.call_ok(unassociate_request(instance, &[position], &[]));
    update("6");
    expect_reflected(&b, &[&[(position, "6"), (speed, "6")]]);
    a.expect_no_callbacks();
    c.expect_no_callbacks();
}

#[test]
fn an_association_that_makes_regions_overlap_makes_the_instance_discovered() {
    let rti = TestRti::new();
    let Tracks { a, b, track, position, speed, label, .. } = tracks(&rti);
    let low = spec(&b, &[("X", 0, 10)]);
    subscribe_with(&b, track, &[position], &[low]);
    let far = spec(&a, &[("X", 90, 100)]);
    let near = spec(&a, &[("X", 5, 6)]);
    let instance = register_with(&a, track, &[position, speed, label], &[far]);
    b.expect_no_callbacks();
    // Speed is not subscribed by b: its regions do not matter.
    a.call_ok(associate_request(instance, &[speed], &[near]));
    b.expect_no_callbacks();
    a.call_ok(associate_request(instance, &[position], &[near]));
    assert_eq!(discovered(&b), [instance]);
    a.update(instance, &[(position, "p")], "tag");
    expect_reflected(&b, &[&[(position, "p")]]);
    // Known stays known; the values just do not arrive any more.
    a.call_ok(unassociate_request(instance, &[position], &[near]));
    a.update(instance, &[(position, "q")], "tag");
    b.expect_no_callbacks();

    // The association of a federate that does not own the attribute waits for the ownership
    // (9.1.3.2): the regions of the owner decide, and the waiting region is not in use (9.4).
    let waiting = spec(&b, &[("X", 0, 100)]);
    b.call_ok(associate_request(instance, &[position], &[waiting]));
    a.update(instance, &[(position, "r")], "tag");
    b.expect_no_callbacks();
    b.call_ok(delete_request(waiting));
    a.expect_no_callbacks();
}

#[test]
fn associate_and_unassociate_exceptions_in_precedence_order() {
    let rti = TestRti::new();
    let Tracks { a, b, c, position, altitude, .. } = tracks(&rti);
    b.subscribe("Track", &["Position"]);
    let instance = a.register("Track");
    let air = a.register("Track.AirTrack");
    assert_eq!(discovered(&b), [instance, air]);
    let own = spec(&a, &[("X", 0, 10)]);
    let level = spec(&a, &[("Level", 0, 1)]);
    let template = create(&a, &["X"]);
    let foreign = spec(&b, &[("X", 0, 10)]);
    let level_of_b = spec(&b, &[("Level", 0, 1)]);
    let unknown = RegionHandle(999);
    let undefined = AttributeHandle(9999);

    a.expect_exception(associate_request(instance, &[position], &[own, level]), CONTEXT);
    a.expect_exception(associate_request(instance, &[position], &[level, foreign]), NOT_CREATED);
    for region in [unknown, template] {
        a.expect_exception(associate_request(instance, &[position], &[level, foreign, region]), INVALID);
    }
    for attribute in [altitude, undefined] {
        a.expect_exception(
            associate_request(instance, &[attribute], &[unknown]),
            ExceptionKind::AttributeNotDefined,
        );
    }
    // c does not know the object instance.
    c.expect_exception(
        associate_request(instance, &[undefined], &[unknown]),
        ExceptionKind::ObjectInstanceNotKnown,
    );
    for handle in [Some(object_instance(9999)), None] {
        let request = proto::AssociateRegionsForUpdatesRequest {
            object_instance: handle,
            ..associate_request(instance, &[undefined], &[unknown])
        };
        a.expect_exception(request, ExceptionKind::ObjectInstanceNotKnown);
    }
    // The known class decides which attributes and dimensions are available: a knows the second
    // instance as an AirTrack, b as a Track.
    a.call_ok(associate_request(air, &[altitude], &[level]));
    b.expect_exception(
        associate_request(air, &[altitude], &[level_of_b]),
        ExceptionKind::AttributeNotDefined,
    );
    b.expect_exception(associate_request(air, &[position], &[level_of_b]), CONTEXT);
    b.call_ok(associate_request(air, &[position], &[foreign]));

    // Unassociate: the same without the region context.
    a.call_ok(unassociate_request(instance, &[position], &[level]));
    a.expect_exception(unassociate_request(instance, &[position], &[level, foreign]), NOT_CREATED);
    for region in [unknown, template] {
        a.expect_exception(unassociate_request(instance, &[position], &[foreign, region]), INVALID);
    }
    for attribute in [altitude, undefined] {
        a.expect_exception(
            unassociate_request(instance, &[attribute], &[unknown]),
            ExceptionKind::AttributeNotDefined,
        );
    }
    c.expect_exception(
        unassociate_request(instance, &[undefined], &[unknown]),
        ExceptionKind::ObjectInstanceNotKnown,
    );
    for handle in [Some(object_instance(9999)), None] {
        let request = proto::UnassociateRegionsForUpdatesRequest {
            object_instance: handle,
            ..unassociate_request(instance, &[undefined], &[unknown])
        };
        a.expect_exception(request, ExceptionKind::ObjectInstanceNotKnown);
    }

    // The refused invocations associated nothing and removed nothing.
    a.call_ok(delete_request(own));
    a.expect_exception(delete_request(level), IN_USE);
    a.call_ok(unassociate_request(air, &[altitude], &[level]));
    a.call_ok(delete_request(level));
}

// ---------------------------------------------------------------------------------------------------
// Subscribe Object Class Attributes With Regions (9.8), Unsubscribe ... With Regions (9.9)

#[test]
fn subscriptions_with_regions_are_independent_of_plain_subscriptions() {
    let rti = TestRti::new();
    let Tracks { a, b, c, track, position, speed, label, .. } = tracks(&rti);
    let update = spec(&a, &[("X", 55, 56)]);
    let instance = register_with(&a, track, &[position, speed, label], &[update]);
    let low = spec(&b, &[("X", 0, 10)]);
    let high = spec(&b, &[("X", 50, 60)]);
    let send = |text: &str| a.update(instance, &[(position, text), (speed, text), (label, text)], "tag");

    // An empty region set subscribes nothing, and a region that does not overlap brings nothing.
    subscribe_with(&b, track, &[position], &[]);
    subscribe_with(&b, track, &[position], &[low]);
    send("1");
    b.expect_no_callbacks();
    // A second region for Position, passively, and the plain subscription of Speed.
    b.call_ok(subscribe_request(track, &[position], &[high], false));
    assert_eq!(discovered(&b), [instance]);
    b.subscribe("Track", &["Speed"]);
    send("2");
    expect_reflected(&b, &[&[(position, "2"), (speed, "2")]]);

    // Unsubscribe With Regions removes the named regions only; the plain subscription stays.
    b.call_ok(unsubscribe_request(track, &[position, speed], &[high]));
    b.expect_exception(delete_request(low), IN_USE);
    send("3");
    expect_reflected(&b, &[&[(speed, "3")]]);
    // Regions that are not subscribed for an attribute are ignored, and so is an empty set.
    b.call_ok(unsubscribe_request(track, &[position, label], &[high, low]));
    b.call_ok(unsubscribe_request(track, &[speed], &[]));
    b.call_ok(delete_request(low));
    b.call_ok(delete_request(high));
    send("4");
    expect_reflected(&b, &[&[(speed, "4")]]);

    // The plain Unsubscribe does not remove a subscription with regions (9.1.5).
    let wide = spec(&c, &[("X", 0, 100)]);
    subscribe_with(&c, track, &[label], &[wide]);
    c.subscribe("Track", &["Label", "Speed"]);
    assert_eq!(discovered(&c), [instance]);
    c.call_ok(proto::UnsubscribeObjectClassAttributesRequest {
        object_class: Some(track.to_proto()),
        attributes: Some(attributes([label.0, speed.0])),
    });
    send("5");
    expect_reflected(&c, &[&[(label, "5")]]);
    expect_reflected(&b, &[&[(speed, "5")]]);
    c.expect_exception(delete_request(wide), IN_USE);
    a.expect_no_callbacks();
}

#[test]
fn subscribe_with_regions_passively_and_with_an_update_rate() {
    let rti = TestRti::new();
    let Tracks { a, b, c, track, position, .. } = tracks(&rti);
    let instance = a.register("Track");
    let of_b = spec(&b, &[("X", 0, 10)]);
    let of_c = spec(&c, &[("Y", 0, 10)]);
    b.call_ok(subscribe_request(track, &[position], &[of_b], false));
    c.call_ok(proto::SubscribeObjectClassAttributesWithRegionsAndRateRequest {
        object_class: Some(track.to_proto()),
        attributes_and_regions: pair(&[position], &[of_c]),
        active: true,
        update_rate_designator: "Slow".to_owned(),
    });
    assert_eq!(discovered(&b), [instance]);
    assert_eq!(discovered(&c), [instance]);
    a.update(instance, &[(position, "p")], "tag");
    expect_reflected(&b, &[&[(position, "p")]]);
    expect_reflected(&c, &[&[(position, "p")]]);

    // The same region again with the other nature is still one subscription of the region.
    b.call_ok(subscribe_request(track, &[position], &[of_b], true));
    b.call_ok(unsubscribe_request(track, &[position], &[of_b]));
    b.call_ok(delete_request(of_b));
    a.update(instance, &[(position, "q")], "tag");
    b.expect_no_callbacks();
    expect_reflected(&c, &[&[(position, "q")]]);
}

#[test]
fn subscribe_and_unsubscribe_with_regions_exceptions_in_precedence_order() {
    let rti = TestRti::new();
    let Tracks { a, b, track, air_track, position, altitude, .. } = tracks(&rti);
    let instance = a.register("Track");
    let own = spec(&b, &[("X", 0, 10)]);
    let level = spec(&b, &[("Level", 0, 1)]);
    let template = create(&b, &["X"]);
    let foreign = spec(&a, &[("X", 0, 10)]);
    let unknown = RegionHandle(999);
    let undefined = AttributeHandle(9999);

    b.expect_exception(subscribe_request(track, &[position], &[own, level], true), CONTEXT);
    b.expect_exception(subscribe_request(track, &[position], &[level, foreign], true), NOT_CREATED);
    for region in [unknown, template] {
        b.expect_exception(subscribe_request(track, &[position], &[level, foreign, region], false), INVALID);
    }
    for attribute in [altitude, undefined] {
        b.expect_exception(
            subscribe_request(track, &[attribute], &[unknown], true),
            ExceptionKind::AttributeNotDefined,
        );
    }
    for class in [Some(object_class(9999)), None] {
        let request = proto::SubscribeObjectClassAttributesWithRegionsRequest {
            object_class: class,
            ..subscribe_request(track, &[undefined], &[unknown], true)
        };
        b.expect_exception(request, ExceptionKind::ObjectClassNotDefined);
    }

    // The alternative with an update rate designator: the designator is checked before everything.
    let rated =
        |class: Option<ObjectClassHandle>, attribute: AttributeHandle, region: RegionHandle, rate: &str| {
            proto::SubscribeObjectClassAttributesWithRegionsAndRateRequest {
                object_class: class.map(|class| class.to_proto()),
                attributes_and_regions: pair(&[attribute], &[region]),
                active: true,
                update_rate_designator: rate.to_owned(),
            }
        };
    let at_track = Some(track);
    b.expect_exception(rated(None, undefined, unknown, "Fast"), ExceptionKind::InvalidUpdateRateDesignator);
    b.expect_exception(rated(at_track, position, own, "Fast"), ExceptionKind::InvalidUpdateRateDesignator);
    b.expect_exception(rated(None, undefined, unknown, "Slow"), ExceptionKind::ObjectClassNotDefined);
    b.expect_exception(rated(at_track, altitude, unknown, "Slow"), ExceptionKind::AttributeNotDefined);
    b.expect_exception(rated(at_track, position, unknown, "Slow"), INVALID);
    b.expect_exception(rated(at_track, position, foreign, "Slow"), NOT_CREATED);
    b.expect_exception(rated(at_track, position, level, "Slow"), CONTEXT);

    // Nothing was subscribed: the instance of a, which uses the default region, was not discovered.
    b.expect_no_callbacks();
    b.call_ok(delete_request(own));
    // Level is an available dimension of the subclass.
    subscribe_with(&b, air_track, &[altitude, position], &[level]);

    // Unsubscribe: the same without the region context.
    b.call_ok(unsubscribe_request(track, &[position], &[level]));
    b.expect_exception(unsubscribe_request(track, &[position], &[level, foreign]), NOT_CREATED);
    for region in [unknown, template] {
        b.expect_exception(unsubscribe_request(track, &[position], &[foreign, region]), INVALID);
    }
    for attribute in [altitude, undefined] {
        b.expect_exception(
            unsubscribe_request(track, &[attribute], &[unknown]),
            ExceptionKind::AttributeNotDefined,
        );
    }
    for class in [Some(object_class(9999)), None] {
        let request = proto::UnsubscribeObjectClassAttributesWithRegionsRequest {
            object_class: class,
            ..unsubscribe_request(track, &[undefined], &[unknown])
        };
        b.expect_exception(request, ExceptionKind::ObjectClassNotDefined);
    }
    // The refused invocations removed nothing: the subscription at the subclass is still there.
    b.expect_exception(delete_request(level), IN_USE);
    b.expect_no_callbacks();
    a.delete(instance, "done");
}

// ---------------------------------------------------------------------------------------------------
// Subscribe Interaction Class With Regions (9.10), Unsubscribe Interaction Class With Regions (9.11)

#[test]
fn interaction_subscriptions_with_regions_are_independent_of_plain_subscriptions() {
    let rti = TestRti::new();
    let Events { a, b, c, event, text, .. } = events(&rti);
    let sent = spec(&a, &[("X", 55, 56)]);
    let low = spec(&b, &[("X", 0, 10)]);
    let high = spec(&b, &[("X", 50, 60)]);
    let send = |tag: &str| {
        a.call_ok(send_request(event, &[(text, "hello")], &[sent], tag));
    };

    // An empty region set subscribes nothing, and a region that does not overlap brings nothing.
    b.call_ok(subscribe_interaction_request(event, &[], true));
    b.call_ok(subscribe_interaction_request(event, &[low], true));
    send("1");
    b.expect_no_callbacks();
    // A second region, passively.
    b.call_ok(subscribe_interaction_request(event, &[high], false));
    send("2");
    let interaction: proto::ReceiveInteraction = b.expect();
    assert_eq!(interaction_of(&interaction.interaction_class), event);
    assert_eq!(parameters_of(&interaction.parameter_values), BTreeMap::from([(text, "hello".to_owned())]));
    assert_eq!(interaction.user_supplied_tag, bytes("2"));
    assert_eq!(federate_of(&interaction.producing_federate), a.handle);
    // The same region again with the other nature is still one subscription of the region.
    b.call_ok(subscribe_interaction_request(event, &[high], true));
    b.call_ok(unsubscribe_interaction_request(event, &[high]));
    send("3");
    b.expect_no_callbacks();
    // Regions that are not subscribed are ignored, and so is an empty set.
    b.call_ok(unsubscribe_interaction_request(event, &[high, low]));
    b.call_ok(unsubscribe_interaction_request(event, &[]));
    b.call_ok(delete_request(low));
    b.call_ok(delete_request(high));

    // The plain subscription and the one with regions do not touch each other (9.1.5).
    let of_c = spec(&c, &[("X", 0, 100)]);
    c.call_ok(subscribe_interaction_request(event, &[of_c], true));
    c.subscribe_interaction("Event");
    c.call_ok(proto::UnsubscribeInteractionClassRequest { interaction_class: Some(event.to_proto()) });
    send("4");
    assert_eq!(received(&c), ["4"]);
    c.subscribe_interaction("Event");
    c.call_ok(unsubscribe_interaction_request(event, &[of_c]));
    c.call_ok(delete_request(of_c));
    send("5");
    assert_eq!(received(&c), ["5"]);
    c.call_ok(proto::UnsubscribeInteractionClassRequest { interaction_class: Some(event.to_proto()) });
    send("6");
    c.expect_no_callbacks();
    a.expect_no_callbacks();
}

#[test]
fn interaction_subscription_with_regions_exceptions_in_precedence_order() {
    let rti = TestRti::new();
    let Events { a, b, event, alarm, .. } = events(&rti);
    let own = spec(&b, &[("X", 0, 10)]);
    let other = spec(&b, &[("Y", 0, 10)]);
    let template = create(&b, &["X"]);
    let foreign = spec(&a, &[("X", 0, 10)]);
    let unknown = RegionHandle(999);

    // Y is not an available dimension of Event.
    b.expect_exception(subscribe_interaction_request(event, &[own, other], true), CONTEXT);
    b.expect_exception(subscribe_interaction_request(event, &[other, foreign], true), NOT_CREATED);
    for region in [unknown, template] {
        b.expect_exception(subscribe_interaction_request(event, &[other, foreign, region], false), INVALID);
    }
    let malformed = proto::SubscribeInteractionClassWithRegionsRequest {
        regions: Some(proto::RegionHandleSet {
            region_handle: vec![other.to_proto(), malformed_region().expect("a handle")],
        }),
        ..subscribe_interaction_request(event, &[], true)
    };
    b.expect_exception(malformed, INVALID);
    for class in [Some(interaction_class(9999)), None] {
        let request = proto::SubscribeInteractionClassWithRegionsRequest {
            interaction_class: class,
            ..subscribe_interaction_request(event, &[unknown], true)
        };
        b.expect_exception(request, ExceptionKind::InteractionClassNotDefined);
    }
    // Nothing was subscribed.
    a.call_ok(send_request(event, &[], &[foreign], "tag"));
    b.expect_no_callbacks();
    // Y is an available dimension of the subclass.
    b.call_ok(subscribe_interaction_request(alarm, &[other], true));

    // Unsubscribe: the same without the region context.
    b.call_ok(unsubscribe_interaction_request(event, &[other]));
    b.expect_exception(unsubscribe_interaction_request(event, &[other, foreign]), NOT_CREATED);
    for region in [unknown, template] {
        b.expect_exception(unsubscribe_interaction_request(event, &[foreign, region]), INVALID);
    }
    for class in [Some(interaction_class(9999)), None] {
        let request = proto::UnsubscribeInteractionClassWithRegionsRequest {
            interaction_class: class,
            ..unsubscribe_interaction_request(event, &[unknown])
        };
        b.expect_exception(request, ExceptionKind::InteractionClassNotDefined);
    }
    // The refused invocations removed nothing: the subscription at the subclass is still there.
    b.expect_exception(delete_request(other), IN_USE);
    b.call_ok(delete_request(own));
}

#[test]
fn service_reports_and_their_subscription_with_regions_exclude_each_other() {
    let rti = TestRti::new();
    let [a, b] = federation(&rti);
    let reports = a.interaction_class("HLAmanager.HLAfederate.HLAreport.HLAreportServiceInvocation");
    let of_a = spec(&a, &[]);
    let of_b = spec(&b, &[]);
    a.call_ok(proto::SetServiceReportingSwitchRequest { value: true });
    let reported = ExceptionKind::FederateServiceInvocationsAreBeingReportedViaMOM;
    a.expect_exception(subscribe_interaction_request(reports, &[of_a], true), reported);
    a.expect_exception(subscribe_interaction_request(reports, &[], false), reported);
    // The exception has the lowest precedence of the service.
    a.expect_exception(subscribe_interaction_request(reports, &[of_b], true), NOT_CREATED);
    a.expect_exception(subscribe_interaction_request(reports, &[RegionHandle(999)], true), INVALID);
    // Its other subscriptions, and the same subscription of another federate, are not concerned.
    let superclass = a.interaction_class("HLAmanager.HLAfederate.HLAreport");
    a.call_ok(subscribe_interaction_request(superclass, &[of_a], true));
    a.call_ok(unsubscribe_interaction_request(superclass, &[of_a]));
    a.call_ok(delete_request(of_a));
    b.call_ok(subscribe_interaction_request(reports, &[of_b], true));

    // The other way round (10.47): a federate that is subscribed with regions to the reports cannot
    // have its own invocations reported.
    let refused = b.call_err(proto::SetServiceReportingSwitchRequest { value: true });
    assert_eq!(refused.kind, ExceptionKind::ReportServiceInvocationsAreSubscribed);
    assert!(!b.call_ok(proto::GetServiceReportingSwitchRequest {}).result);
    b.call_ok(unsubscribe_interaction_request(reports, &[of_b]));
    b.call_ok(proto::SetServiceReportingSwitchRequest { value: true });
    assert!(b.call_ok(proto::GetServiceReportingSwitchRequest {}).result);
}

// ---------------------------------------------------------------------------------------------------
// Send Interaction With Regions (9.12)

#[test]
fn send_interaction_with_regions_reaches_the_overlapping_subscriptions() {
    let rti = TestRti::new();
    let Events { a, b, c, event, alarm, text, severity, .. } = events(&rti);
    let low = spec(&b, &[("X", 0, 10)]);
    b.call_ok(subscribe_interaction_request(event, &[low], true));
    c.subscribe_interaction("Event");
    // The sender is subscribed too: it never receives its own interaction.
    a.subscribe_interaction("Event");
    let inside = spec(&a, &[("X", 5, 6)]);
    let outside = spec(&a, &[("X", 10, 20)]);

    a.call_ok(send_request(event, &[(text, "t")], &[inside], "inside"));
    a.call_ok(send_request(event, &[(text, "t")], &[outside], "outside"));
    a.call_ok(send_request(event, &[(text, "t")], &[outside, inside], "both"));
    a.send(event, &[(text, "t")], "default");
    assert_eq!(received(&b), ["inside", "both", "default"]);
    assert_eq!(received(&c), ["inside", "outside", "both", "default"]);
    // With an empty set of regions the interaction is not sent at all.
    a.call_ok(send_request(event, &[(text, "t")], &[], "nowhere"));
    b.expect_no_callbacks();
    c.expect_no_callbacks();

    // An interaction of the subclass is received at the subscribed superclass, with its parameters.
    a.call_ok(send_request(alarm, &[(text, "t"), (severity, "9")], &[inside], "alarm"));
    let interaction: proto::ReceiveInteraction = b.expect();
    assert_eq!(interaction_of(&interaction.interaction_class), event);
    assert_eq!(parameters_of(&interaction.parameter_values), BTreeMap::from([(text, "t".to_owned())]));
    assert_eq!(received(&c), ["alarm"]);
    // The regions are used for the duration of the invocation only.
    a.call_ok(delete_request(inside));
    a.call_ok(delete_request(outside));
    a.expect_no_callbacks();
}

#[test]
fn send_interaction_with_regions_and_time() {
    let rti = TestRti::new();
    let Events { a, b, c, event, text, .. } = events(&rti);
    let low = spec(&b, &[("X", 0, 10)]);
    b.call_ok(subscribe_interaction_request(event, &[low], true));
    let far = spec(&c, &[("X", 90, 100)]);
    c.call_ok(subscribe_interaction_request(event, &[far], true));
    let inside = spec(&a, &[("X", 5, 6)]);
    let timed = |regions: &[RegionHandle], time: Option<proto::LogicalTime>| {
        proto::SendInteractionWithRegionsAndTimeRequest {
            interaction_class: Some(event.to_proto()),
            parameter_values: Some(parameter_values([(text.0, "t")])),
            regions: region_set(regions),
            user_supplied_tag: bytes("timed"),
            time,
        }
    };

    // The federate is not time-regulating: the message cannot be retracted.
    let response = a.call_ok(timed(&[inside], Some(time_f64(7.25))));
    let retraction = response.result.expect("the message retraction return");
    assert!(!retraction.retraction_handle_is_valid);
    assert_eq!(retraction.message_retraction_handle, None);
    let interaction: proto::ReceiveInteractionWithTime = b.expect();
    assert_eq!(time_of(TimeKind::Float64, interaction.time.as_ref()), LogicalTime::Float64(7.25));
    assert_eq!(interaction.user_supplied_tag, bytes("timed"));
    assert_eq!(parameters_of(&interaction.parameter_values), BTreeMap::from([(text, "t".to_owned())]));
    c.expect_no_callbacks();
    // With an empty set of regions nothing is sent; the service still answers.
    let response = a.call_ok(timed(&[], Some(time_f64(8.0))));
    assert!(!response.result.expect("the message retraction return").retraction_handle_is_valid);
    b.expect_no_callbacks();

    // The timestamp is checked last, and also when nothing would be sent.
    for time in [None, Some(proto::LogicalTime { data: bytes([1, 2, 3]) })] {
        a.expect_exception(timed(&[inside], time.clone()), ExceptionKind::InvalidLogicalTime);
        a.expect_exception(timed(&[], time.clone()), ExceptionKind::InvalidLogicalTime);
        a.expect_exception(timed(&[low], time.clone()), NOT_CREATED);
        a.expect_exception(timed(&[RegionHandle(999)], time), INVALID);
    }
    b.expect_no_callbacks();
}

#[test]
fn send_interaction_with_regions_exceptions_in_precedence_order() {
    let rti = TestRti::new();
    let Events { a, b, c, event, alarm, text, severity, .. } = events(&rti);
    c.subscribe_interaction("Event");
    let own = spec(&a, &[("X", 0, 10)]);
    let other = spec(&a, &[("Y", 0, 10)]);
    let template = create(&a, &["X"]);
    let foreign = spec(&b, &[("X", 0, 10)]);
    let unknown = RegionHandle(999);

    // Y is not an available dimension of Event.
    a.expect_exception(send_request(event, &[], &[own, other], "tag"), CONTEXT);
    a.expect_exception(send_request(event, &[], &[other, foreign], "tag"), NOT_CREATED);
    for region in [unknown, template] {
        a.expect_exception(send_request(event, &[], &[other, foreign, region], "tag"), INVALID);
    }
    // b does not publish the class.
    b.expect_exception(
        send_request(event, &[(text, "t")], &[unknown], "tag"),
        ExceptionKind::InteractionClassNotPublished,
    );
    // Severity is a parameter of the subclass.
    for parameter in [severity, ParameterHandle(9999)] {
        b.expect_exception(
            send_request(event, &[(parameter, "9")], &[unknown], "tag"),
            ExceptionKind::InteractionParameterNotDefined,
        );
    }
    for class in [Some(interaction_class(9999)), None] {
        let request = proto::SendInteractionWithRegionsRequest {
            interaction_class: class,
            ..send_request(event, &[(ParameterHandle(9999), "9")], &[unknown], "tag")
        };
        b.expect_exception(request, ExceptionKind::InteractionClassNotDefined);
    }
    c.expect_no_callbacks();
    // Y is an available dimension of the subclass.
    a.call_ok(send_request(alarm, &[(severity, "9")], &[other], "alarm"));
    assert_eq!(received(&c), ["alarm"]);
}

// ---------------------------------------------------------------------------------------------------
// Request Attribute Value Update With Regions (9.13)

/// The Provide Attribute Value Update callbacks `f` got since the last look; it got no other callback.
#[track_caller]
fn asked(f: &TestFederate) -> Vec<(ObjectInstanceHandle, BTreeSet<AttributeHandle>, String)> {
    f.take::<proto::ProvideAttributeValueUpdate>()
        .iter()
        .map(|provide| {
            let attributes = set_of(provide.attributes.as_ref().expect("the attributes"));
            (instance_of(&provide.object_instance), attributes, tag_of(&provide.user_supplied_tag))
        })
        .collect()
}

#[test]
fn request_attribute_value_update_with_regions_asks_the_owners_whose_regions_overlap() {
    let rti = TestRti::new();
    let Tracks { a, b, c, track, air_track, position, speed, altitude, .. } = tracks(&rti);
    b.publish("Track", &["Position", "Speed"]);
    let low = spec(&a, &[("X", 0, 10)]);
    let high = spec(&a, &[("X", 50, 60)]);
    let first = register_with(&a, track, &[position, speed], &[low]);
    let second = register_with(&a, track, &[position], &[high]);
    let third = register_with(&a, air_track, &[position], &[low]);
    let of_b = b.register("Track");

    // First: both attributes overlap. Second: only Speed, with its default region. Third: an instance
    // of a subclass. The instance of b uses the default region.
    let wanted = spec(&c, &[("X", 5, 6)]);
    c.call_ok(request_update(track, &[position, speed], &[wanted], "why"));
    let both = BTreeSet::from([position, speed]);
    let why = "why".to_owned();
    assert_eq!(
        asked(&a),
        [
            (first, both.clone(), why.clone()),
            (second, BTreeSet::from([speed]), why.clone()),
            (third, both.clone(), why.clone())
        ]
    );
    assert_eq!(asked(&b), [(of_b, both, why)]);
    c.expect_no_callbacks();
    c.call_ok(delete_request(wanted));

    // The requesting federate is not asked for what it owns.
    a.call_ok(request_update(air_track, &[altitude, position], &[low], "mine"));
    a.expect_no_callbacks();
    b.expect_no_callbacks();
    // Regions that overlap nothing, and no regions at all.
    let far = spec(&b, &[("X", 90, 100)]);
    b.call_ok(request_update(track, &[position], &[far], "far"));
    b.call_ok(request_update(track, &[position], &[], "none"));
    a.expect_no_callbacks();
    // A request at the subclass concerns its instances only; Level is [3, 4) when unspecified.
    let level = spec(&b, &[("Level", 3, 4)]);
    b.call_ok(request_update(air_track, &[position, altitude], &[level], "air"));
    assert_eq!(asked(&a), [(third, BTreeSet::from([position, altitude]), "air".to_owned())]);
    let above = spec(&b, &[("Level", 4, 5)]);
    b.call_ok(request_update(air_track, &[position, altitude], &[above], "above"));
    assert_eq!(asked(&a), [(third, BTreeSet::from([altitude]), "above".to_owned())]);
    b.expect_no_callbacks();
}

#[test]
fn request_attribute_value_update_with_regions_exceptions_in_precedence_order() {
    let rti = TestRti::new();
    let Tracks { a, b, track, air_track, position, altitude, .. } = tracks(&rti);
    let instance = a.register("Track");
    let own = spec(&b, &[("X", 0, 10)]);
    let level = spec(&b, &[("Level", 0, 1)]);
    let template = create(&b, &["X"]);
    let foreign = spec(&a, &[("X", 0, 10)]);
    let unknown = RegionHandle(999);
    let undefined = AttributeHandle(9999);

    b.expect_exception(request_update(track, &[position], &[own, level], "tag"), CONTEXT);
    b.expect_exception(request_update(track, &[position], &[level, foreign], "tag"), NOT_CREATED);
    for region in [unknown, template] {
        b.expect_exception(request_update(track, &[position], &[level, foreign, region], "tag"), INVALID);
    }
    for attribute in [altitude, undefined] {
        b.expect_exception(
            request_update(track, &[attribute], &[unknown], "tag"),
            ExceptionKind::AttributeNotDefined,
        );
    }
    for class in [Some(object_class(9999)), None] {
        let request = proto::RequestAttributeValueUpdateWithRegionsRequest {
            object_class: class,
            ..request_update(track, &[undefined], &[unknown], "tag")
        };
        b.expect_exception(request, ExceptionKind::ObjectClassNotDefined);
    }
    a.expect_no_callbacks();
    // Level is an available dimension of the subclass, of which there is no instance.
    b.call_ok(request_update(air_track, &[altitude], &[level], "tag"));
    a.expect_no_callbacks();
    b.call_ok(request_update(track, &[position], &[own], "tag"));
    assert_eq!(asked(&a), [(instance, BTreeSet::from([position]), "tag".to_owned())]);
}

// ---------------------------------------------------------------------------------------------------
// routing: overlap of update region sets and subscription region sets (9.1.4)

/// The regions of one side by their ranges; `None` stands for the services without regions.
type RegionSets<'a> = Option<&'a [Ranges<'a>]>;

/// One line of a routing matrix: sending class, its regions, subscribed class, its regions, and
/// whether the message arrives.
type Case<'a> = (&'a str, RegionSets<'a>, &'a str, RegionSets<'a>, bool);

/// In a new federation execution: a registers an object instance of `registered` with `update` as the
/// regions of one attribute, b is subscribed to that attribute at `subscribed` with `subscription`.
/// Does an update of the attribute reach b? Discovery must agree with the answer.
#[track_caller]
fn update_reaches(registered: &str, update: RegionSets, subscribed: &str, subscription: RegionSets) -> bool {
    let rti = TestRti::new();
    let [a, b] = federation(&rti);
    let attribute = match registered {
        "Note" => "Text",
        "Tagged" => "Value",
        _ => "Position",
    };
    let class = a.publish(registered, &[attribute]);
    let handle = a.attribute(class, attribute);
    match subscription {
        None => {
            b.subscribe(subscribed, &[attribute]);
        }
        Some(regions) => {
            let regions: Vec<RegionHandle> = regions.iter().map(|ranges| spec(&b, ranges)).collect();
            subscribe_with(&b, b.object_class(subscribed), &[handle], &regions);
        }
    }
    let instance = match update {
        None => a.register(registered),
        Some(regions) => {
            let regions: Vec<RegionHandle> = regions.iter().map(|ranges| spec(&a, ranges)).collect();
            register_with(&a, class, &[handle], &regions)
        }
    };
    let discoveries = discovered(&b).len();
    a.update(instance, &[(handle, "value")], "tag");
    let reflections = b.take::<proto::ReflectAttributeValues>().len();
    a.expect_no_callbacks();
    assert_eq!(
        discoveries, reflections,
        "the instance is discovered exactly when its attribute is reflected"
    );
    reflections == 1
}

/// In a new federation execution: a sends an interaction of class `sent` with `regions`, b is
/// subscribed at `subscribed` with `subscription`. Does b receive it?
#[track_caller]
fn interaction_reaches(sent: &str, regions: RegionSets, subscribed: &str, subscription: RegionSets) -> bool {
    let rti = TestRti::new();
    let [a, b] = federation(&rti);
    let class = a.publish_interaction(sent);
    match subscription {
        None => {
            b.subscribe_interaction(subscribed);
        }
        Some(regions) => {
            let regions: Vec<RegionHandle> = regions.iter().map(|ranges| spec(&b, ranges)).collect();
            b.call_ok(subscribe_interaction_request(b.interaction_class(subscribed), &regions, true));
        }
    }
    match regions {
        None => a.send(class, &[], "tag"),
        Some(regions) => {
            let regions: Vec<RegionHandle> = regions.iter().map(|ranges| spec(&a, ranges)).collect();
            a.call_ok(send_request(class, &[], &regions, "tag"));
        }
    }
    a.expect_no_callbacks();
    received(&b).len() == 1
}

const TRACK: &str = "Track";
const AIR_TRACK: &str = "Track.AirTrack";
const NOTE: &str = "Note";
const TAGGED: &str = "Tagged";

#[test]
fn update_routing_matrix() {
    let cases: &[Case] = &[
        // One dimension: overlapping, touching (the upper bound is excluded), nested, equal.
        (TRACK, Some(&[&[("X", 10, 20)]]), TRACK, Some(&[&[("X", 15, 25)]]), true),
        (TRACK, Some(&[&[("X", 10, 20)]]), TRACK, Some(&[&[("X", 19, 20)]]), true),
        (TRACK, Some(&[&[("X", 10, 20)]]), TRACK, Some(&[&[("X", 20, 30)]]), false),
        (TRACK, Some(&[&[("X", 10, 20)]]), TRACK, Some(&[&[("X", 0, 10)]]), false),
        (TRACK, Some(&[&[("X", 10, 20)]]), TRACK, Some(&[&[("X", 12, 13)]]), true),
        (TRACK, Some(&[&[("X", 12, 13)]]), TRACK, Some(&[&[("X", 10, 20)]]), true),
        (TRACK, Some(&[&[("X", 0, 1)]]), TRACK, Some(&[&[("X", 0, 1)]]), true),
        (TRACK, Some(&[&[("X", 0, 1)]]), TRACK, Some(&[&[("X", 1, 2)]]), false),
        (TRACK, Some(&[&[("X", 0, 100)]]), TRACK, Some(&[&[("X", 99, 100)]]), true),
        // Two dimensions: every common dimension must overlap.
        (
            TRACK,
            Some(&[&[("X", 10, 20), ("Y", 10, 20)]]),
            TRACK,
            Some(&[&[("X", 15, 25), ("Y", 19, 30)]]),
            true,
        ),
        (
            TRACK,
            Some(&[&[("X", 10, 20), ("Y", 10, 20)]]),
            TRACK,
            Some(&[&[("X", 15, 25), ("Y", 20, 30)]]),
            false,
        ),
        (
            TRACK,
            Some(&[&[("X", 10, 20), ("Y", 10, 20)]]),
            TRACK,
            Some(&[&[("X", 20, 25), ("Y", 15, 16)]]),
            false,
        ),
        // Different dimensions: the one a region leaves out has its range of the FDD, here the whole
        // dimension.
        (TRACK, Some(&[&[("X", 10, 20)]]), TRACK, Some(&[&[("Y", 0, 1)]]), true),
        (TRACK, Some(&[&[("X", 10, 20), ("Y", 5, 6)]]), TRACK, Some(&[&[("Y", 0, 5)]]), false),
        (TRACK, Some(&[&[]]), TRACK, Some(&[&[("X", 5, 6)]]), true),
        // Region sets: one overlapping pair is enough.
        (TRACK, Some(&[&[("X", 0, 5)], &[("X", 50, 55)]]), TRACK, Some(&[&[("X", 52, 53)]]), true),
        (
            TRACK,
            Some(&[&[("X", 0, 5)], &[("X", 50, 55)]]),
            TRACK,
            Some(&[&[("X", 5, 50)], &[("X", 55, 100)]]),
            false,
        ),
        (
            TRACK,
            Some(&[&[("X", 0, 5)], &[("X", 50, 55)]]),
            TRACK,
            Some(&[&[("X", 5, 50)], &[("X", 54, 100)]]),
            true,
        ),
        // The default region (no association, or registered with an empty region set) and the plain
        // subscription.
        (TRACK, None, TRACK, Some(&[&[("X", 99, 100)]]), true),
        (TRACK, Some(&[]), TRACK, Some(&[&[("X", 99, 100)]]), true),
        (TRACK, Some(&[&[("X", 10, 20)]]), TRACK, None, true),
        (TRACK, None, TRACK, None, true),
        // A subscription with an empty region set is no subscription.
        (TRACK, None, TRACK, Some(&[]), false),
        // Level is [3, 4) when a region leaves it out.
        (AIR_TRACK, Some(&[&[("X", 10, 20)]]), AIR_TRACK, Some(&[&[("Level", 0, 3)]]), false),
        (AIR_TRACK, Some(&[&[("X", 10, 20)]]), AIR_TRACK, Some(&[&[("Level", 3, 4)]]), true),
        (AIR_TRACK, Some(&[&[("X", 10, 20)]]), AIR_TRACK, Some(&[&[("Level", 2, 9)]]), true),
        (AIR_TRACK, Some(&[&[("Level", 5, 6)]]), AIR_TRACK, Some(&[&[("X", 0, 1)]]), false),
        (AIR_TRACK, Some(&[&[("Level", 5, 6)]]), AIR_TRACK, Some(&[&[("Level", 5, 6), ("X", 0, 1)]]), true),
        // The default region has every dimension whole.
        (AIR_TRACK, None, AIR_TRACK, Some(&[&[("Level", 9, 10)]]), true),
        // A subscription at the superclass: Level is not an available dimension there, so it is not
        // compared.
        (AIR_TRACK, Some(&[&[("Level", 5, 6)]]), TRACK, Some(&[&[("X", 0, 1)]]), true),
        (AIR_TRACK, Some(&[&[("X", 10, 20)]]), TRACK, Some(&[&[("X", 20, 30)]]), false),
        (AIR_TRACK, Some(&[&[("X", 10, 20), ("Level", 0, 1)]]), TRACK, Some(&[&[("X", 19, 30)]]), true),
        (AIR_TRACK, None, TRACK, None, true),
        // Tag is excluded from a region that leaves it out, X is whole.
        (TAGGED, Some(&[&[("X", 0, 10)]]), TAGGED, Some(&[&[("Tag", 0, 10)]]), true),
        (TAGGED, Some(&[&[("X", 0, 10)]]), TAGGED, Some(&[&[("X", 10, 20)]]), false),
        (TAGGED, Some(&[&[("Tag", 20, 30)]]), TAGGED, Some(&[&[("Tag", 0, 10)]]), false),
        (TAGGED, Some(&[&[("Tag", 20, 30)]]), TAGGED, Some(&[&[("Tag", 25, 26)]]), true),
        (TAGGED, Some(&[&[("Tag", 20, 30)]]), TAGGED, Some(&[&[("X", 10, 20)]]), true),
        (TAGGED, Some(&[&[("Tag", 20, 30), ("X", 0, 10)]]), TAGGED, Some(&[&[("X", 10, 20)]]), false),
        (TAGGED, None, TAGGED, Some(&[&[("Tag", 49, 50)]]), true),
        // A class without available dimensions: a region can only have no dimension, and such a
        // region overlaps nothing. The plain subscription needs no overlap.
        (NOTE, Some(&[&[]]), NOTE, Some(&[&[]]), false),
        (NOTE, None, NOTE, Some(&[&[]]), false),
        (NOTE, Some(&[&[]]), NOTE, None, true),
        (NOTE, None, NOTE, None, true),
    ];
    for (line, (registered, update, subscribed, subscription, expected)) in cases.iter().enumerate() {
        assert_eq!(
            update_reaches(registered, *update, subscribed, *subscription),
            *expected,
            "line {line}: {registered} {update:?} -> {subscribed} {subscription:?}"
        );
    }
}

#[test]
fn interaction_routing_matrix() {
    const EVENT: &str = "Event";
    const ALARM: &str = "Event.Alarm";
    const NOTICE: &str = "Notice";
    const REPORT: &str = "Report";
    let cases: &[Case] = &[
        // Overlapping, touching, nested.
        (EVENT, Some(&[&[("X", 10, 20)]]), EVENT, Some(&[&[("X", 19, 25)]]), true),
        (EVENT, Some(&[&[("X", 10, 20)]]), EVENT, Some(&[&[("X", 20, 25)]]), false),
        (EVENT, Some(&[&[("X", 10, 20)]]), EVENT, Some(&[&[("X", 0, 10)]]), false),
        (EVENT, Some(&[&[("X", 10, 20)]]), EVENT, Some(&[&[("X", 0, 100)]]), true),
        // Region sets.
        (
            EVENT,
            Some(&[&[("X", 0, 5)], &[("X", 50, 55)]]),
            EVENT,
            Some(&[&[("X", 5, 50)], &[("X", 54, 55)]]),
            true,
        ),
        (EVENT, Some(&[&[("X", 0, 5)], &[("X", 50, 55)]]), EVENT, Some(&[&[("X", 5, 50)]]), false),
        // Send Interaction uses the default region; the plain subscription needs no overlap.
        (EVENT, None, EVENT, Some(&[&[("X", 0, 1)]]), true),
        (EVENT, Some(&[&[("X", 10, 20)]]), EVENT, None, true),
        (EVENT, None, EVENT, None, true),
        // An empty set of sent regions sends nothing; an empty subscription set subscribes nothing.
        (EVENT, Some(&[]), EVENT, None, false),
        (EVENT, None, EVENT, Some(&[]), false),
        // Two dimensions at the subclass.
        (ALARM, Some(&[&[("X", 10, 20), ("Y", 0, 5)]]), ALARM, Some(&[&[("Y", 5, 10)]]), false),
        (ALARM, Some(&[&[("X", 10, 20), ("Y", 0, 5)]]), ALARM, Some(&[&[("Y", 4, 10)]]), true),
        (ALARM, Some(&[&[("X", 10, 20), ("Y", 0, 5)]]), ALARM, Some(&[&[("X", 0, 10), ("Y", 4, 10)]]), false),
        // Received at the superclass, where Y is not an available dimension.
        (ALARM, Some(&[&[("Y", 0, 5)]]), EVENT, Some(&[&[("X", 15, 16)]]), true),
        (ALARM, Some(&[&[("X", 10, 20)]]), EVENT, Some(&[&[("X", 20, 30)]]), false),
        (ALARM, Some(&[&[]]), EVENT, Some(&[&[("X", 20, 30)]]), true),
        (ALARM, None, EVENT, None, true),
        // Tag is excluded from a region that leaves it out: such a region has no range at Report.
        (REPORT, Some(&[&[("Tag", 5, 6)]]), REPORT, Some(&[&[("Tag", 0, 10)]]), true),
        (REPORT, Some(&[&[("Tag", 5, 6)]]), REPORT, Some(&[&[("Tag", 6, 10)]]), false),
        (REPORT, Some(&[&[]]), REPORT, Some(&[&[("Tag", 0, 10)]]), false),
        (REPORT, Some(&[&[]]), REPORT, None, true),
        (REPORT, None, REPORT, Some(&[&[("Tag", 0, 10)]]), true),
        // A class without available dimensions.
        (NOTICE, None, NOTICE, Some(&[&[]]), false),
        (NOTICE, Some(&[&[]]), NOTICE, Some(&[&[]]), false),
        (NOTICE, Some(&[&[]]), NOTICE, None, true),
        (NOTICE, None, NOTICE, None, true),
    ];
    for (line, (sent, regions, subscribed, subscription, expected)) in cases.iter().enumerate() {
        assert_eq!(
            interaction_reaches(sent, *regions, subscribed, *subscription),
            *expected,
            "line {line}: {sent} {regions:?} -> {subscribed} {subscription:?}"
        );
    }
}

#[test]
fn three_federates_get_what_their_subscriptions_cover() {
    let rti = TestRti::new();
    let Tracks { a, b, c, track, position, speed, label, .. } = tracks(&rti);
    let of_position = spec(&a, &[("X", 10, 20)]);
    let of_label = spec(&a, &[("X", 50, 60)]);
    let request = proto::RegisterObjectInstanceWithRegionsRequest {
        object_class: Some(track.to_proto()),
        attributes_and_regions: pairs(&[
            (&[position][..], &[of_position][..]),
            (&[label][..], &[of_label][..]),
        ]),
    };
    let instance = instance_of(&a.call_ok(request).result);
    // b: the three attributes with one region. c: Position plainly, Label with a region.
    let of_b = spec(&b, &[("X", 0, 15)]);
    subscribe_with(&b, track, &[position, speed, label], &[of_b]);
    let of_c = spec(&c, &[("X", 55, 56)]);
    c.subscribe("Track", &["Position"]);
    subscribe_with(&c, track, &[label], &[of_c]);
    assert_eq!(discovered(&b), [instance]);
    assert_eq!(discovered(&c), [instance]);

    // Attributes with different update regions are never reflected together (6.1.12).
    let update = || a.update(instance, &[(position, "p"), (speed, "s"), (label, "l")], "tag");
    update();
    expect_reflected(&b, &[&[(position, "p")], &[(speed, "s")]]);
    expect_reflected(&c, &[&[(position, "p")], &[(label, "l")]]);
    // With the same regions they are.
    a.call_ok(associate_request(instance, &[speed], &[of_position]));
    update();
    expect_reflected(&b, &[&[(position, "p"), (speed, "s")]]);
    expect_reflected(&c, &[&[(position, "p")], &[(label, "l")]]);
    // b moves to where Label is updated.
    set_bounds(&b, of_b, "X", 59, 60);
    commit(&b, &[of_b]);
    update();
    expect_reflected(&b, &[&[(label, "l")]]);
    a.expect_no_callbacks();
}

#[test]
fn range_bounds_take_effect_on_routing_at_the_commit() {
    let rti = TestRti::new();
    let Tracks { a, b, c, track, position, .. } = tracks(&rti);
    let update = spec(&a, &[("X", 0, 10)]);
    let of_b = spec(&b, &[("X", 50, 60)]);
    let of_c = spec(&c, &[("X", 90, 100)]);
    subscribe_with(&b, track, &[position], &[of_b]);
    subscribe_with(&c, track, &[position], &[of_c]);
    let instance = register_with(&a, track, &[position], &[update]);
    let send = |text: &str| a.update(instance, &[(position, text)], "tag");

    // The owner moves its update region: nothing happens before the commit.
    set_bounds(&a, update, "X", 55, 56);
    send("1");
    b.expect_no_callbacks();
    // The commit makes the regions overlap: b discovers the object instance.
    commit(&a, &[update]);
    let discovery: proto::DiscoverObjectInstance = b.expect();
    assert_eq!(instance_of(&discovery.object_instance), instance);
    assert_eq!(class_of(&discovery.object_class), track);
    assert_eq!(federate_of(&discovery.producing_federate), a.handle);
    send("2");
    expect_reflected(&b, &[&[(position, "2")]]);

    // The subscriber moves its region away: at its commit only.
    set_bounds(&b, of_b, "X", 0, 10);
    send("3");
    expect_reflected(&b, &[&[(position, "3")]]);
    commit(&b, &[of_b]);
    send("4");
    b.expect_no_callbacks();
    // And back, first touching, then overlapping. The instance is known: no second discovery.
    set_bounds(&b, of_b, "X", 56, 57);
    commit(&b, &[of_b]);
    send("5");
    b.expect_no_callbacks();
    set_bounds(&b, of_b, "X", 55, 57);
    commit(&b, &[of_b]);
    send("6");
    expect_reflected(&b, &[&[(position, "6")]]);

    // A subscriber whose commit makes the regions overlap discovers the instance at that commit.
    c.expect_no_callbacks();
    set_bounds(&c, of_c, "X", 40, 56);
    c.expect_no_callbacks();
    commit(&c, &[of_c]);
    assert_eq!(discovered(&c), [instance]);
    send("7");
    expect_reflected(&c, &[&[(position, "7")]]);
    expect_reflected(&b, &[&[(position, "7")]]);
    // A commit without modification tells nobody anything.
    commit(&a, &[update]);
    commit(&c, &[of_c]);
    a.expect_no_callbacks();
    b.expect_no_callbacks();
    c.expect_no_callbacks();
}

#[test]
fn interaction_regions_use_committed_bounds() {
    let rti = TestRti::new();
    let Events { a, b, event, .. } = events(&rti);
    let of_b = spec(&b, &[("X", 0, 10)]);
    b.call_ok(subscribe_interaction_request(event, &[of_b], true));
    let sent = spec(&a, &[("X", 20, 30)]);
    let send = |tag: &str| {
        a.call_ok(send_request(event, &[], &[sent], tag));
    };
    set_bounds(&a, sent, "X", 5, 6);
    send("pending");
    commit(&a, &[sent]);
    send("committed");
    set_bounds(&b, of_b, "X", 50, 60);
    send("subscriber pending");
    commit(&b, &[of_b]);
    send("subscriber committed");
    assert_eq!(received(&b), ["committed", "subscriber pending"]);
}

#[test]
fn a_superclass_subscription_with_regions_discovers_at_the_superclass() {
    let rti = TestRti::new();
    let Tracks { a, b, c, track, air_track, position, altitude, .. } = tracks(&rti);
    let of_b = spec(&b, &[("X", 0, 10)]);
    subscribe_with(&b, track, &[position], &[of_b]);
    let update = spec(&a, &[("X", 5, 6), ("Level", 9, 10)]);
    let first = register_with(&a, air_track, &[position, altitude], &[update]);
    let discovery: proto::DiscoverObjectInstance = b.expect();
    assert_eq!(instance_of(&discovery.object_instance), first);
    assert_eq!(class_of(&discovery.object_class), track);
    a.update(first, &[(position, "p"), (altitude, "h")], "tag");
    expect_reflected(&b, &[&[(position, "p")]]);

    // A federate that is subscribed at the registered class, with or without regions, has that class as
    // its candidate discovery class (6.1.1): what it subscribes at the superclass is not looked at.
    c.subscribe("Track", &["Position"]);
    assert_eq!(discovered(&c), [first]);
    let low = spec(&c, &[("Level", 0, 1)]);
    subscribe_with(&c, air_track, &[altitude], &[low]);
    let second = register_with(&a, air_track, &[position, altitude], &[update]);
    assert_eq!(discovered(&b), [second]);
    c.expect_no_callbacks();
    // Its regions at the subclass decide: after this commit they overlap.
    set_bounds(&c, low, "Level", 0, 10);
    commit(&c, &[low]);
    let discovery: proto::DiscoverObjectInstance = c.expect();
    assert_eq!(instance_of(&discovery.object_instance), second);
    assert_eq!(class_of(&discovery.object_class), air_track);
    a.update(second, &[(position, "p"), (altitude, "h")], "tag");
    expect_reflected(&c, &[&[(altitude, "h")]]);
    expect_reflected(&b, &[&[(position, "p")]]);
}

#[test]
fn the_candidate_received_class_counts_subscriptions_with_regions() {
    let rti = TestRti::new();
    let Events { a, b, event, alarm, text, severity, .. } = events(&rti);
    b.subscribe_interaction("Event");
    let far = spec(&b, &[("Y", 90, 100)]);
    let sent = spec(&a, &[("Y", 0, 10)]);
    let send = |tag: &str| {
        a.call_ok(send_request(alarm, &[(text, "t"), (severity, "9")], &[sent], tag));
    };
    send("1");
    // With a subscription at the sent class, that class is the candidate received class (6.1.7), and
    // its regions do not overlap.
    b.call_ok(subscribe_interaction_request(alarm, &[far], true));
    send("2");
    // An interaction of the superclass is not concerned.
    a.send(event, &[(text, "t")], "3");
    b.call_ok(unsubscribe_interaction_request(alarm, &[far]));
    send("4");
    assert_eq!(received(&b), ["1", "3", "4"]);
}

// ---------------------------------------------------------------------------------------------------
// conveyed regions (9.1.7, 10.42, 10.43)

/// The Reflect Attribute Values callbacks `f` got since the last look: the regions conveyed with each
/// passel.
#[track_caller]
fn sent_with_reflections(f: &TestFederate) -> BTreeMap<Values, Extents> {
    f.take::<proto::ReflectAttributeValues>()
        .iter()
        .map(|reflect| (values_of(&reflect.attribute_values), conveyed(&reflect.optional_sent_regions)))
        .collect()
}

#[test]
fn reflect_conveys_the_update_regions_when_the_switch_is_on() {
    let rti = TestRti::new();
    let Tracks { a, b, c, track, air_track, position, speed, altitude, .. } = tracks(&rti);
    assert!(!b.call_ok(proto::GetConveyRegionDesignatorSetsSwitchRequest {}).result);
    convey(&b, true);
    for f in [&b, &c] {
        f.subscribe("Track", &["Position", "Speed"]);
        f.subscribe("Track.AirTrack", &["Altitude"]);
    }
    let square = spec(&a, &[("X", 10, 20), ("Y", 10, 20)]);
    let strip = spec(&a, &[("X", 30, 40)]);
    let instance = register_with(&a, track, &[position], &[square, strip]);
    let air = register_with(&a, air_track, &[altitude], &[strip]);
    assert_eq!(discovered(&b), [instance, air]);
    assert_eq!(discovered(&c), [instance, air]);

    // Position: the two regions, each with the range of the FDD for the dimension it leaves out.
    // Speed: the default region, an empty set. Nothing for a federate whose switch is off.
    a.update(instance, &[(position, "p"), (speed, "s")], "tag");
    let of_square = extent(&a, &[("X", 10, 20), ("Y", 10, 20)]);
    let of_position = BTreeSet::from([of_square.clone(), extent(&a, &[("X", 30, 40), ("Y", 0, 100)])]);
    let expected = BTreeMap::from([
        (values(&[(position, "p")]), Some(of_position.clone())),
        (values(&[(speed, "s")]), Some(BTreeSet::new())),
    ]);
    assert_eq!(sent_with_reflections(&b), expected);
    let absent = BTreeMap::from([(values(&[(position, "p")]), None), (values(&[(speed, "s")]), None)]);
    assert_eq!(sent_with_reflections(&c), absent);

    // The copies hold the committed ranges.
    set_bounds(&a, strip, "X", 31, 32);
    a.update(instance, &[(position, "p")], "tag");
    assert_eq!(sent_with_reflections(&b), BTreeMap::from([(values(&[(position, "p")]), Some(of_position))]));
    commit(&a, &[strip]);
    a.update(instance, &[(position, "p")], "tag");
    let committed = BTreeSet::from([of_square, extent(&a, &[("X", 31, 32), ("Y", 0, 100)])]);
    assert_eq!(sent_with_reflections(&b), BTreeMap::from([(values(&[(position, "p")]), Some(committed))]));

    // The available dimensions are those of the known class of the owner: Level, [3, 4) when left out.
    a.update(air, &[(altitude, "h")], "tag");
    let of_altitude = BTreeSet::from([extent(&a, &[("X", 31, 32), ("Y", 0, 100), ("Level", 3, 4)])]);
    assert_eq!(sent_with_reflections(&b), BTreeMap::from([(values(&[(altitude, "h")]), Some(of_altitude))]));

    // The switch is read when the callback is made.
    convey(&b, false);
    convey(&c, true);
    c.callbacks();
    a.update(instance, &[(speed, "s")], "tag");
    assert_eq!(sent_with_reflections(&b), BTreeMap::from([(values(&[(speed, "s")]), None)]));
    assert_eq!(sent_with_reflections(&c), BTreeMap::from([(values(&[(speed, "s")]), Some(BTreeSet::new()))]));
}

#[test]
fn conveyed_regions_follow_the_available_dimensions() {
    let rti = TestRti::new();
    let [a, b] = federation(&rti);
    convey(&b, true);
    let nowhere = spec(&a, &[]);

    // Without available dimensions the argument is absent, with regions or without.
    let note = a.publish("Note", &["Text"]);
    let text = a.attribute(note, "Text");
    b.subscribe("Note", &["Text"]);
    let plain = a.register("Note");
    let with_region = register_with(&a, note, &[text], &[nowhere]);
    assert_eq!(discovered(&b), [plain, with_region]);
    a.update(plain, &[(text, "t")], "tag");
    a.update(with_region, &[(text, "t")], "tag");
    let reflections = b.take::<proto::ReflectAttributeValues>();
    assert_eq!(reflections.len(), 2);
    assert!(reflections.iter().all(|reflect| reflect.optional_sent_regions.is_none()));

    // Tagged: X is whole and Tag is excluded when a region leaves them out. The alternative with a
    // timestamp conveys the regions too.
    let tagged = a.publish("Tagged", &["Value"]);
    let value = a.attribute(tagged, "Value");
    b.subscribe("Tagged", &["Value"]);
    let by_tag = spec(&a, &[("Tag", 5, 6)]);
    let by_x = spec(&a, &[("X", 5, 6)]);
    let instance = register_with(&a, tagged, &[value], &[by_tag, by_x, nowhere]);
    assert_eq!(discovered(&b), [instance]);
    a.call_ok(proto::UpdateAttributeValuesWithTimeRequest {
        object_instance: Some(instance.to_proto()),
        attribute_values: Some(attribute_values([(value.0, "v")])),
        user_supplied_tag: bytes("tag"),
        time: Some(time_f64(1.0)),
    });
    let reflect: proto::ReflectAttributeValuesWithTime = b.expect();
    let expected = BTreeSet::from([
        extent(&a, &[("Tag", 5, 6), ("X", 0, 100)]),
        extent(&a, &[("X", 5, 6)]),
        extent(&a, &[("X", 0, 100)]),
    ]);
    assert_eq!(conveyed(&reflect.optional_sent_regions), Some(expected));
}

#[test]
fn receive_conveys_the_sent_regions_when_the_switch_is_on() {
    let rti = TestRti::new();
    let Events { a, b, c, event, alarm, notice, report, text, .. } = events(&rti);
    convey(&b, true);
    for f in [&b, &c] {
        for class in ["Event", "Notice", "Report"] {
            f.subscribe_interaction(class);
        }
    }
    let strip = spec(&a, &[("X", 10, 20)]);
    let point = spec(&a, &[("X", 50, 51)]);
    let nowhere = spec(&a, &[]);
    let sent = |f: &TestFederate| -> Vec<(String, Extents)> {
        f.take::<proto::ReceiveInteraction>()
            .iter()
            .map(|receive| (tag_of(&receive.user_supplied_tag), conveyed(&receive.optional_sent_regions)))
            .collect()
    };

    a.call_ok(send_request(event, &[(text, "t")], &[strip, point], "regions"));
    // Send Interaction uses the default region: an empty set.
    a.send(event, &[(text, "t")], "default");
    // The available dimensions are those of the sent class: Y for an Alarm, received as an Event.
    a.call_ok(send_request(alarm, &[], &[strip], "alarm"));
    // Without available dimensions the argument is absent.
    a.send(notice, &[], "notice");
    a.call_ok(send_request(notice, &[], &[nowhere], "notice with a region"));
    // Tag is excluded when a region leaves it out: the copy has no range at all.
    a.call_ok(send_request(report, &[], &[nowhere], "report"));

    let expected = vec![
        (
            "regions".to_owned(),
            Some(BTreeSet::from([extent(&a, &[("X", 10, 20)]), extent(&a, &[("X", 50, 51)])])),
        ),
        ("default".to_owned(), Some(BTreeSet::new())),
        ("alarm".to_owned(), Some(BTreeSet::from([extent(&a, &[("X", 10, 20), ("Y", 0, 100)])]))),
        ("notice".to_owned(), None),
        ("notice with a region".to_owned(), None),
        ("report".to_owned(), Some(BTreeSet::from([extent(&a, &[])]))),
    ];
    assert_eq!(sent(&b), expected);
    let absent: Vec<(String, Extents)> = expected.iter().map(|(tag, _)| (tag.clone(), None)).collect();
    assert_eq!(sent(&c), absent);

    // The alternative with a timestamp.
    a.call_ok(proto::SendInteractionWithRegionsAndTimeRequest {
        interaction_class: Some(event.to_proto()),
        parameter_values: None,
        regions: region_set(&[point]),
        user_supplied_tag: bytes("timed"),
        time: Some(time_f64(2.0)),
    });
    let timed: proto::ReceiveInteractionWithTime = b.expect();
    assert_eq!(conveyed(&timed.optional_sent_regions), Some(BTreeSet::from([extent(&a, &[("X", 50, 51)])])));
    let timed: proto::ReceiveInteractionWithTime = c.expect();
    assert_eq!(timed.optional_sent_regions, None);
}

// ---------------------------------------------------------------------------------------------------
// life cycle: resignation, lost federates, the Allow Relaxed DDM switch (10.55)

#[test]
fn a_resigned_federate_leaves_no_regions_behind() {
    let rti = TestRti::new();
    let Tracks { a, b, c, track, position, .. } = tracks(&rti);
    let event = a.publish_interaction("Event");
    let of_a = spec(&a, &[("X", 0, 10)]);
    let of_b = spec(&b, &[("X", 5, 6)]);
    let template_of_b = create(&b, &["Y"]);
    subscribe_with(&b, track, &[position], &[of_b]);
    b.call_ok(subscribe_interaction_request(event, &[of_b], true));
    c.subscribe("Track", &["Position"]);
    let instance = register_with(&a, track, &[position], &[of_a]);
    assert_eq!(discovered(&b), [instance]);
    assert_eq!(discovered(&c), [instance]);
    // While b is there its regions exist for the others, who cannot use them.
    for region in [of_b, template_of_b] {
        a.expect_exception(delete_request(region), NOT_CREATED);
    }

    b.resign(proto::ResignAction::NoAction);
    for region in [of_b, template_of_b] {
        a.expect_exception(delete_request(region), INVALID);
    }
    // Routing goes on without the subscriptions of b.
    a.callbacks();
    c.callbacks();
    a.update(instance, &[(position, "p")], "tag");
    a.call_ok(send_request(event, &[], &[of_a], "tag"));
    expect_reflected(&c, &[&[(position, "p")]]);
    a.expect_no_callbacks();

    // The owner resigns and deletes its objects: its regions go with it, in use or not.
    a.resign(proto::ResignAction::DeleteObjects);
    let removal: proto::RemoveObjectInstance = c.expect();
    assert_eq!(instance_of(&removal.object_instance), instance);
    c.expect_exception(delete_request(of_a), INVALID);
    // Region handles are not used again.
    assert!(create(&c, &["X"]).0 > template_of_b.0);
}

#[test]
fn a_lost_federate_and_a_divesting_owner_leave_no_regions_behind() {
    let rti = TestRti::new();
    let Tracks { a, b, c, track, position, .. } = tracks(&rti);
    let of_a = spec(&a, &[("X", 0, 10)]);
    let of_b = spec(&b, &[("X", 5, 6)]);
    subscribe_with(&b, track, &[position], &[of_b]);
    c.subscribe("Track", &["Position"]);
    let instance = register_with(&a, track, &[position], &[of_a]);
    assert_eq!(discovered(&b), [instance]);
    assert_eq!(discovered(&c), [instance]);

    b.lose("cable");
    a.expect_exception(delete_request(of_b), INVALID);
    a.callbacks();
    c.callbacks();
    a.update(instance, &[(position, "p")], "tag");
    expect_reflected(&c, &[&[(position, "p")]]);

    // The owner divests on its way out: the associations and the regions are gone.
    a.expect_exception(delete_request(of_a), IN_USE);
    a.resign(proto::ResignAction::UnconditionallyDivestAttributes);
    c.callbacks();
    c.expect_exception(delete_request(of_a), INVALID);
    let of_c = spec(&c, &[("X", 0, 100)]);
    subscribe_with(&c, track, &[position], &[of_c]);
    c.expect_no_callbacks();
}

#[test]
fn the_allow_relaxed_ddm_switch_comes_from_the_fdd_and_ranges_stay_exact() {
    for enabled in [false, true] {
        let rti = TestRti::new();
        let switches =
            format!("<switches><allowRelaxedDDM isEnabled=\"{enabled}\"/></switches>\n  <updateRates>");
        let fom = DDM_FOM.replace("<updateRates>", &switches);
        let [a, b] = federation_with(&rti, &fom);
        assert_eq!(a.call_ok(proto::GetAllowRelaxedDdmSwitchRequest {}).result, enabled);
        // The switch permits an RTI to deliver more than the ranges say (9.1.8); this RTI compares
        // the ranges exactly in both cases.
        let event = a.publish_interaction("Event");
        let low = spec(&b, &[("X", 0, 10)]);
        b.call_ok(subscribe_interaction_request(event, &[low], true));
        let touching = spec(&a, &[("X", 10, 20)]);
        let inside = spec(&a, &[("X", 9, 10)]);
        a.call_ok(send_request(event, &[], &[touching], "touching"));
        a.call_ok(send_request(event, &[], &[inside], "inside"));
        assert_eq!(received(&b), ["inside"]);
    }
}

// ---------------------------------------------------------------------------------------------------
// relevance advisories of declaration management with regions (5.14 to 5.17, 9.8, 9.10)
//
// An active subscription with regions counts like an active subscription without regions. Range bounds
// are no part of the conditions of these four advisories: a publication has no regions to overlap.

/// An advisory of declaration management.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Advisory {
    /// Start Registration For Object Class (5.14).
    Start(ObjectClassHandle),
    /// Stop Registration For Object Class (5.15).
    Stop(ObjectClassHandle),
    /// Turn Interactions On (5.16).
    On(InteractionClassHandle),
    /// Turn Interactions Off (5.17).
    Off(InteractionClassHandle),
}

/// Asserts that `f` got exactly these advisories since the last look, in any order, and no other
/// callback. Needs [`show_advisories`].
#[track_caller]
fn expect_advised(f: &TestFederate, expected: &[Advisory]) {
    let mut advised: Vec<Advisory> = f
        .callbacks()
        .into_iter()
        .map(|callback| match callback {
            Callback::StartRegistrationForObjectClass(m) => Advisory::Start(class_of(&m.object_class)),
            Callback::StopRegistrationForObjectClass(m) => Advisory::Stop(class_of(&m.object_class)),
            Callback::TurnInteractionsOn(m) => Advisory::On(interaction_of(&m.interaction_class)),
            Callback::TurnInteractionsOff(m) => Advisory::Off(interaction_of(&m.interaction_class)),
            other => panic!("expected an advisory, got {other:#?}"),
        })
        .collect();
    advised.sort();
    let mut expected = expected.to_vec();
    expected.sort();
    assert_eq!(advised, expected);
}

#[test]
fn registration_is_advised_by_active_subscriptions_with_regions_whatever_their_bounds() {
    let _advisories = show_advisories();
    let rti = TestRti::new();
    let Tracks { a, b, track, air_track, position, speed, label, altitude, .. } = tracks(&rti);
    a.call_ok(proto::SetObjectClassRelevanceAdvisorySwitchRequest { value: true });
    let start = [Advisory::Start(track), Advisory::Start(air_track)];
    let stop = [Advisory::Stop(track), Advisory::Stop(air_track)];

    // A passive subscription with regions advises nothing (9.8).
    let of_b = spec(&b, &[("X", 0, 10)]);
    b.call_ok(subscribe_request(track, &[position], &[of_b], false));
    a.expect_no_callbacks();
    // The same region actively: registration is advised for the class and, through the candidate
    // discovery class, for its subclass.
    b.call_ok(subscribe_request(track, &[position], &[of_b], true));
    expect_advised(&a, &start);
    b.call_ok(subscribe_request(track, &[position], &[of_b], true));
    a.expect_no_callbacks();

    // The bounds of the region do not matter. What a commit changes is which instances are discovered
    // and reflected: here an instance whose update region comes to overlap, and stops again.
    set_bounds(&b, of_b, "X", 90, 100);
    commit(&b, &[of_b]);
    a.expect_no_callbacks();
    let update = spec(&a, &[("X", 0, 10)]);
    let instance = register_with(&a, track, &[position, speed, label], &[update]);
    b.expect_no_callbacks();
    set_bounds(&a, update, "X", 95, 96);
    commit(&a, &[update]);
    assert_eq!(discovered(&b), [instance]);
    a.update(instance, &[(position, "p")], "tag");
    expect_reflected(&b, &[&[(position, "p")]]);
    set_bounds(&a, update, "X", 0, 10);
    commit(&a, &[update]);
    a.update(instance, &[(position, "p")], "tag");
    b.expect_no_callbacks();
    a.expect_no_callbacks();

    // The nature of a region changes with the next invocation that names it.
    b.call_ok(subscribe_request(track, &[position], &[of_b], false));
    expect_advised(&a, &stop);
    // One active region among the regions of a subscription is enough.
    let second = spec(&b, &[("Y", 0, 1)]);
    subscribe_with(&b, track, &[position], &[second]);
    expect_advised(&a, &start);
    b.call_ok(unsubscribe_request(track, &[position], &[second]));
    expect_advised(&a, &stop);
    // An attribute that is published at the subclass only.
    subscribe_with(&b, air_track, &[altitude], &[second]);
    expect_advised(&a, &[Advisory::Start(air_track)]);
    b.call_ok(unsubscribe_request(air_track, &[altitude], &[second]));
    expect_advised(&a, &[Advisory::Stop(air_track)]);
    // An empty region set subscribes nothing.
    subscribe_with(&b, track, &[position], &[]);
    // The subscription of the publishing federate itself does not count.
    let of_a = spec(&a, &[("X", 0, 1)]);
    subscribe_with(&a, track, &[position], &[of_a]);
    a.expect_no_callbacks();
    b.callbacks();
}

#[test]
fn registration_advisories_with_regions_and_three_federates() {
    let _advisories = show_advisories();
    let rti = TestRti::new();
    let Tracks { a, b, c, track, air_track, position, speed, altitude, .. } = tracks(&rti);
    a.call_ok(proto::SetObjectClassRelevanceAdvisorySwitchRequest { value: true });
    let start = [Advisory::Start(track), Advisory::Start(air_track)];
    let stop = [Advisory::Stop(track), Advisory::Stop(air_track)];
    let of_b = spec(&b, &[("X", 0, 10)]);
    let of_c = spec(&c, &[("X", 0, 10)]);

    subscribe_with(&b, track, &[position], &[of_b]);
    expect_advised(&a, &start);
    c.call_ok(subscribe_request(track, &[position], &[of_c], false));
    a.expect_no_callbacks();
    // The passive subscription of c does not keep the registration advised.
    b.call_ok(unsubscribe_request(track, &[position], &[of_b]));
    expect_advised(&a, &stop);
    // The subscriptions without regions count next to the ones with regions, and end on their own.
    c.subscribe("Track", &["Speed"]);
    expect_advised(&a, &start);
    c.call_ok(proto::UnsubscribeObjectClassAttributesRequest {
        object_class: Some(track.to_proto()),
        attributes: Some(attributes([speed.0])),
    });
    expect_advised(&a, &stop);

    // Two active subscribers: advised until the last one is gone.
    subscribe_with(&b, track, &[position], &[of_b]);
    expect_advised(&a, &start);
    c.call_ok(subscribe_request(track, &[position], &[of_c], true));
    b.call_ok(unsubscribe_request(track, &[position], &[of_b]));
    a.expect_no_callbacks();

    // A class that is subscribed with regions, even passively, is the candidate discovery class of its
    // instances (6.1.1, 9.1.5): the active subscription of c at the superclass does not reach an
    // AirTrack any more.
    let level = spec(&c, &[("Level", 0, 1)]);
    c.call_ok(subscribe_request(air_track, &[altitude], &[level], false));
    expect_advised(&a, &[Advisory::Stop(air_track)]);
    c.call_ok(unsubscribe_request(air_track, &[altitude], &[level]));
    expect_advised(&a, &[Advisory::Start(air_track)]);

    // The federate resigns: its subscriptions with regions are gone.
    c.resign(proto::ResignAction::NoAction);
    expect_advised(&a, &stop);
    b.expect_no_callbacks();
}

#[test]
fn interactions_are_turned_on_by_active_subscriptions_with_regions_whatever_their_bounds() {
    let _advisories = show_advisories();
    let rti = TestRti::new();
    let Events { a, b, c, event, alarm, text, .. } = events(&rti);
    a.call_ok(proto::SetInteractionRelevanceAdvisorySwitchRequest { value: true });
    let on = [Advisory::On(event), Advisory::On(alarm)];
    let off = [Advisory::Off(event), Advisory::Off(alarm)];

    // A passive subscription with regions turns nothing on (9.10); an active one turns on the class
    // and its subclass. Notice and Report, which a publishes too, are not concerned.
    let first = spec(&b, &[("X", 0, 10)]);
    let second = spec(&b, &[("X", 50, 60)]);
    b.call_ok(subscribe_interaction_request(event, &[first], false));
    a.expect_no_callbacks();
    b.call_ok(subscribe_interaction_request(event, &[second], true));
    expect_advised(&a, &on);

    // The bounds do not matter: an interaction gets its regions when it is sent. After this commit
    // nothing a sends with its region arrives, and the class is as relevant as before.
    let sent = spec(&a, &[("X", 55, 56)]);
    a.call_ok(send_request(event, &[(text, "t")], &[sent], "overlapping"));
    assert_eq!(received(&b), ["overlapping"]);
    set_bounds(&b, second, "X", 90, 100);
    commit(&b, &[second]);
    a.call_ok(send_request(event, &[(text, "t")], &[sent], "apart"));
    b.expect_no_callbacks();
    a.expect_no_callbacks();

    // The nature of a region changes with the next invocation that names it.
    b.call_ok(subscribe_interaction_request(event, &[second], false));
    expect_advised(&a, &off);
    b.call_ok(subscribe_interaction_request(event, &[first, second], true));
    expect_advised(&a, &on);
    b.call_ok(unsubscribe_interaction_request(event, &[first]));
    a.expect_no_callbacks();
    b.call_ok(unsubscribe_interaction_request(event, &[second]));
    expect_advised(&a, &off);

    // A subscription at the subclass concerns the subclass only.
    let of_c = spec(&c, &[("X", 0, 1)]);
    c.call_ok(subscribe_interaction_request(alarm, &[of_c], true));
    expect_advised(&a, &[Advisory::On(alarm)]);
    c.call_ok(unsubscribe_interaction_request(alarm, &[of_c]));
    expect_advised(&a, &[Advisory::Off(alarm)]);
    // A passive subscription at the subclass does not hide an active one at the superclass (5.16).
    b.call_ok(subscribe_interaction_request(alarm, &[first], false));
    a.expect_no_callbacks();
    b.call_ok(subscribe_interaction_request(event, &[second], true));
    expect_advised(&a, &on);
    // Two active subscribers, with and without regions: relevant until the last one is gone.
    c.subscribe_interaction("Event");
    b.call_ok(unsubscribe_interaction_request(event, &[second]));
    a.expect_no_callbacks();
    c.call_ok(proto::UnsubscribeInteractionClassRequest { interaction_class: Some(event.to_proto()) });
    expect_advised(&a, &off);

    // A federate that is lost takes its subscriptions with regions along.
    c.call_ok(subscribe_interaction_request(event, &[of_c], true));
    expect_advised(&a, &on);
    c.lose("cable");
    expect_advised(&a, &off);
    b.expect_no_callbacks();
}

// ---------------------------------------------------------------------------------------------------
// federation save and restore (4.19 to 4.32) with regions in place

/// A complete federation save by all joined federates, requested by the first one. Their callbacks must
/// have been drained before.
#[track_caller]
fn save_federation(federates: &[&TestFederate], label: &str) {
    federates[0].call_ok(proto::RequestFederationSaveRequest { label: label.to_owned() });
    for federate in federates {
        federate.call_ok(proto::FederateSaveBegunRequest {});
        federate.call_ok(proto::FederateSaveCompleteRequest {});
    }
    for federate in federates {
        let callbacks = federate.callbacks();
        assert!(
            matches!(callbacks.as_slice(), [Callback::InitiateFederateSave(_), Callback::FederationSaved(_)]),
            "{callbacks:#?}"
        );
    }
}

/// A complete federation restore by all joined federates, requested by the first one. Returns the
/// handle of the saved federate each of them is from now on. Their callbacks must have been drained
/// before.
#[track_caller]
fn restore_federation(federates: &[&TestFederate], label: &str) -> Vec<FederateHandle> {
    federates[0].call_ok(proto::RequestFederationRestoreRequest { label: label.to_owned() });
    let mut restored_as = Vec::new();
    for (index, federate) in federates.iter().enumerate() {
        let callbacks = federate.callbacks();
        if index == 0 {
            assert!(matches!(callbacks.first(), Some(Callback::RequestFederationRestoreSucceeded(_))));
        }
        let Some(Callback::InitiateFederateRestore(initiate)) = callbacks.last() else {
            panic!("expected Initiate Federate Restore at last: {callbacks:#?}");
        };
        restored_as.push(federate_of(&initiate.post_restore_federate_handle));
    }
    for federate in federates {
        federate.call_ok(proto::FederateRestoreCompleteRequest {});
    }
    for federate in federates {
        let _: proto::FederationRestored = federate.expect();
    }
    restored_as
}

#[test]
fn a_restored_federation_has_its_regions_associations_and_subscriptions_with_regions() {
    let rti = TestRti::new();
    let Tracks { a, b, c, track, position, speed, .. } = tracks(&rti);
    let event = a.publish_interaction("Event");

    // Before the save: an update region association, subscriptions with regions of an object class
    // (one active, one passive) and of an interaction class, the Convey Region Designator Sets switch
    // of b, and pending range bounds of a region specification and of a region template.
    let update = spec(&a, &[("X", 0, 10)]);
    let instance = register_with(&a, track, &[position], &[update]);
    let of_b = spec(&b, &[("X", 5, 6)]);
    subscribe_with(&b, track, &[position], &[of_b]);
    b.call_ok(subscribe_interaction_request(event, &[of_b], true));
    let of_c = spec(&c, &[("X", 50, 60)]);
    c.call_ok(subscribe_request(track, &[position], &[of_c], false));
    convey(&b, true);
    set_bounds(&a, update, "X", 55, 56);
    let template = create(&b, &["Y"]);
    set_bounds(&b, template, "Y", 7, 8);
    assert_eq!(discovered(&b), [instance]);

    let check = |when: &str| {
        // Routing: the update region of a overlaps the subscription region of b and not the one of c.
        a.update(instance, &[(position, "p")], when);
        let reflect: proto::ReflectAttributeValues = b.expect();
        assert_eq!(values_of(&reflect.attribute_values), values(&[(position, "p")]), "{when}");
        let sent_regions = BTreeSet::from([extent(&a, &[("X", 0, 10), ("Y", 0, 100)])]);
        assert_eq!(conveyed(&reflect.optional_sent_regions), Some(sent_regions), "{when}");
        a.call_ok(send_request(event, &[], &[update], when));
        assert_eq!(received(&b), [when]);
        c.expect_no_callbacks();
        a.expect_no_callbacks();
        // The committed bounds are in effect, the pending ones are not visible.
        assert_eq!(bounds(&a, update, "X"), (0, 10), "{when}");
        b.expect_exception(get_request(&b, template, "Y"), INVALID);
        // Delete Region is refused for every region in use.
        a.expect_exception(delete_request(update), IN_USE);
        b.expect_exception(delete_request(of_b), IN_USE);
        c.expect_exception(delete_request(of_c), IN_USE);
    };
    check("before the save");
    save_federation(&[&a, &b, &c], "S");

    // After the save everything changes.
    commit(&a, &[update]);
    assert_eq!(discovered(&c), [instance], "the update region overlaps the one of c now");
    a.call_ok(unassociate_request(instance, &[position], &[update]));
    a.call_ok(delete_request(update));
    b.call_ok(unsubscribe_request(track, &[position], &[of_b]));
    b.call_ok(unsubscribe_interaction_request(event, &[of_b]));
    b.call_ok(delete_request(of_b));
    commit(&b, &[template]);
    assert_eq!(bounds(&b, template, "Y"), (7, 8));
    convey(&b, false);
    let later = spec(&c, &[("X", 0, 100)]);
    subscribe_with(&c, track, &[position, speed], &[later]);
    c.call_ok(unsubscribe_request(track, &[position], &[of_c]));
    c.call_ok(delete_request(of_c));
    a.update(instance, &[(position, "p")], "after the save");
    expect_reflected(&c, &[&[(position, "p")]]);
    b.expect_no_callbacks();

    assert_eq!(restore_federation(&[&b, &a, &c], "S"), [b.handle, a.handle, c.handle]);
    check("after the restore");

    // The pending bounds are pending again and take effect at the commit: the update region moves from
    // the subscription region of b to the one of c, which did not know the instance when it saved.
    commit(&a, &[update]);
    assert_eq!(bounds(&a, update, "X"), (55, 56));
    assert_eq!(discovered(&c), [instance]);
    a.update(instance, &[(position, "q")], "tag");
    expect_reflected(&c, &[&[(position, "q")]]);
    b.expect_no_callbacks();
    commit(&b, &[template]);
    assert_eq!(bounds(&b, template, "Y"), (7, 8));
    // The region that was created after the save does not exist, and its handle is the next one again.
    c.expect_exception(delete_request(later), INVALID);
    assert_eq!(create(&c, &["X"]), later);
    // A region is free when its use ends, as it was before.
    a.call_ok(unassociate_request(instance, &[position], &[update]));
    a.call_ok(delete_request(update));
    b.call_ok(unsubscribe_request(track, &[position], &[of_b]));
    b.expect_exception(delete_request(of_b), IN_USE);
    b.call_ok(unsubscribe_interaction_request(event, &[of_b]));
    b.call_ok(delete_request(of_b));
}

#[test]
fn federates_that_take_over_saved_federates_take_over_their_regions() {
    let rti = TestRti::new();
    let [a, b] = federation(&rti);
    let track = a.publish("Track", &["Position"]);
    let position = a.attribute(track, "Position");
    let update = spec(&a, &[("X", 0, 10)]);
    let instance = register_with(&a, track, &[position], &[update]);
    let of_b = spec(&b, &[("X", 5, 6)]);
    subscribe_with(&b, track, &[position], &[of_b]);
    assert_eq!(discovered(&b), [instance]);
    save_federation(&[&a, &b], "S");

    // Both resign: the object instance and all regions are gone. Two other federates join, with the
    // names of the saved ones in the other order.
    a.resign(proto::ResignAction::DeleteObjects);
    b.resign(proto::ResignAction::NoAction);
    let y = rti.join("F", "B");
    let x = rti.join("F", "A");
    assert_eq!([y.handle, x.handle], [FederateHandle(3), FederateHandle(4)]);
    x.expect_exception(delete_request(update), INVALID);
    y.expect_exception(delete_request(of_b), INVALID);
    assert_eq!(restore_federation(&[&x, &y], "S"), [a.handle, b.handle]);

    // Each of them is the saved federate of its name now, with the regions that federate created and
    // what it used them for.
    assert_eq!(bounds(&x, update, "X"), (0, 10));
    assert_eq!(bounds(&y, of_b, "X"), (5, 6));
    x.expect_exception(delete_request(of_b), NOT_CREATED);
    y.expect_exception(delete_request(update), NOT_CREATED);
    x.expect_exception(delete_request(update), IN_USE);
    y.expect_exception(delete_request(of_b), IN_USE);
    x.update(instance, &[(position, "p")], "tag");
    expect_reflected(&y, &[&[(position, "p")]]);
    set_bounds(&x, update, "X", 6, 7);
    commit(&x, &[update]);
    x.update(instance, &[(position, "q")], "tag");
    y.expect_no_callbacks();
    // The handles of regions go on after the saved ones.
    assert_eq!(create(&x, &["X"]).0, of_b.0 + 1);
}

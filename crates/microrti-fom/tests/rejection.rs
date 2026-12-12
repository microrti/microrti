//! The rejection rules of 4.1.4.1, one test per rule, plus the structural rules of module merging.

use crate::common;

use common::*;
use microrti_core::ExceptionKind;
use microrti_fom::*;

/// A module that defines one item of every FDD table.
fn base() -> FomModule {
    let body = [
        objects(&object_class(
            "Vehicle",
            &format!(
                "<dimensions><dimension>Zone</dimension></dimensions>{}{}",
                attribute("Speed", "HLAbestEffort", "Receive"),
                object_class("Car", &attribute("Doors", "HLAreliable", "TimeStamp"))
            ),
        )),
        interactions(&interaction_class("Crash", "HLAreliable", "TimeStamp", &parameter("Severity"))),
        format!("<dimensions>{}</dimensions>", dimension("Zone", "10", "[0..10)")),
        "<transportations><transportation><name>Fast</name><reliable>No</reliable></transportation></transportations>"
            .to_owned(),
        "<switches><autoProvide isEnabled=\"true\"/><automaticResignAction resignAction=\"DeleteObjects\"/></switches>"
            .to_owned(),
        "<updateRates><updateRate><name>Hi</name><rate>20.0</rate></updateRate></updateRates>".to_owned(),
        "<dataTypes><simpleDataTypes><simpleData><name>Meters</name><representation>HLAfloat64BE</representation>\
         </simpleData></simpleDataTypes>\
         <enumeratedDataTypes><enumeratedData><name>Color</name><representation>HLAinteger32BE</representation>\
         <enumerator><name>Red</name><value>1</value></enumerator></enumeratedData></enumeratedDataTypes>\
         <variantRecordDataTypes>\
         <variantRecordData><name>Closed</name><discriminant>C</discriminant><dataType>Color</dataType>\
         <alternative><enumerator>Red</enumerator><name>R</name><dataType>HLAboolean</dataType></alternative>\
         <encoding>HLAvariantRecord</encoding></variantRecordData>\
         <variantRecordData><name>Open</name><discriminant>C</discriminant><dataType>Color</dataType>\
         <alternative><enumerator>Red</enumerator><name>R</name><dataType>HLAboolean</dataType></alternative>\
         <encoding>HLAextendableVariantRecord</encoding></variantRecordData>\
         </variantRecordDataTypes></dataTypes>"
            .to_owned(),
    ]
    .concat();
    module("base.xml", &body)
}

fn base_fdd() -> Fdd {
    let mut fdd = Fdd::with_standard_mim();
    fdd.merge(&[base()]).expect("the base module merges");
    fdd
}

/// Merges `body` as module `late.xml` into the base FDD and expects an InconsistentFOM rejection whose
/// message names the module and contains all `needles`; the FDD must be unchanged.
fn assert_rejected(body: &str, needles: &[&str]) -> FomError {
    let mut fdd = base_fdd();
    let before = fdd.clone();
    let error = fdd.merge(&[module("late.xml", body)]).expect_err("the module must be rejected");
    assert_eq!(error.kind(), ExceptionKind::InconsistentFOM, "{error}");
    assert!(matches!(error, FomError::Inconsistent { .. }), "{error:?}");
    assert_eq!(error.designator(), "late.xml");
    let message = error.to_string();
    assert!(message.contains("late.xml"), "{message}");
    for needle in needles {
        assert!(message.contains(needle), "'{needle}' not in: {message}");
    }
    assert_eq!(fdd, before, "a rejected merge must not change the FDD");
    error
}

/// Merges `body` into the base FDD and expects success.
fn assert_accepted(body: &str) -> (Fdd, MergeReport) {
    let mut fdd = base_fdd();
    let report = fdd.merge(&[module("late.xml", body)]).unwrap_or_else(|error| panic!("{error}"));
    (fdd, report)
}

// --- rule 1: attribute transportation / order --------------------------------------------------------

#[test]
fn rule_attribute_transportation_mismatch() {
    let body = objects(&object_class("Vehicle", &attribute("Speed", "HLAreliable", "Receive")));
    assert_rejected(&body, &["attribute HLAobjectRoot.Vehicle.Speed", "'HLAreliable'", "'HLAbestEffort'"]);
    // The same holds when the class is only extended (no full definition).
    let body = objects(&object_scaffold("Vehicle", &attribute("Speed", "Fast", "Receive")));
    assert_rejected(&body, &["transportation", "'Fast'", "'HLAbestEffort'"]);
}

#[test]
fn rule_attribute_order_mismatch() {
    let body = objects(&object_class("Vehicle", &attribute("Speed", "HLAbestEffort", "TimeStamp")));
    assert_rejected(&body, &["attribute HLAobjectRoot.Vehicle.Speed", "order", "'TimeStamp'", "'Receive'"]);
    // An attribute of the MIM is protected in the same way.
    let body = "<objects><objectClass><name>HLAobjectRoot</name><sharing>Neither</sharing>".to_owned()
        + &attribute("HLAprivilegeToDeleteObject", "HLAreliable", "Receive")
        + "</objectClass></objects>";
    assert_rejected(&body, &["HLAobjectRoot.HLAprivilegeToDeleteObject", "'Receive'", "'TimeStamp'"]);
}

#[test]
fn same_attribute_name_in_another_class_is_no_conflict() {
    let body = objects(&object_class("Boat", &attribute("Speed", "HLAreliable", "TimeStamp")));
    let (fdd, report) = assert_accepted(&body);
    assert!(report.modules[0].contributed);
    let vehicle = fdd.object_class_by_name("Vehicle").unwrap();
    let boat = fdd.object_class_by_name("Boat").unwrap();
    assert_ne!(fdd.attribute_by_name(vehicle, "Speed"), fdd.attribute_by_name(boat, "Speed"));
}

// --- rule 2: interaction class transportation / order ------------------------------------------------

#[test]
fn rule_interaction_class_transportation_mismatch() {
    let body = interactions(&interaction_class("Crash", "HLAbestEffort", "TimeStamp", ""));
    assert_rejected(
        &body,
        &["interactionClass HLAinteractionRoot.Crash", "'HLAbestEffort'", "'HLAreliable'"],
    );
}

#[test]
fn rule_interaction_class_order_mismatch() {
    let body = interactions(&interaction_class("Crash", "HLAreliable", "Receive", ""));
    assert_rejected(&body, &["interactionClass HLAinteractionRoot.Crash", "'Receive'", "'TimeStamp'"]);
    // The MIM root is protected in the same way.
    let body = "<interactions><interactionClass><name>HLAinteractionRoot</name><sharing>Neither</sharing>\
                <transportation>HLAreliable</transportation><order>Receive</order></interactionClass></interactions>";
    assert_rejected(body, &["interactionClass HLAinteractionRoot", "'Receive'", "'TimeStamp'"]);
}

// --- rule 3: dimension upper bound / value when unspecified ------------------------------------------

#[test]
fn rule_dimension_upper_bound_mismatch() {
    let body = format!("<dimensions>{}</dimensions>", dimension("Zone", "11", "[0..10)"));
    assert_rejected(&body, &["dimension Zone", "upperBound", "'11'", "'10'"]);
    // A missing upper bound differs from a given one.
    let body = "<dimensions><dimension><name>Zone</name><inputDataTypes/><value>[0..10)</value></dimension></dimensions>";
    assert_rejected(body, &["dimension Zone", "unspecified", "'10'"]);
    let body = format!("<dimensions>{}</dimensions>", dimension("HLAfederate", "5", "Excluded"));
    assert_rejected(&body, &["dimension HLAfederate", "'5'", "unspecified"]);
}

#[test]
fn rule_dimension_unspecified_value_mismatch() {
    let body = format!("<dimensions>{}</dimensions>", dimension("Zone", "10", "Excluded"));
    assert_rejected(&body, &["dimension Zone", "'Excluded'", "'[0..10)'"]);
    let body = format!("<dimensions>{}</dimensions>", dimension("Zone", "10", "[0..9)"));
    assert_rejected(&body, &["'[0..9)'", "'[0..10)'"]);
    // An identical dimension is accepted: the descriptions are prose and are not compared, the
    // normalization is compared without white space (the input data types and a different normalization
    // are tested in omt_merge.rs).
    let body = "<dimensions><dimension><name>Zone</name><inputDataTypes/>\
                <inputDataDescription>other text</inputDataDescription><upperBound>10</upperBound>\
                <normalization> N A </normalization><value>[0..10)</value></dimension></dimensions>";
    let (_, report) = assert_accepted(body);
    assert!(!report.modules[0].contributed);
}

// --- rule 4: transportation reliability --------------------------------------------------------------

#[test]
fn rule_transportation_reliability_mismatch() {
    let body = "<transportations><transportation><name>Fast</name><reliable>Yes</reliable></transportation></transportations>";
    assert_rejected(body, &["transportation Fast", "'Yes'", "'No'"]);
    let body = "<transportations><transportation><name>HLAreliable</name><reliable>No</reliable></transportation></transportations>";
    assert_rejected(body, &["transportation HLAreliable", "'No'", "'Yes'"]);
    // Only the description differs: accepted, nothing added.
    let body = "<transportations><transportation><name>Fast</name><reliable>No</reliable>\
                <semantics>described differently</semantics></transportation></transportations>";
    let (_, report) = assert_accepted(body);
    assert!(report.modules[0].changes.is_empty());
}

// --- rule 5: update rate -----------------------------------------------------------------------------

#[test]
fn rule_update_rate_mismatch() {
    let body = "<updateRates><updateRate><name>Hi</name><rate>25</rate></updateRate></updateRates>";
    assert_rejected(body, &["updateRate Hi", "'25'", "'20'"]);
    // The same number written differently is the same rate; a new name is added.
    let body = "<updateRates><updateRate><name>Hi</name><rate>20</rate></updateRate>\
                <updateRate><name>Lo</name><rate>0.5</rate></updateRate></updateRates>";
    let (fdd, report) = assert_accepted(body);
    assert!(report.modules[0].contributed);
    assert_eq!(fdd.update_rate_value("Hi"), Some(20.0));
    assert_eq!(fdd.update_rate_value("Lo"), Some(0.5));
    assert_eq!(fdd.update_rate_by_name("Lo"), Some(UpdateRateId(1)));
}

// --- rule 6: switches --------------------------------------------------------------------------------

#[test]
fn rule_switch_mismatch() {
    // Differs from a value another module specified.
    assert_rejected(
        "<switches><autoProvide isEnabled=\"false\"/></switches>",
        &["switch autoProvide", "'disabled'", "'enabled'"],
    );
    assert_rejected(
        "<switches><automaticResignAction resignAction=\"NoAction\"/></switches>",
        &["switch automaticResignAction", "'NoAction'", "'DeleteObjects'"],
    );
    // After Create an unspecified switch has its default; a later module may not change it either.
    assert_rejected(
        "<switches><serviceReporting isEnabled=\"true\"/></switches>",
        &["switch serviceReporting", "'enabled'", "'disabled'"],
    );
    // Repeating current values (specified or defaulted) is fine and adds nothing.
    let (fdd, report) = assert_accepted(
        "<switches><autoProvide isEnabled=\"true\"/><serviceReporting isEnabled=\"false\"/>\
         <automaticResignAction resignAction=\"DeleteObjects\"/></switches>",
    );
    assert!(report.modules[0].changes.is_empty());
    assert!(fdd.switches().auto_provide);
    assert_eq!(fdd.switches().automatic_resign_action, ResignAction::DeleteObjects);
}

#[test]
fn switches_of_one_create_call_must_agree_and_defaults_fill_the_rest() {
    let on = module("on.xml", "<switches><nonRegulatedGrant isEnabled=\"true\"/></switches>");
    let off = module("off.xml", "<switches><nonRegulatedGrant isEnabled=\"false\"/></switches>");
    let other = module("other.xml", "<switches><allowRelaxedDDM isEnabled=\"true\"/></switches>");

    let mut fdd = Fdd::with_standard_mim();
    let before = fdd.clone();
    let error = fdd.merge(&[on.clone(), off.clone()]).expect_err("conflicting switches in one call");
    assert_eq!(error.kind(), ExceptionKind::InconsistentFOM);
    assert_eq!(error.designator(), "off.xml");
    assert_eq!(fdd, before);

    // Different switches from different modules combine; all others get the defaults.
    let report = fdd.merge(&[on.clone(), other]).expect("compatible switches");
    assert!(report.modules.iter().all(|m| m.contributed));
    let expected = Switches { non_regulated_grant: true, allow_relaxed_ddm: true, ..Switches::default() };
    assert_eq!(fdd.switches(), &expected);
    assert!(fdd.is_switch_specified(Switch::NonRegulatedGrant));
    assert!(!fdd.is_switch_specified(Switch::AutoProvide));
    assert!(fdd.switches_final());

    // A join may repeat but not change them.
    assert!(fdd.merge(&[on]).is_ok());
    assert_eq!(fdd.merge(&[off]).expect_err("changed switch").kind(), ExceptionKind::InconsistentFOM);
    let late = module("late.xml", "<switches><autoProvide isEnabled=\"true\"/></switches>");
    assert_eq!(fdd.merge(&[late]).expect_err("default is final").kind(), ExceptionKind::InconsistentFOM);
    assert_eq!(fdd.switches(), &expected);
}

#[test]
fn switches_value_accessors() {
    let mut switches = Switches::default();
    for &switch in Switch::ALL {
        if switch == Switch::AutomaticResignAction {
            assert!(!switches.set(switch, SwitchValue::Enabled(true)));
            assert!(switches.set(switch, SwitchValue::ResignAction(ResignAction::DeleteObjectsThenDivest)));
            assert_eq!(
                switches.get(switch),
                SwitchValue::ResignAction(ResignAction::DeleteObjectsThenDivest)
            );
        } else {
            assert!(!switches.set(switch, SwitchValue::ResignAction(ResignAction::NoAction)));
            assert_eq!(switches.get(switch), SwitchValue::Enabled(false));
            assert!(switches.set(switch, SwitchValue::Enabled(true)));
            assert_eq!(switches.get(switch), SwitchValue::Enabled(true));
        }
        assert_eq!(Switch::from_name(switch.name()), Some(switch));
    }
    assert!(switches.send_service_reports_to_file && switches.advisories_use_known_class);
}

// --- rule 7: non-compliant module --------------------------------------------------------------------

#[test]
fn rule_noncompliant_module_is_rejected_before_merging() {
    // An attribute without order is not a compliant module: it never becomes a FomModule.
    let body = objects(&object_class(
        "Vehicle",
        "<attribute><name>Weight</name><transportation>HLAreliable</transportation></attribute>",
    ));
    let error = parse_module("broken.xml", doc(&body).as_bytes()).expect_err("non-compliant");
    assert_eq!(error.kind(), ExceptionKind::InvalidFOM);
    assert!(error.to_string().contains("broken.xml"));
    assert!(error.to_string().contains("attribute HLAobjectRoot.Vehicle.Weight"));
    assert!(error.to_string().contains("'order'"));
}

// --- full definitions and scaffolding ----------------------------------------------------------------

#[test]
fn class_without_full_definition_is_rejected() {
    let body = objects(&object_scaffold("Ghost", &attribute("Weight", "HLAreliable", "Receive")));
    assert_rejected(&body, &["objectClass HLAobjectRoot.Ghost", "no full definition"]);
    let body = objects(&object_scaffold("Ghost", &object_class("Child", "")));
    assert_rejected(&body, &["objectClass HLAobjectRoot.Ghost", "no full definition"]);
    let body = interactions(&interaction_scaffold("Ghost", &parameter("P")));
    assert_rejected(&body, &["interactionClass HLAinteractionRoot.Ghost", "no full definition"]);
    // Sharing alone does not define an interaction class: transportation and order are needed. With
    // sharing the description is a regular one (IEEE 1516.2-2025 clause 3), which 4.6.2 requires to have
    // transportation and order: the module is invalid on its own.
    let body =
        interactions("<interactionClass><name>Ghost</name><sharing>Publish</sharing></interactionClass>");
    let error = parse_module("late.xml", doc(&body).as_bytes()).expect_err("sharing without transportation");
    assert_eq!(error.kind(), ExceptionKind::InvalidFOM, "{error}");
    assert!(error.to_string().contains("interactionClass HLAinteractionRoot.Ghost"), "{error}");
}

#[test]
fn scaffolding_refers_to_classes_defined_elsewhere() {
    // Scaffolding for existing classes with a new subclass below.
    let body = objects(&object_scaffold("Vehicle", &object_scaffold("Car", &object_class("Cabrio", ""))))
        + &interactions(&interaction_scaffold(
            "Crash",
            &interaction_class("Pileup", "HLAreliable", "Receive", ""),
        ));
    let (fdd, report) = assert_accepted(&body);
    assert_eq!(report.modules[0].changes.len(), 2);
    let cabrio = fdd.object_class_by_name("Vehicle.Car.Cabrio").unwrap();
    let speed = fdd.attribute_by_name(cabrio, "Speed").expect("inherited through scaffolding");
    assert_eq!(
        fdd.object_class_name(fdd.attribute(speed).unwrap().declaring_class),
        Some("HLAobjectRoot.Vehicle")
    );
    assert!(fdd.attribute_by_name(cabrio, "Doors").is_some());
    let pileup = fdd.interaction_class_by_name("Crash.Pileup").unwrap();
    assert!(fdd.parameter_by_name(pileup, "Severity").is_some());
    assert!(fdd.object_class_dimensions(cabrio).unwrap().contains(&fdd.dimension_by_name("Zone").unwrap()));
}

#[test]
fn repeated_definitions_are_merged_by_union() {
    // Vehicle is defined again in full with one known and one new attribute (a different sharing is
    // rejected, see omt_merge.rs).
    let body = objects(&format!(
        "<objectClass><name>Vehicle</name><sharing>PublishSubscribe</sharing>{}{}</objectClass>",
        attribute("Speed", "HLAbestEffort", "Receive"),
        attribute("Mass", "HLAreliable", "TimeStamp")
    )) + &interactions(&interaction_class(
        "Crash",
        "HLAreliable",
        "TimeStamp",
        &(parameter("Severity") + &parameter("Cause")),
    ));
    let (fdd, report) = assert_accepted(&body);
    let categories: Vec<ChangeCategory> = report.modules[0].changes.iter().map(|c| c.category).collect();
    assert_eq!(categories, [ChangeCategory::Parameter, ChangeCategory::Attribute]);
    let vehicle = fdd.object_class_by_name("Vehicle").unwrap();
    let car = fdd.object_class_by_name("Vehicle.Car").unwrap();
    assert_eq!(fdd.object_class(vehicle).unwrap().sharing, Sharing::PublishSubscribe);
    let mass = fdd.attribute_by_name(vehicle, "Mass").unwrap();
    assert_eq!(fdd.attribute_by_name(car, "Mass"), Some(mass));
    assert_eq!(fdd.attributes_of(car).len(), 4);
    let crash = fdd.interaction_class_by_name("Crash").unwrap();
    assert_eq!(fdd.parameters_of(crash).len(), 2);
}

#[test]
fn extension_must_not_shadow_or_duplicate_inherited_names() {
    // Car already inherits Speed from Vehicle.
    let body = objects(&object_scaffold(
        "Vehicle",
        &object_scaffold("Car", &attribute("Speed", "HLAbestEffort", "Receive")),
    ));
    assert_rejected(&body, &["attribute HLAobjectRoot.Vehicle.Car.Speed", "HLAobjectRoot.Vehicle"]);
    // Adding Doors to Vehicle would clash with the attribute its subclass Car declares.
    let body = objects(&object_scaffold("Vehicle", &attribute("Doors", "HLAreliable", "TimeStamp")));
    assert_rejected(&body, &["Doors", "HLAobjectRoot.Vehicle.Car"]);
    // The same for parameters.
    let body = interactions(&interaction_scaffold(
        "Crash",
        &interaction_class("Pileup", "HLAreliable", "TimeStamp", &parameter("Severity")),
    ));
    assert_rejected(
        &body,
        &["parameter HLAinteractionRoot.Crash.Pileup.Severity", "HLAinteractionRoot.Crash"],
    );
}

// --- references --------------------------------------------------------------------------------------

#[test]
fn unknown_references_are_rejected() {
    let body = objects(&object_class("Boat", &attribute("Speed", "Teleport", "Receive")));
    assert_rejected(&body, &["attribute HLAobjectRoot.Boat.Speed", "transportation type 'Teleport'"]);

    let body = interactions(&interaction_class("Splash", "Teleport", "Receive", ""));
    assert_rejected(&body, &["interactionClass HLAinteractionRoot.Splash", "'Teleport'"]);

    let body = objects(&object_class("Boat", "<dimensions><dimension>Depth</dimension></dimensions>"));
    assert_rejected(&body, &["objectClass HLAobjectRoot.Boat", "dimension 'Depth'"]);

    let body = interactions(
        "<interactionClass><name>Splash</name><sharing>Publish</sharing>\
         <dimensions><dimension>Depth</dimension></dimensions>\
         <transportation>HLAreliable</transportation><order>Receive</order></interactionClass>",
    );
    assert_rejected(&body, &["interactionClass HLAinteractionRoot.Splash", "dimension 'Depth'"]);

    let body = objects(&object_class(
        "Boat",
        "<attribute><name>Hull</name><dataType>HullType</dataType><transportation>HLAreliable</transportation>\
         <order>Receive</order></attribute>",
    ));
    assert_rejected(&body, &["attribute HLAobjectRoot.Boat.Hull", "data type 'HullType'"]);

    let body = interactions(&interaction_class(
        "Splash",
        "HLAreliable",
        "Receive",
        "<parameter><name>Size</name><dataType>SplashSize</dataType></parameter>",
    ));
    assert_rejected(&body, &["parameter HLAinteractionRoot.Splash.Size", "data type 'SplashSize'"]);

    let body = objects(&object_class(
        "Boat",
        "<directedInteraction><name>HLAinteractionRoot.Sink</name><sharing>Publish</sharing></directedInteraction>",
    ));
    assert_rejected(&body, &["objectClass HLAobjectRoot.Boat", "'HLAinteractionRoot.Sink'"]);

    let body = "<dataTypes><simpleDataTypes><simpleData><name>Feet</name><representation>HLAfloat128BE</representation>\
                </simpleData></simpleDataTypes></dataTypes>";
    assert_rejected(body, &["dataType Feet", "data type 'HLAfloat128BE'"]);

    let body = "<dataTypes><referenceDataTypes><referenceDataType><name>BoatRef</name>\
                <representation>HLAunicodeString</representation><referenceClass>HLAobjectRoot.Boat</referenceClass>\
                <referencedAttribute>Name</referencedAttribute></referenceDataType></referenceDataTypes></dataTypes>";
    assert_rejected(body, &["dataType BoatRef", "object class 'HLAobjectRoot.Boat'"]);

    let body = "<dimensions><dimension><name>Depth</name><inputDataTypes><dataType>Fathoms</dataType>\
                </inputDataTypes><upperBound>3</upperBound><value>Excluded</value></dimension></dimensions>";
    assert_rejected(body, &["dimension Depth", "data type 'Fathoms'"]);

    let body = "<time><logicalTime><dataType>StarDate</dataType></logicalTime></time>";
    assert_rejected(body, &["time/logicalTime", "data type 'StarDate'"]);
}

#[test]
fn references_resolve_across_the_modules_of_one_call() {
    // Each module alone has unresolved references; together, in any order, they are complete.
    let types = module(
        "types.xml",
        "<transportations><transportation><name>Sonar</name><reliable>Yes</reliable></transportation></transportations>\
         <dimensions><dimension><name>Depth</name><inputDataTypes/><upperBound>3</upperBound><value>[1)</value>\
         </dimension></dimensions>\
         <dataTypes><simpleDataTypes><simpleData><name>Fathoms</name><representation>HLAfloat32BE</representation>\
         </simpleData></simpleDataTypes></dataTypes>",
    );
    let classes = module(
        "classes.xml",
        &(objects(&object_class(
            "Boat",
            "<directedInteraction><name>Sink</name></directedInteraction>\
             <dimensions><dimension>Depth</dimension></dimensions>\
             <attribute><name>Draught</name><dataType>Fathoms</dataType><transportation>Sonar</transportation>\
             <order>Receive</order></attribute>",
        )) + &interactions(&interaction_class("Sink", "Sonar", "Receive", ""))),
    );
    for order in [[types.clone(), classes.clone()], [classes.clone(), types.clone()]] {
        let mut fdd = Fdd::with_standard_mim();
        fdd.merge(&order).expect("complete together");
        let boat = fdd.object_class_by_name("Boat").unwrap();
        let sink = fdd.interaction_class_by_name("Sink").unwrap();
        let directed = fdd.directed_interaction(boat, sink).expect("directed interaction by short name");
        assert_eq!(directed.sharing, Sharing::Neither, "sharing defaults to Neither");
        let draught = fdd.attribute(fdd.attribute_by_name(boat, "Draught").unwrap()).unwrap();
        assert_eq!(fdd.transportation_name(draught.transportation), Some("Sonar"));
        let depth = fdd.dimension(fdd.dimension_by_name("Depth").unwrap()).unwrap();
        assert_eq!(depth.value, Some(DimensionDefault::Value(1)));
        assert_eq!(depth.value.unwrap().range(), Some((1, 2)));
    }
    let mut fdd = Fdd::with_standard_mim();
    let error = fdd.merge(std::slice::from_ref(&classes)).expect_err("incomplete alone");
    assert_eq!(error.kind(), ExceptionKind::InconsistentFOM);
    assert_eq!(error.designator(), "classes.xml");
}

// --- data types --------------------------------------------------------------------------------------

#[test]
fn data_types_with_the_same_name_must_be_equivalent() {
    let simple = |representation: &str| {
        format!(
            "<dataTypes><simpleDataTypes><simpleData><name>Meters</name><representation>{representation}\
             </representation><semantics>other words</semantics></simpleData></simpleDataTypes></dataTypes>"
        )
    };
    assert_rejected(&simple("HLAfloat32BE"), &["dataType Meters", "'HLAfloat32BE'", "'HLAfloat64BE'"]);
    let (_, report) = assert_accepted(&simple("HLAfloat64BE"));
    assert!(report.modules[0].changes.is_empty(), "prose is not compared");

    // Same name in another table.
    let body = "<dataTypes><arrayDataTypes><arrayData><name>Meters</name><dataType>HLAbyte</dataType>\
                <cardinality>Dynamic</cardinality><encoding>HLAvariableArray</encoding></arrayData></arrayDataTypes>\
                </dataTypes>";
    assert_rejected(body, &["dataType Meters", "array data type", "simple data type"]);

    // A MIM type redefined differently.
    let body = "<dataTypes><basicDataRepresentations><basicData><name>HLAinteger32BE</name><size>16</size>\
                <endian>Big</endian></basicData></basicDataRepresentations></dataTypes>";
    assert_rejected(body, &["dataType HLAinteger32BE", "size", "'16'", "'32'"]);
    let body = "<dataTypes><arrayDataTypes><arrayData><name>HLAunicodeString</name><dataType>HLAunicodeChar</dataType>\
                <cardinality>12</cardinality><encoding>HLAfixedArray</encoding></arrayData></arrayDataTypes></dataTypes>";
    assert_rejected(body, &["dataType HLAunicodeString", "cardinality", "'12'", "'Dynamic'"]);
}

#[test]
fn enumerated_types_gain_enumerators() {
    let extension = |name: &str, value: &str| {
        format!(
            "<dataTypes><enumeratedDataTypes><enumeratedData><name>Color</name>\
             <enumerator><name>{name}</name><value>{value}</value></enumerator></enumeratedData>\
             </enumeratedDataTypes></dataTypes>"
        )
    };
    let (fdd, report) = assert_accepted(&extension("Blue", "2"));
    assert_eq!(report.modules[0].changes.len(), 1);
    assert_eq!(report.modules[0].changes[0].category, ChangeCategory::DataType);
    assert!(!report.modules[0].contributed, "data types alone do not list a module (4.1.4.2)");
    match fdd.data_type("Color") {
        Some(DataType::Enumerated(color)) => {
            let names: Vec<&str> = color.enumerators.iter().map(|e| e.name.as_str()).collect();
            assert_eq!(names, ["Red", "Blue"]);
            assert_eq!(color.representation.as_deref(), Some("HLAinteger32BE"));
        }
        other => panic!("unexpected {other:?}"),
    }
    // A known enumerator gains the values of a later definition (1516.2 table 56, C.3), but a value may
    // name only one enumerator.
    let (fdd, report) = assert_accepted(&extension("Red", "7"));
    assert_eq!(report.modules[0].changes.len(), 1);
    match fdd.data_type("Color") {
        Some(DataType::Enumerated(color)) => assert_eq!(color.enumerators[0].values, ["1", "7"]),
        other => panic!("unexpected {other:?}"),
    }
    assert_rejected(&extension("Blue", "1"), &["dataType Color", "'1'", "'Red'", "'Blue'"]);
    let (_, report) = assert_accepted(&extension("Red", "1"));
    assert!(report.modules[0].changes.is_empty());
    // A second full definition must use the same representation.
    let body = "<dataTypes><enumeratedDataTypes><enumeratedData><name>Color</name>\
                <representation>HLAinteger16BE</representation></enumeratedData></enumeratedDataTypes></dataTypes>";
    assert_rejected(body, &["dataType Color", "'HLAinteger16BE'", "'HLAinteger32BE'"]);
    // An extension of a type nobody defines is incomplete.
    let body = "<dataTypes><enumeratedDataTypes><enumeratedData><name>Shade</name>\
                <enumerator><name>Dark</name><value>1</value></enumerator></enumeratedData></enumeratedDataTypes>\
                </dataTypes>";
    assert_rejected(body, &["dataType Shade", "no full definition"]);
}

#[test]
fn only_extendable_variant_records_gain_alternatives() {
    let extension = |record: &str, enumerator: &str, field: &str| {
        format!(
            "<dataTypes><enumeratedDataTypes><enumeratedData><name>Color</name>\
             <enumerator><name>Blue</name><value>2</value></enumerator></enumeratedData></enumeratedDataTypes>\
             <variantRecordDataTypes><variantRecordData><name>{record}</name>\
             <alternative><enumerator>{enumerator}</enumerator><name>{field}</name><dataType>HLAboolean</dataType>\
             </alternative></variantRecordData></variantRecordDataTypes></dataTypes>"
        )
    };
    let (fdd, _) = assert_accepted(&extension("Open", "Blue", "B"));
    match fdd.data_type("Open") {
        Some(DataType::VariantRecord(open)) => {
            assert_eq!(open.alternatives.len(), 2);
            assert_eq!(open.alternatives[1].name.as_deref(), Some("B"));
            assert_eq!(open.discriminant.as_deref(), Some("C"));
        }
        other => panic!("unexpected {other:?}"),
    }
    assert_rejected(
        &extension("Closed", "Blue", "B"),
        &["dataType Closed", "'HLAvariantRecord'", "HLAextendableVariantRecord"],
    );
    // Repeating a known alternative is fine for both; changing one is not.
    assert_accepted(&extension("Closed", "Red", "R"));
    assert_rejected(&extension("Open", "Red", "Other"), &["dataType Open", "'Other'", "'R'"]);
    assert_rejected(&extension("Nowhere", "Red", "R"), &["dataType Nowhere", "no full definition"]);

    // Two definitions of a record that is not extendable must list the same alternatives, whichever
    // comes first; for the extendable encoding the alternatives are united.
    let record = |encoding: &str, enumerators: &[&str]| {
        let alternatives: String = enumerators
            .iter()
            .map(|e| format!("<alternative><enumerator>{e}</enumerator><name>F{e}</name><dataType>HLAboolean</dataType></alternative>"))
            .collect();
        format!(
            "<dataTypes><enumeratedDataTypes><enumeratedData><name>Pick</name>\
             <representation>HLAinteger32BE</representation>\
             <enumerator><name>A</name><value>1</value></enumerator>\
             <enumerator><name>B</name><value>2</value></enumerator></enumeratedData></enumeratedDataTypes>\
             <variantRecordDataTypes><variantRecordData><name>Rec</name><discriminant>P</discriminant>\
             <dataType>Pick</dataType>{alternatives}<encoding>{encoding}</encoding></variantRecordData>\
             </variantRecordDataTypes></dataTypes>"
        )
    };
    for (first, second) in [(&["A", "B"][..], &["A"][..]), (&["A"][..], &["A", "B"][..])] {
        let modules = |encoding: &str| {
            [module("first.xml", &record(encoding, first)), module("second.xml", &record(encoding, second))]
        };
        let mut fdd = base_fdd();
        let before = fdd.clone();
        let error = fdd.merge(&modules("HLAvariantRecord")).expect_err("different alternatives");
        assert_eq!(error.kind(), ExceptionKind::InconsistentFOM);
        assert!(error.to_string().contains("dataType Rec"), "{error}");
        assert_eq!(fdd, before);
        fdd.merge(&modules("HLAextendableVariantRecord")).expect("extendable records are united");
        match fdd.data_type("Rec") {
            Some(DataType::VariantRecord(rec)) => assert_eq!(rec.alternatives.len(), 2),
            other => panic!("unexpected {other:?}"),
        }
    }
    let mut fdd = base_fdd();
    let same = [
        module("first.xml", &record("HLAvariantRecord", &["A", "B"])),
        module("second.xml", &record("HLAvariantRecord", &["A", "B"])),
    ];
    let report = fdd.merge(&same).expect("identical definitions are fine");
    assert!(report.modules[1].changes.is_empty());
}

// --- atomicity ---------------------------------------------------------------------------------------

#[test]
fn a_failed_call_adds_nothing_from_any_of_its_modules() {
    let good = module(
        "good.xml",
        &(objects(&object_class("Boat", &attribute("Length", "HLAreliable", "Receive")))
            + "<updateRates><updateRate><name>Lo</name><rate>1</rate></updateRate></updateRates>"),
    );
    let bad = module(
        "bad.xml",
        "<updateRates><updateRate><name>Hi</name><rate>99</rate></updateRate></updateRates>",
    );

    let mut fdd = base_fdd();
    let before = fdd.clone();
    let xml_before = fdd.to_xml();
    for call in [[good.clone(), bad.clone()], [bad.clone(), good.clone()]] {
        let error = fdd.merge(&call).expect_err("one module is rejected");
        assert_eq!(error.designator(), "bad.xml");
        assert_eq!(fdd, before);
        assert!(fdd.object_class_by_name("Boat").is_none());
        assert!(fdd.update_rate_by_name("Lo").is_none());
        assert!(fdd.module("good.xml").is_none());
        assert_eq!(fdd.to_xml(), xml_before);
    }
    // The good module alone is accepted afterwards and gets the ids the failed calls did not consume.
    let next_class = ObjectClassId(fdd.object_classes().len() as u32);
    let next_attribute = AttributeId(fdd.attributes().len() as u32);
    fdd.merge(&[good]).expect("accepted alone");
    assert_eq!(fdd.object_class_by_name("Boat"), Some(next_class));
    assert_eq!(fdd.attribute_by_name(next_class, "Length"), Some(next_attribute));
}

#[test]
fn empty_merge_is_a_no_op_that_closes_the_switches() {
    let mut fdd = Fdd::with_standard_mim();
    let tables = fdd.to_xml();
    let report = fdd.merge(&[]).expect("nothing to merge");
    assert!(report.modules.is_empty());
    assert_eq!(fdd.to_xml(), tables);
    assert!(fdd.switches_final());
}

//! Module merging against IEEE 1516.2-2025 clause 7, its Table 56 (one test per row) and the principles of
//! Annex C, as far as they apply to the FDD of an RTI (1516.1-2025 4.1.4.1). Every acceptance checks the
//! merged FDD, every refusal the exception, the module blamed, the item and an unchanged FDD.
//!
//! What the crate compares, completes or leaves out is described in its documentation ("Rules applied").

use crate::common;

use common::*;
use microrti_core::ExceptionKind;
use microrti_fom::*;

/// An attribute with only the mandatory columns.
fn bare_attribute(name: &str) -> String {
    format!(
        "<attribute><name>{name}</name><transportation>HLAreliable</transportation><order>Receive</order>\
         </attribute>"
    )
}

/// An attribute with every column given; `column` replaces one of them (`("dataType", "Meters")`).
fn attribute_with(name: &str, column: (&str, &str)) -> String {
    let mut columns = vec![
        ("dataType", "HLAboolean"),
        ("updateType", "Static"),
        ("updateCondition", "NA"),
        ("valueRequired", "false"),
        ("ownership", "NoTransfer"),
        ("sharing", "PublishSubscribe"),
        ("transportation", "HLAreliable"),
        ("order", "Receive"),
        ("semantics", "Speed of the vehicle"),
    ];
    for entry in &mut columns {
        if entry.0 == column.0 {
            entry.1 = column.1;
        }
    }
    let body: String =
        columns.iter().map(|(element, value)| format!("<{element}>{value}</{element}>")).collect();
    format!("<attribute><name>{name}</name>{body}</attribute>")
}

fn data_types(tables: &str) -> String {
    format!("<dataTypes>{tables}</dataTypes>")
}

fn enumerated(name: &str, representation: Option<&str>, enumerators: &[(&str, &[&str])]) -> String {
    let representation =
        representation.map(|r| format!("<representation>{r}</representation>")).unwrap_or_default();
    let enumerators: String = enumerators
        .iter()
        .map(|(name, values)| {
            let values: String = values.iter().map(|v| format!("<value>{v}</value>")).collect();
            format!("<enumerator><name>{name}</name>{values}</enumerator>")
        })
        .collect();
    format!(
        "<enumeratedDataTypes><enumeratedData><name>{name}</name>{representation}{enumerators}</enumeratedData>\
         </enumeratedDataTypes>"
    )
}

/// A variant record; `header` is `Some((discriminant, type, encoding))` for a full definition, `None` for an
/// extension. Alternatives are `(enumerator set, name, data type)`.
fn variant(name: &str, header: Option<(&str, &str, &str)>, alternatives: &[(&str, &str, &str)]) -> String {
    let alternatives: String = alternatives
        .iter()
        .map(|(set, alternative, data_type)| {
            format!(
                "<alternative><enumerator>{set}</enumerator><name>{alternative}</name>\
                 <dataType>{data_type}</dataType></alternative>"
            )
        })
        .collect();
    let (head, tail) = match header {
        Some((discriminant, data_type, encoding)) => (
            format!("<discriminant>{discriminant}</discriminant><dataType>{data_type}</dataType>"),
            format!("<encoding>{encoding}</encoding>"),
        ),
        None => (String::new(), String::new()),
    };
    format!(
        "<variantRecordDataTypes><variantRecordData><name>{name}</name>{head}{alternatives}{tail}\
         </variantRecordData></variantRecordDataTypes>"
    )
}

/// One module of every table the FDD keeps.
fn base() -> FomModule {
    let body = [
        objects(&object_class(
            "Vehicle",
            &format!(
                "<directedInteraction><name>HLAinteractionRoot.Honk</name><sharing>Publish</sharing>\
                 </directedInteraction><dimensions><dimension>Zone</dimension></dimensions>\
                 <semantics>A vehicle</semantics>{}",
                attribute_with("Speed", ("semantics", "Speed of the vehicle"))
            ),
        )),
        interactions(
            "<interactionClass><name>Honk</name><sharing>PublishSubscribe</sharing>\
             <transportation>HLAreliable</transportation><order>Receive</order><semantics>A honk</semantics>\
             <parameter><name>Volume</name><dataType>HLAinteger32BE</dataType><semantics>How loud</semantics>\
             </parameter></interactionClass>"
        ),
        "<dimensions><dimension><name>Zone</name><inputDataTypes><dataType>HLAinteger32BE</dataType>\
         <dataType>Color</dataType></inputDataTypes><inputDataDescription>Zone number</inputDataDescription>\
         <upperBound>10</upperBound><normalization>linear(zone, 0, 9)</normalization>\
         <outputDataSemantics>Zone</outputDataSemantics><value>3</value></dimension></dimensions>"
            .to_owned(),
        "<time><logicalTime><dataType>HLAinteger64Time</dataType></logicalTime></time>".to_owned(),
        "<transportations><transportation><name>Fast</name><reliable>No</reliable>\
         <semantics>UDP</semantics></transportation></transportations>"
            .to_owned(),
        "<updateRates><updateRate><name>Hi</name><rate>20</rate></updateRate></updateRates>".to_owned(),
        data_types(&format!(
            "<basicDataRepresentations><basicData><name>Raw16</name><size>16</size>\
             <interpretation>bits</interpretation><endian>Big</endian><encoding>as is</encoding></basicData>\
             </basicDataRepresentations>\
             <simpleDataTypes><simpleData><name>Meters</name><representation>HLAfloat64BE</representation>\
             <units>m</units></simpleData></simpleDataTypes>\
             <referenceDataTypes><referenceDataType><name>VehicleRef</name>\
             <representation>HLAboolean</representation><referenceClass>HLAobjectRoot.Vehicle\
             </referenceClass><referencedAttribute>Speed</referencedAttribute></referenceDataType>\
             </referenceDataTypes>{}\
             <arrayDataTypes><arrayData><name>Bytes</name><dataType>HLAbyte</dataType>\
             <cardinality>[1..10]</cardinality><encoding>HLAvariableArray</encoding></arrayData></arrayDataTypes>\
             <fixedRecordDataTypes><fixedRecordData><name>Pair</name><encoding>HLAfixedRecord</encoding>\
             <field><name>A</name><dataType>HLAboolean</dataType><semantics>first</semantics></field>\
             </fixedRecordData></fixedRecordDataTypes>{}{}",
            enumerated("Color", Some("HLAinteger32BE"), &[("Red", &["1"]), ("Green", &["2"]), ("Blue", &["3"])])
                .replace("</enumeratedDataTypes>", "")
                + &enumerated("Size", Some("HLAinteger32BE"), &[("Small", &["1"]), ("Large", &["2"])])
                    .replace("<enumeratedDataTypes>", ""),
            variant(
                "Shade",
                Some(("C", "Color", "HLAextendableVariantRecord")),
                &[("Red", "Warm", "HLAboolean")]
            )
            .replace("</variantRecordDataTypes>", ""),
            variant("Fixed", Some(("C", "Color", "HLAvariantRecord")), &[("Red, Green", "Pick", "HLAboolean")])
                .replace("<variantRecordDataTypes>", ""),
        )),
    ]
    .concat();
    module("base.xml", &body)
}

fn base_fdd() -> Fdd {
    let mut fdd = Fdd::with_standard_mim();
    fdd.merge(&[base()]).unwrap_or_else(|error| panic!("the base module merges: {error}"));
    fdd
}

/// Merges the modules `(designator, body)` as one call into the base FDD and expects success.
fn accept(modules: &[(&str, &str)]) -> (Fdd, MergeReport) {
    let mut fdd = base_fdd();
    let modules: Vec<FomModule> = modules.iter().map(|(designator, body)| module(designator, body)).collect();
    let report = fdd.merge(&modules).unwrap_or_else(|error| panic!("{error}"));
    (fdd, report)
}

/// Merges the modules as one call into the base FDD and expects an InconsistentFOM rejection that blames
/// `blamed` and whose message contains every needle; the FDD must be unchanged.
fn reject(modules: &[(&str, &str)], blamed: &str, needles: &[&str]) {
    let mut fdd = base_fdd();
    let before = fdd.clone();
    let modules: Vec<FomModule> = modules.iter().map(|(designator, body)| module(designator, body)).collect();
    let error = fdd.merge(&modules).expect_err("the call must be rejected");
    assert_eq!(error.kind(), ExceptionKind::InconsistentFOM, "{error}");
    assert!(matches!(error, FomError::Inconsistent { .. }), "{error:?}");
    assert_eq!(error.designator(), blamed, "{error}");
    let message = error.to_string();
    for needle in needles {
        assert!(message.contains(needle), "'{needle}' not in: {message}");
    }
    assert_eq!(fdd, before, "a rejected call must not change the FDD");
}

/// Like [`reject`], for a defect of one module on its own: InvalidFOM.
fn reject_invalid(modules: &[(&str, &str)], blamed: &str, needles: &[&str]) {
    let mut fdd = base_fdd();
    let before = fdd.clone();
    let modules: Vec<FomModule> = modules.iter().map(|(designator, body)| module(designator, body)).collect();
    let error = fdd.merge(&modules).expect_err("the call must be rejected");
    assert_eq!(error.kind(), ExceptionKind::InvalidFOM, "{error}");
    assert!(matches!(error, FomError::Invalid { .. }), "{error:?}");
    assert_eq!(error.designator(), blamed, "{error}");
    let message = error.to_string();
    for needle in needles {
        assert!(message.contains(needle), "'{needle}' not in: {message}");
    }
    assert_eq!(fdd, before, "a rejected call must not change the FDD");
}

/// Asserts that two FDDs have the same tables, row by row and in the same order (no sorting); the lists
/// of loaded modules may differ.
fn assert_same_rows(left: &Fdd, right: &Fdd) {
    assert_eq!(left.object_classes(), right.object_classes());
    assert_eq!(left.attributes(), right.attributes());
    assert_eq!(left.interaction_classes(), right.interaction_classes());
    assert_eq!(left.parameters(), right.parameters());
    assert_eq!(left.dimensions(), right.dimensions());
    assert_eq!(left.transportations(), right.transportations());
    assert_eq!(left.update_rates(), right.update_rates());
    assert_eq!(left.switches(), right.switches());
    assert_eq!(left.time(), right.time());
    assert_eq!(left.data_types(), right.data_types());
}

/// Create Federation Execution with `create` (after the base module), then one Join per module of `joins`.
fn create_then_join(create: &[(&str, &str)], joins: &[(&str, &str)]) -> Fdd {
    let mut modules = vec![base()];
    modules.extend(create.iter().map(|(designator, body)| module(designator, body)));
    let (mut fdd, _) = Fdd::create(None, &modules).unwrap_or_else(|error| panic!("create: {error}"));
    for (designator, body) in joins {
        fdd.merge(&[module(designator, body)]).unwrap_or_else(|error| panic!("join {designator}: {error}"));
    }
    fdd
}

fn categories(report: &MergeReport, module: usize) -> Vec<(ChangeCategory, String)> {
    report.modules[module].changes.iter().map(|change| (change.category, change.item.clone())).collect()
}

fn attribute<'a>(fdd: &'a Fdd, class: &str, name: &str) -> &'a Attribute {
    let class = fdd.object_class_by_name(class).expect("class exists");
    fdd.attribute(fdd.attribute_by_name(class, name).expect("attribute exists")).expect("attribute row")
}

fn data_type<'a>(fdd: &'a Fdd, name: &str) -> &'a DataType {
    fdd.data_type(name).unwrap_or_else(|| panic!("data type {name}"))
}

// --- Table 56 "Object model identification" (4.1, C.1; clause 7, second rule) -------------------------

#[test]
fn identification_references_every_module_and_leaves_the_rest_blank() {
    let mut fdd = restaurant_fdd();
    fdd.merge(&[restaurant_extension()]).expect("the extension merges");
    // A module loaded a second time with the same content is not a second component.
    fdd.merge(&[restaurant_extension()]).expect("a repeated module merges");
    let xml = fdd.to_xml();
    let start = xml.find("<modelIdentification>").expect("identification table");
    let end = xml.find("</modelIdentification>").expect("end of identification table");
    let identification = &xml[start..end];
    let expected =
        ["HLAstandardMIM", "RestaurantFOMmodule-2025.xml", "RestaurantExtensionFOMmodule-2025.xml"];
    assert_eq!(identification.matches("<reference>").count(), expected.len(), "{identification}");
    assert_eq!(identification.matches("<type>Composed From</type>").count(), expected.len());
    let mut from = 0;
    for designator in expected {
        let item = format!("<identification>{designator}</identification>");
        let at = identification[from..].find(&item).unwrap_or_else(|| panic!("{item} in load order"));
        from += at + item.len();
    }
    for blank in ["<name>", "<type>FOM", "<version>", "<description>", "<modificationDate>"] {
        assert!(!identification.contains(blank), "'{blank}' must be left blank: {identification}");
    }
    // The document is still a readable module whose identification only holds the references.
    let parsed = parse_module("current.xml", xml.as_bytes()).expect("the written FDD parses");
    assert_eq!(parsed.identification(), &ModelIdentification::default());
}

// --- Table 56 "Object classes" (4.2, C.2 1)) ----------------------------------------------------------

#[test]
fn object_classes_are_united_and_regular_definitions_must_agree_on_sharing() {
    // Union of classes, attributes and dimensions; scaffolding and semantics are not taken into account.
    let other = objects(&format!(
        "<objectClass><name>Vehicle</name><sharing>PublishSubscribe</sharing>\
         <dimensions><dimension>HLAfederate</dimension></dimensions><semantics>Other words</semantics>{}\
         </objectClass>{}",
        attribute_with("Mass", ("dataType", "Meters")),
        object_class("Boat", "")
    ));
    let scaffold = objects(&object_scaffold("Vehicle", &object_class("Car", "")));
    let (fdd, report) = accept(&[("other.xml", &other), ("scaffold.xml", &scaffold)]);
    let vehicle = fdd.object_class(fdd.object_class_by_name("Vehicle").unwrap()).unwrap();
    assert_eq!(vehicle.sharing, Sharing::PublishSubscribe);
    assert_eq!(vehicle.semantics.as_deref(), Some("A vehicle"), "the first semantics stays");
    let names: Vec<&str> = vehicle.attributes.iter().map(|id| fdd.attribute_name(*id).unwrap()).collect();
    assert_eq!(names, ["HLAprivilegeToDeleteObject", "Speed", "Mass"]);
    let dimensions: Vec<&str> =
        vehicle.dimensions.iter().map(|id| fdd.dimension_name(*id).unwrap()).collect();
    assert_eq!(dimensions, ["HLAfederate", "Zone"]);
    assert!(fdd.object_class_by_name("Boat").is_some());
    assert!(fdd.object_class_by_name("Vehicle.Car").is_some());
    assert!(report.modules.iter().all(|module| module.contributed));

    // Two regular definitions with different sharing: against the current FDD and within one call.
    let subscribe = objects("<objectClass><name>Vehicle</name><sharing>Subscribe</sharing></objectClass>");
    reject(
        &[("late.xml", &subscribe)],
        "late.xml",
        &["objectClass HLAobjectRoot.Vehicle", "sharing", "'Subscribe'", "'PublishSubscribe'"],
    );
    let publish = objects("<objectClass><name>Boat</name><sharing>Publish</sharing></objectClass>");
    let neither = objects("<objectClass><name>Boat</name><sharing>Neither</sharing></objectClass>");
    reject(
        &[("one.xml", &publish), ("two.xml", &neither)],
        "two.xml",
        &["objectClass HLAobjectRoot.Boat", "'Neither'", "'Publish'"],
    );
    // The MIM root as well.
    let root =
        "<objects><objectClass><name>HLAobjectRoot</name><sharing>Publish</sharing></objectClass></objects>";
    reject(&[("late.xml", root)], "late.xml", &["objectClass HLAobjectRoot", "'Publish'", "'Neither'"]);
}

// --- Table 56 "Interaction classes" (4.3, C.2 2)) -----------------------------------------------------

#[test]
fn interaction_classes_must_agree_on_sharing_transportation_and_order() {
    let repeat = interactions(&format!(
        "<interactionClass><name>Honk</name><sharing>PublishSubscribe</sharing>\
         <dimensions><dimension>Zone</dimension></dimensions><transportation>HLAreliable</transportation>\
         <order>Receive</order><semantics>Other words</semantics>{}</interactionClass>",
        parameter("Pitch")
    ));
    let scaffold =
        interactions(&interaction_scaffold("Honk", &interaction_class("Beep", "Fast", "Receive", "")));
    let (fdd, report) = accept(&[("repeat.xml", &repeat), ("scaffold.xml", &scaffold)]);
    let honk = fdd.interaction_class(fdd.interaction_class_by_name("Honk").unwrap()).unwrap();
    assert_eq!(honk.semantics.as_deref(), Some("A honk"));
    let parameters: Vec<&str> = honk.parameters.iter().map(|id| fdd.parameter_name(*id).unwrap()).collect();
    assert_eq!(parameters, ["Volume", "Pitch"]);
    assert_eq!(honk.dimensions.len(), 1);
    assert_eq!(
        categories(&report, 0),
        [
            (ChangeCategory::ClassDimension, "HLAinteractionRoot.Honk: Zone".to_owned()),
            (ChangeCategory::Parameter, "HLAinteractionRoot.Honk.Pitch".to_owned())
        ]
    );
    assert!(fdd.interaction_class_by_name("Honk.Beep").is_some());

    let class = |sharing: &str, transportation: &str, order: &str| {
        interactions(&format!(
            "<interactionClass><name>Honk</name><sharing>{sharing}</sharing>\
             <transportation>{transportation}</transportation><order>{order}</order></interactionClass>"
        ))
    };
    reject(
        &[("late.xml", &class("Publish", "HLAreliable", "Receive"))],
        "late.xml",
        &["interactionClass HLAinteractionRoot.Honk", "sharing", "'Publish'", "'PublishSubscribe'"],
    );
    reject(
        &[("late.xml", &class("PublishSubscribe", "Fast", "Receive"))],
        "late.xml",
        &["transportation", "'Fast'", "'HLAreliable'"],
    );
    reject(
        &[("late.xml", &class("PublishSubscribe", "HLAreliable", "TimeStamp"))],
        "late.xml",
        &["order", "'TimeStamp'", "'Receive'"],
    );
    // Two full definitions of one call must agree as well.
    let early = interactions(
        "<interactionClass><name>Toot</name><sharing>Publish</sharing><transportation>HLAreliable</transportation>\
         <order>Receive</order></interactionClass>",
    );
    let full = interactions(&interaction_class("Toot", "HLAreliable", "Receive", ""));
    reject(
        &[("early.xml", &early), ("full.xml", &full)],
        "full.xml",
        &["interactionClass HLAinteractionRoot.Toot", "'PublishSubscribe'", "'Publish'"],
    );
    // A full definition without sharing leaves it to a later one (see also
    // an_omitted_sharing_is_completed_whatever_the_order).
    let bare = interactions(
        "<interactionClass><name>Toot</name><transportation>HLAreliable</transportation><order>Receive</order></interactionClass>",
    );
    let (fdd, _) = accept(&[("bare.xml", &bare), ("early.xml", &early)]);
    let toot = fdd.interaction_class(fdd.interaction_class_by_name("Toot").unwrap()).unwrap();
    assert_eq!(toot.sharing, Sharing::Publish);
}

// --- Table 56 "Attributes" (4.5, C.2) -----------------------------------------------------------------

#[test]
fn attributes_must_agree_on_transportation_and_order_only() {
    // The attribute table of the FDD keeps transportation and order (1516.1 4.1.4): every other column
    // may differ, the first definition stays (1516.2 Table 56 asks for more, finding 20).
    for (column, value) in [
        ("dataType", "Meters"),
        ("updateType", "Periodic"),
        ("updateCondition", "Never"),
        ("valueRequired", "true"),
        ("ownership", "DivestAcquire"),
        ("sharing", "Publish"),
        ("semantics", "Other words"),
    ] {
        let body = objects(&object_scaffold("Vehicle", &attribute_with("Speed", (column, value))));
        let (fdd, report) = accept(&[("late.xml", &body)]);
        assert!(report.modules[0].changes.is_empty(), "{column}");
        let speed = attribute(&fdd, "Vehicle", "Speed");
        assert_eq!(speed.data_type.as_deref(), Some("HLAboolean"));
        assert_eq!(speed.update_type, Some(UpdateType::Static));
        assert_eq!(speed.update_condition.as_deref(), Some("NA"));
        assert_eq!(speed.value_required, Some(false));
        assert_eq!(speed.ownership, Some(Ownership::NoTransfer));
        assert_eq!(speed.sharing, Some(Sharing::PublishSubscribe));
        assert_eq!(speed.semantics.as_deref(), Some("Speed of the vehicle"));
    }
    // The same for an attribute of the MIM, repeated by a module with another update type.
    let root = "<objects><objectClass><name>HLAobjectRoot</name><sharing>Neither</sharing>\
                <attribute><name>HLAprivilegeToDeleteObject</name><dataType>HLAtoken</dataType>\
                <updateType>NA</updateType><transportation>HLAreliable</transportation><order>TimeStamp</order>\
                </attribute></objectClass></objects>";
    let (fdd, report) = accept(&[("root.xml", root)]);
    assert!(report.modules[0].changes.is_empty());
    assert_eq!(
        attribute(&fdd, "HLAobjectRoot", "HLAprivilegeToDeleteObject").update_type,
        Some(UpdateType::Static)
    );

    for (column, value, current) in
        [("transportation", "Fast", "HLAreliable"), ("order", "TimeStamp", "Receive")]
    {
        let body = objects(&object_scaffold("Vehicle", &attribute_with("Speed", (column, value))));
        let (value, current) = (format!("'{value}'"), format!("'{current}'"));
        reject(
            &[("late.xml", &body)],
            "late.xml",
            &["attribute HLAobjectRoot.Vehicle.Speed", column, &value, &current],
        );
    }

    // A column the first definition left out is taken from a later one, in either order; it is not part
    // of the FDD, so it is not reported as a change.
    let first = objects(&object_class("Boat", &bare_attribute("Hull")));
    let second = objects(&object_scaffold("Boat", &attribute_with("Hull", ("dataType", "Meters"))));
    let (fdd, report) = accept(&[("first.xml", &first), ("second.xml", &second)]);
    let hull = attribute(&fdd, "Boat", "Hull");
    assert_eq!(hull.data_type.as_deref(), Some("Meters"));
    assert_eq!(hull.update_type, Some(UpdateType::Static));
    assert_eq!(hull.ownership, Some(Ownership::NoTransfer));
    assert!(report.modules[1].changes.is_empty());
    let (other, _) = accept(&[("second.xml", &second), ("first.xml", &first)]);
    assert_eq!(attribute(&other, "Boat", "Hull"), hull);
    // The completed data type must resolve like any other.
    let second = objects(&object_scaffold("Boat", &attribute_with("Hull", ("dataType", "Furlongs"))));
    reject(
        &[("first.xml", &first), ("second.xml", &second)],
        "second.xml",
        &["attribute HLAobjectRoot.Boat.Hull", "data type 'Furlongs'"],
    );
}
// --- Table 56 "Directed interactions" (4.4, C.2) ------------------------------------------------------

#[test]
fn directed_interactions_must_agree_on_publish_subscribe() {
    let directed = |sharing: &str| {
        objects(&object_scaffold(
            "Vehicle",
            &format!("<directedInteraction><name>Honk</name>{sharing}</directedInteraction>"),
        ))
    };
    let (fdd, report) =
        accept(&[("same.xml", &directed("<sharing>Publish</sharing>")), ("bare.xml", &directed(""))]);
    assert!(report.modules.iter().all(|module| module.changes.is_empty()));
    let vehicle = fdd.object_class_by_name("Vehicle").unwrap();
    let honk = fdd.interaction_class_by_name("Honk").unwrap();
    assert_eq!(fdd.directed_interaction(vehicle, honk).unwrap().sharing, Sharing::Publish);
    reject(
        &[("late.xml", &directed("<sharing>Subscribe</sharing>"))],
        "late.xml",
        &["directedInteraction HLAobjectRoot.Vehicle -> HLAinteractionRoot.Honk", "'Subscribe'", "'Publish'"],
    );
    // Union: a new directed interaction of the class is added.
    let new = objects(&object_scaffold(
        "Vehicle",
        "<directedInteraction><name>HLAinteractionRoot.HLAmanager</name><sharing>Subscribe</sharing></directedInteraction>",
    ));
    let (fdd, report) = accept(&[("new.xml", &new)]);
    assert!(report.modules[0].contributed);
    assert_eq!(fdd.directed_interactions_of(vehicle).len(), 2);
}

// --- Table 56 "Parameters" (4.6, C.2) -----------------------------------------------------------------

#[test]
fn parameters_keep_their_first_definition() {
    // The parameter table of the FDD has no column of its own (1516.1 4.1.4; transportation and order are
    // the class's): data type and semantics may differ, the first definition stays.
    let repeat = |data_type: &str, semantics: &str| {
        interactions(&interaction_scaffold(
            "Honk",
            &format!("<parameter><name>Volume</name>{data_type}{semantics}</parameter>"),
        ))
    };
    let (fdd, report) = accept(&[
        ("other.xml", &repeat("<dataType>Meters</dataType>", "<semantics>Loudness</semantics>")),
        ("bare.xml", &repeat("", "")),
    ]);
    assert!(report.modules.iter().all(|module| module.changes.is_empty()));
    let honk = fdd.interaction_class_by_name("Honk").unwrap();
    let volume = fdd.parameter(fdd.parameter_by_name(honk, "Volume").unwrap()).unwrap();
    assert_eq!(volume.data_type.as_deref(), Some("HLAinteger32BE"));
    assert_eq!(volume.semantics.as_deref(), Some("How loud"));
    // A parameter declared without a data type takes the one a later definition gives.
    let first = interactions(&interaction_class(
        "Toot",
        "HLAreliable",
        "Receive",
        "<parameter><name>Tone</name></parameter>",
    ));
    let second = interactions(&interaction_scaffold("Toot", &parameter("Tone")));
    let (fdd, _) = accept(&[("first.xml", &first), ("second.xml", &second)]);
    let toot = fdd.interaction_class_by_name("Toot").unwrap();
    assert_eq!(
        fdd.parameter(fdd.parameter_by_name(toot, "Tone").unwrap()).unwrap().data_type.as_deref(),
        Some("HLAboolean")
    );
    // Transportation and order of the class are compared (see the interaction class test).
    reject(
        &[("late.xml", &interactions(&interaction_class("Honk", "Fast", "Receive", &parameter("Volume"))))],
        "late.xml",
        &["interactionClass HLAinteractionRoot.Honk", "'Fast'"],
    );
}
// --- Table 56 "Dimensions" (4.7, C.4) -----------------------------------------------------------------

#[test]
fn dimensions_must_agree_on_every_column_but_the_descriptions() {
    let zone = |types: &str, bound: &str, value: &str, normalization: &str| {
        format!(
            "<dimensions><dimension><name>Zone</name><inputDataTypes>{types}</inputDataTypes>\
             <inputDataDescription>Other words</inputDataDescription>{bound}\
             <normalization>{normalization}</normalization><outputDataSemantics>NA</outputDataSemantics>{value}\
             </dimension></dimensions>"
        )
    };
    let both = "<dataType>Color</dataType><dataType>HLAinteger32BE</dataType>";
    let bound = "<upperBound>10</upperBound>";
    let linear = "linear(zone, 0, 9)";
    // Same set of data types in another order, the same default range written as `[3..4)`, the same
    // normalization with other white space, other descriptions.
    let (fdd, report) = accept(&[
        ("same.xml", &zone(both, bound, "<value>[3..4)</value>", "linear( zone,0,9 )")),
        ("none.xml", &zone("", bound, "<value>3</value>", linear)),
    ]);
    assert!(report.modules.iter().all(|module| module.changes.is_empty()));
    let row = fdd.dimension(fdd.dimension_by_name("Zone").unwrap()).unwrap();
    assert_eq!(row.input_data_types, ["HLAinteger32BE", "Color"]);
    assert_eq!(row.normalization.as_deref(), Some(linear));
    assert_eq!(row.input_data_description.as_deref(), Some("Zone number"));
    assert_eq!(row.value, Some(DimensionDefault::Value(3)));

    reject(
        &[("late.xml", &zone("<dataType>Color</dataType>", bound, "<value>3</value>", linear))],
        "late.xml",
        &["dimension Zone", "input data types", "[Color]", "[HLAinteger32BE, Color]"],
    );
    reject(
        &[("late.xml", &zone(both, bound, "<value>3</value>", "logarithmic(zone, 1, 9)"))],
        "late.xml",
        &["dimension Zone", "normalization", "'logarithmic(zone, 1, 9)'", "'linear(zone, 0, 9)'"],
    );
    reject(
        &[("late.xml", &zone(both, "<upperBound>11</upperBound>", "<value>3</value>", linear))],
        "late.xml",
        &["dimension Zone", "upperBound", "'11'", "'10'"],
    );
    reject(
        &[("late.xml", &zone(both, "", "<value>3</value>", linear))],
        "late.xml",
        &["dimension Zone", "upperBound is unspecified"],
    );
    reject(
        &[("late.xml", &zone(both, bound, "<value>[3..5)</value>", linear))],
        "late.xml",
        &["dimension Zone", "value when unspecified", "'[3..5)'", "'[3)'"],
    );
    reject(
        &[("late.xml", &zone(both, bound, "", linear))],
        "late.xml",
        &["dimension Zone", "value when unspecified is unspecified"],
    );

    // A dimension first given without data types or normalization is completed by a later definition;
    // that modifies the FDD.
    let depth = |types: &str, normalization: &str| {
        format!(
            "<dimensions><dimension><name>Depth</name><inputDataTypes>{types}</inputDataTypes>\
             <upperBound>5</upperBound>{normalization}<value>Excluded</value></dimension></dimensions>"
        )
    };
    let full = depth("<dataType>Meters</dataType>", "<normalization>linear(depth, 0, 4)</normalization>");
    let (fdd, report) = accept(&[("first.xml", &depth("", "")), ("second.xml", &full)]);
    let row = fdd.dimension(fdd.dimension_by_name("Depth").unwrap()).unwrap();
    assert_eq!(row.input_data_types, ["Meters"]);
    assert_eq!(row.normalization.as_deref(), Some("linear(depth, 0, 4)"));
    assert_eq!(categories(&report, 1), [(ChangeCategory::Dimension, "Depth (completed)".to_owned())]);
    assert!(report.modules[1].contributed);
    reject(
        &[("first.xml", &depth("", "")), ("second.xml", &depth("<dataType>Fathoms</dataType>", ""))],
        "second.xml",
        &["dimension Depth", "data type 'Fathoms'"],
    );
}
// --- Table 56 "Time representation" (4.8; clause 7, third rule) ---------------------------------------

#[test]
fn time_representation_keeps_the_first_rows() {
    // The time representation table is not part of the FDD of 1516.1 4.1.4: a module with another
    // table is accepted and the first row given stays (1516.2 Table 56 asks for identical tables).
    let time = |rows: &str| format!("<time>{rows}</time>");
    let interval = "<logicalTimeInterval><dataType>HLAinteger64Time</dataType></logicalTimeInterval>";
    let float = "<logicalTime><dataType>HLAfloat64Time</dataType></logicalTime>";
    let (fdd, report) = accept(&[("float.xml", &time(float)), ("interval.xml", &time(interval))]);
    assert!(report.modules[0].changes.is_empty());
    assert_eq!(
        categories(&report, 1),
        [(ChangeCategory::Time, "logicalTimeInterval HLAinteger64Time".to_owned())]
    );
    assert!(!report.modules[1].contributed, "the time table is not part of the FDD");
    assert_eq!(fdd.time().logical_time.as_deref(), Some("HLAinteger64Time"));
    assert_eq!(fdd.time().logical_time_interval.as_deref(), Some("HLAinteger64Time"));
    // A row that names an unknown data type is still an unresolved reference.
    reject(
        &[("late.xml", &time("<logicalTimeInterval><dataType>Ticks</dataType></logicalTimeInterval>"))],
        "late.xml",
        &["time/logicalTimeInterval", "data type 'Ticks'"],
    );
}
// --- Table 56 rows for tables outside the FDD: user supplied tags (4.9), synchronization points (4.10),
// --- notes (4.15), service usage (6.3) ----------------------------------------------------------------

/// Two modules whose `table` sections differ merge (1516.1 4.1.4.1 considers only the FDD), the FDD
/// document leaves the table out, and both module contents stay available verbatim (4.1.4.2).
fn table_outside_the_fdd(element: &str, first: &str, second: &str) {
    let first_body = objects(&object_class("Kite", "")) + first;
    let second_body = objects(&object_class("Kite", "")) + second;
    let (fdd, report) = accept(&[("first.xml", &first_body), ("second.xml", &second_body)]);
    assert!(report.modules[0].contributed, "the first module still adds its class");
    assert!(report.modules[1].changes.is_empty(), "the table adds nothing to the FDD");
    assert!(!fdd.to_xml().contains(&format!("<{element}>")), "{element} is not part of the FDD");
    for (designator, body) in [("first.xml", first), ("second.xml", second)] {
        let content =
            String::from_utf8(fdd.module(designator).expect("module kept").content.clone()).unwrap();
        assert!(content.contains(body), "{designator} is kept verbatim");
    }
}

#[test]
fn user_supplied_tags_are_not_combined_by_the_rti() {
    table_outside_the_fdd(
        "tags",
        "<tags><deleteRemoveTag><dataType>HLAASCIIstring</dataType></deleteRemoveTag></tags>",
        "<tags><deleteRemoveTag><dataType>HLAunicodeString</dataType></deleteRemoveTag></tags>",
    );
}

#[test]
fn synchronization_points_are_not_combined_by_the_rti() {
    table_outside_the_fdd(
        "synchronizations",
        "<synchronizations><synchronizationPoint><label>Ready</label><capability>Achieve</capability>\
         <semantics>One</semantics></synchronizationPoint></synchronizations>",
        "<synchronizations><synchronizationPoint><label>Ready</label><capability>Register</capability>\
         <semantics>Two</semantics></synchronizationPoint></synchronizations>",
    );
}

#[test]
fn notes_are_not_combined_by_the_rti() {
    table_outside_the_fdd(
        "notes",
        "<notes><note><label>N1</label><semantics>One</semantics></note></notes>",
        "<notes><note><label>N1</label><semantics>Two</semantics></note></notes>",
    );
}

#[test]
fn service_usage_tables_are_not_combined_by_the_rti() {
    table_outside_the_fdd(
        "serviceUtilization",
        "<serviceUtilization><connect section=\"4.2\" isCallback=\"false\" isUsed=\"true\"/></serviceUtilization>",
        "<serviceUtilization><connect section=\"4.2\" isCallback=\"false\" isUsed=\"false\"/></serviceUtilization>",
    );
}

// --- Table 56 "Transportation type" (4.11, C.6) and "Update Rate" (4.12, C.7) --------------------------

#[test]
fn transportation_types_and_update_rates_must_agree_on_their_value() {
    let tables = "<transportations><transportation><name>Fast</name><reliable>No</reliable>\
                  <semantics>Other words</semantics></transportation><transportation><name>Slow</name>\
                  <reliable>Yes</reliable></transportation></transportations>\
                  <updateRates><updateRate><name>Hi</name><rate>20.0</rate><semantics>Often</semantics>\
                  </updateRate><updateRate><name>Lo</name><rate>1</rate></updateRate></updateRates>";
    let (fdd, report) = accept(&[("late.xml", tables)]);
    assert_eq!(
        categories(&report, 0),
        [(ChangeCategory::Transportation, "Slow".to_owned()), (ChangeCategory::UpdateRate, "Lo".to_owned())]
    );
    assert_eq!(
        fdd.transportation(fdd.transportation_by_name("Fast").unwrap()).unwrap().semantics.as_deref(),
        Some("UDP")
    );
    assert_eq!(fdd.update_rate_value("Hi"), Some(20.0));
    reject(
        &[(
            "late.xml",
            "<transportations><transportation><name>Fast</name><reliable>Yes</reliable></transportation></transportations>",
        )],
        "late.xml",
        &["transportation Fast", "'Yes'", "'No'"],
    );
    reject(
        &[("late.xml", "<updateRates><updateRate><name>Hi</name><rate>21</rate></updateRate></updateRates>")],
        "late.xml",
        &["updateRate Hi", "'21'", "'20'"],
    );
}

// --- Table 56 "Switches" (4.13, C.8) ------------------------------------------------------------------

#[test]
fn switches_tables_may_be_partial_and_must_agree() {
    let mut fdd = Fdd::with_standard_mim();
    let one = module("one.xml", "<switches><autoProvide isEnabled=\"true\"/></switches>");
    let two = module(
        "two.xml",
        "<switches><autoProvide isEnabled=\"true\"/><serviceReporting isEnabled=\"true\"/></switches>",
    );
    let report = fdd.merge(&[one, two]).expect("partial tables combine");
    assert_eq!(categories(&report, 1), [(ChangeCategory::Switch, "serviceReporting".to_owned())]);
    assert!(fdd.switches().auto_provide && fdd.switches().service_reporting);
    assert!(!fdd.is_switch_specified(Switch::NonRegulatedGrant), "an unspecified switch has its default");
    reject(
        &[("late.xml", "<switches><objectClassRelevanceAdvisory isEnabled=\"true\"/></switches>")],
        "late.xml",
        &["switch objectClassRelevanceAdvisory", "'enabled'", "'disabled'"],
    );
}

// --- Table 56 "Data types" (4.14, C.3) ----------------------------------------------------------------

#[test]
fn data_types_must_agree_on_their_structural_columns() {
    // Prose (interpretation, encoding text, units, field semantics) and spacing are not differences.
    let same = data_types(
        "<basicDataRepresentations><basicData><name>Raw16</name><size>16</size><interpretation>other</interpretation>\
         <endian>Big</endian></basicData></basicDataRepresentations>\
         <simpleDataTypes><simpleData><name>Meters</name><representation>HLAfloat64BE</representation>\
         <units>meters</units><accuracy>1</accuracy></simpleData></simpleDataTypes>\
         <arrayDataTypes><arrayData><name>Bytes</name><dataType>HLAbyte</dataType>\
         <cardinality>[1 .. 10]</cardinality><encoding>HLAvariableArray</encoding></arrayData></arrayDataTypes>\
         <fixedRecordDataTypes><fixedRecordData><name>Pair</name><encoding>HLAfixedRecord</encoding>\
         <field><name>A</name><dataType>HLAboolean</dataType><semantics>other</semantics></field>\
         </fixedRecordData></fixedRecordDataTypes>",
    );
    let (fdd, report) = accept(&[("same.xml", &same)]);
    assert!(report.modules[0].changes.is_empty());
    match data_type(&fdd, "Meters") {
        DataType::Simple(meters) => {
            assert_eq!((meters.units.as_deref(), meters.accuracy.as_deref()), (Some("m"), Some("1")))
        }
        other => panic!("unexpected {other:?}"),
    }

    let cases = [
        (
            "<basicDataRepresentations><basicData><name>Raw16</name><size>8</size></basicData></basicDataRepresentations>",
            "size",
        ),
        (
            "<basicDataRepresentations><basicData><name>Raw16</name><endian>Little</endian></basicData></basicDataRepresentations>",
            "endian",
        ),
        (
            "<simpleDataTypes><simpleData><name>Meters</name><representation>HLAfloat32BE</representation></simpleData></simpleDataTypes>",
            "representation",
        ),
        (
            "<arrayDataTypes><arrayData><name>Bytes</name><dataType>HLAoctet</dataType></arrayData></arrayDataTypes>",
            "dataType",
        ),
        (
            "<arrayDataTypes><arrayData><name>Bytes</name><cardinality>10</cardinality></arrayData></arrayDataTypes>",
            "cardinality",
        ),
        (
            "<arrayDataTypes><arrayData><name>Bytes</name><encoding>HLAfixedArray</encoding></arrayData></arrayDataTypes>",
            "encoding",
        ),
        (
            "<fixedRecordDataTypes><fixedRecordData><name>Pair</name><field><name>B</name><dataType>HLAboolean</dataType></field></fixedRecordData></fixedRecordDataTypes>",
            "fields",
        ),
        (
            "<referenceDataTypes><referenceDataType><name>VehicleRef</name><representation>HLAboolean</representation><referenceClass>HLAobjectRoot.Vehicle</referenceClass><referencedAttribute>HLAprivilegeToDeleteObject</referencedAttribute></referenceDataType></referenceDataTypes>",
            "referencedAttribute",
        ),
        (
            "<simpleDataTypes><simpleData><name>Pair</name><representation>HLAfloat32BE</representation></simpleData></simpleDataTypes>",
            "fixed record data type",
        ),
    ];
    for (table, needle) in cases {
        let name = table.split("<name>").nth(1).and_then(|rest| rest.split('<').next()).unwrap();
        reject(&[("late.xml", &data_types(table))], "late.xml", &[&format!("dataType {name}"), needle]);
    }
}

#[test]
fn enumerated_types_unite_enumerators_and_values() {
    // New enumerators and new values of known enumerators are added; the representation may be omitted.
    let (fdd, report) = accept(&[
        ("more.xml", &data_types(&enumerated("Color", None, &[("Red", &["1", "11"]), ("Black", &["4"])]))),
        (
            "same.xml",
            &data_types(&enumerated(
                "Color",
                Some("HLAinteger32BE"),
                &[("Red", &["+11"]), ("Green", &["2"])],
            )),
        ),
    ]);
    match data_type(&fdd, "Color") {
        DataType::Enumerated(color) => {
            let enumerators: Vec<(&str, Vec<&str>)> = color
                .enumerators
                .iter()
                .map(|e| (e.name.as_str(), e.values.iter().map(String::as_str).collect()))
                .collect();
            assert_eq!(
                enumerators,
                [("Red", vec!["1", "11"]), ("Green", vec!["2"]), ("Blue", vec!["3"]), ("Black", vec!["4"])]
            );
        }
        other => panic!("unexpected {other:?}"),
    }
    assert_eq!(categories(&report, 0), [(ChangeCategory::DataType, "Color (extended)".to_owned())]);
    assert!(report.modules[1].changes.is_empty(), "the same value written differently is no addition");

    // A value may map to one enumerator only, whichever module brings it.
    reject(
        &[("late.xml", &data_types(&enumerated("Color", None, &[("Black", &["2"])])))],
        "late.xml",
        &["dataType Color", "'2'", "'Green'", "'Black'"],
    );
    reject(
        &[("late.xml", &data_types(&enumerated("Color", None, &[("Red", &["3"])])))],
        "late.xml",
        &["dataType Color", "'3'", "'Red'", "'Blue'"],
    );
    reject(
        &[
            ("one.xml", &data_types(&enumerated("Color", None, &[("Black", &["9"])]))),
            ("two.xml", &data_types(&enumerated("Color", None, &[("White", &["9"])]))),
        ],
        "two.xml",
        &["dataType Color", "'9'", "'Black'", "'White'"],
    );
    reject(
        &[("late.xml", &data_types(&enumerated("Color", Some("HLAinteger16BE"), &[])))],
        "late.xml",
        &["dataType Color", "representation", "'HLAinteger16BE'"],
    );
}

#[test]
fn extendable_variant_records_unite_named_alternatives() {
    let header = Some(("C", "Color", "HLAextendableVariantRecord"));
    // A new alternative, and a known one with more enumerators (written with other spacing and a range).
    let (fdd, report) = accept(&[
        ("blue.xml", &data_types(&variant("Shade", None, &[("Blue", "Cold", "Meters")]))),
        (
            "warm.xml",
            &data_types(&variant("Shade", header, &[("Red , [Green .. Green]", "Warm", "HLAboolean")])),
        ),
    ]);
    match data_type(&fdd, "Shade") {
        DataType::VariantRecord(shade) => {
            let alternatives: Vec<(Option<&str>, Option<&str>)> =
                shade.alternatives.iter().map(|a| (a.name.as_deref(), a.enumerator.as_deref())).collect();
            assert_eq!(
                alternatives,
                [(Some("Warm"), Some("Red, [Green..Green]")), (Some("Cold"), Some("Blue"))]
            );
        }
        other => panic!("unexpected {other:?}"),
    }
    assert_eq!(report.modules[1].changes.len(), 1);

    // The alternative type must agree; an enumerator selects one alternative only, alone or in a range.
    reject(
        &[("late.xml", &data_types(&variant("Shade", None, &[("Red", "Warm", "Meters")])))],
        "late.xml",
        &["dataType Shade", "alternative 'Warm'", "'Meters'", "'HLAboolean'"],
    );
    reject(
        &[("late.xml", &data_types(&variant("Shade", None, &[("Red", "Hot", "HLAboolean")])))],
        "late.xml",
        &["dataType Shade", "'Red'", "'Warm'", "'Hot'"],
    );
    reject(
        &[("late.xml", &data_types(&variant("Shade", None, &[("[Red..Green]", "Mixed", "HLAboolean")])))],
        "late.xml",
        &["dataType Shade", "'Red'", "'Warm'", "'Mixed'"],
    );
    reject(
        &[
            ("one.xml", &data_types(&variant("Shade", None, &[("Blue", "Cold", "Meters")]))),
            ("two.xml", &data_types(&variant("Shade", None, &[("[Green..Blue]", "Cool", "Meters")]))),
        ],
        "two.xml",
        &["dataType Shade", "'Cold'", "'Cool'"],
    );
    // HLAother is not allowed with the extendable encoding, and enumerators must exist.
    reject(
        &[("late.xml", &data_types(&variant("Shade", None, &[("HLAother", "Rest", "HLAboolean")])))],
        "late.xml",
        &["dataType Shade", "HLAother", "'Rest'"],
    );
    reject(
        &[("late.xml", &data_types(&variant("Shade", None, &[("Purple", "Odd", "HLAboolean")])))],
        "late.xml",
        &["dataType Shade", "'Purple'", "'Color'"],
    );
    let other_header = Some(("C", "Size", "HLAextendableVariantRecord"));
    reject(
        &[("late.xml", &data_types(&variant("Shade", other_header, &[])))],
        "late.xml",
        &["dataType Shade", "dataType", "'Size'", "'Color'"],
    );
    let renamed = Some(("D", "Color", "HLAextendableVariantRecord"));
    reject(
        &[("late.xml", &data_types(&variant("Shade", renamed, &[])))],
        "late.xml",
        &["dataType Shade", "discriminant", "'D'", "'C'"],
    );
}

#[test]
fn other_variant_records_must_repeat_the_same_alternatives() {
    let header = Some(("C", "Color", "HLAvariantRecord"));
    // The same set of enumerators written differently is the same alternative.
    let (_, report) = accept(&[(
        "same.xml",
        &data_types(&variant("Fixed", header, &[("Green,Red", "Pick", "HLAboolean")])),
    )]);
    assert!(report.modules[0].changes.is_empty());
    for alternatives in [
        &[("Red", "Pick", "HLAboolean")][..],
        &[("Red, Green, Blue", "Pick", "HLAboolean")][..],
        &[("Red, Green", "Pick", "HLAboolean"), ("Blue", "More", "HLAboolean")][..],
    ] {
        reject(
            &[("late.xml", &data_types(&variant("Fixed", header, alternatives)))],
            "late.xml",
            &["dataType Fixed", "'HLAvariantRecord'", "HLAextendableVariantRecord"],
        );
    }
    // HLAother is allowed with this encoding.
    let other = data_types(&variant(
        "Rest",
        header,
        &[("Red", "One", "HLAboolean"), ("HLAother", "Others", "HLAboolean")],
    ));
    let (fdd, _) = accept(&[("other.xml", &other)]);
    assert!(fdd.data_type("Rest").is_some());
}

#[test]
fn an_alternative_is_listed_once_per_definition() {
    for alternatives in [
        &[("Blue", "Cool", "HLAboolean"), ("Green", "Cool", "Meters")][..],
        &[("Blue", "Cool", "HLAboolean"), ("Green", "Cool", "HLAboolean")][..],
    ] {
        // A defect of the module on its own (the rule "Exceptions" of the crate docs).
        reject_invalid(
            &[("late.xml", &data_types(&variant("Shade", None, alternatives)))],
            "late.xml",
            &["dataType Shade", "'Cool'", "twice"],
        );
        let header = Some(("C", "Color", "HLAextendableVariantRecord"));
        reject_invalid(
            &[("late.xml", &data_types(&variant("Tint", header, alternatives)))],
            "late.xml",
            &["dataType Tint", "'Cool'", "twice"],
        );
    }
    let (fdd, _) = accept(&[(
        "late.xml",
        &data_types(&variant("Shade", None, &[("Blue", "Cool", "HLAboolean"), ("Green", "Fresh", "Meters")])),
    )]);
    match data_type(&fdd, "Shade") {
        DataType::VariantRecord(shade) => assert_eq!(shade.alternatives.len(), 3),
        other => panic!("unexpected {other:?}"),
    }
}

#[test]
fn ranges_follow_the_order_in_which_enumerators_were_united() {
    // 1516.2 does not say where united enumerators go: they come after the known ones, in the order of
    // the calls and of the modules of a call, and a range is read by position in that list.
    let black = data_types(&enumerated("Color", None, &[("Black", &["4"])]));
    let white = data_types(&enumerated("Color", None, &[("White", &["5"])]));
    let order = |fdd: &Fdd| -> Vec<String> {
        match data_type(fdd, "Color") {
            DataType::Enumerated(color) => color.enumerators.iter().map(|e| e.name.clone()).collect(),
            other => panic!("unexpected {other:?}"),
        }
    };
    let (forward, _) = accept(&[("black.xml", &black), ("white.xml", &white)]);
    let (backward, _) = accept(&[("white.xml", &white), ("black.xml", &black)]);
    assert_eq!(order(&forward), ["Red", "Green", "Blue", "Black", "White"]);
    assert_eq!(order(&backward), ["Red", "Green", "Blue", "White", "Black"]);
    // The same order always gives the same FDD.
    assert_eq!(accept(&[("black.xml", &black), ("white.xml", &white)]).0, forward);

    // So a range can take in an enumerator or not depending on that order.
    let shade = data_types(&variant(
        "Shade",
        None,
        &[("[Blue..White]", "Cool", "HLAboolean"), ("Black", "Dark", "HLAboolean")],
    ));
    reject(
        &[("black.xml", &black), ("white.xml", &white), ("shade.xml", &shade)],
        "shade.xml",
        &["dataType Shade", "'Black'", "'Cool'", "'Dark'"],
    );
    let (fdd, _) = accept(&[("white.xml", &white), ("black.xml", &black), ("shade.xml", &shade)]);
    assert_eq!(order(&fdd), ["Red", "Green", "Blue", "White", "Black"]);
    // The same holds over a Create and a Join.
    let mut fdd = Fdd::create(None, &[base(), module("white.xml", &white)]).expect("create").0;
    fdd.merge(&[module("black.xml", &black)]).expect("join");
    fdd.merge(&[module("shade.xml", &shade)]).expect("a range read in the order of the calls");
    assert_eq!(order(&fdd), ["Red", "Green", "Blue", "White", "Black"]);
}

/// The sharing of class `Toot` and of the directed interaction `Vehicle -> Toot`.
fn toot_sharing(fdd: &Fdd) -> (Sharing, Sharing) {
    let toot = fdd.interaction_class_by_name("Toot").expect("Toot");
    let vehicle = fdd.object_class_by_name("Vehicle").expect("Vehicle");
    (
        fdd.interaction_class(toot).unwrap().sharing,
        fdd.directed_interaction(vehicle, toot).expect("directed").sharing,
    )
}

#[test]
fn an_omitted_sharing_is_completed_whatever_the_order() {
    let toot = |sharing: &str, directed: &str| {
        interactions(&format!(
            "<interactionClass><name>Toot</name>{sharing}<transportation>HLAreliable</transportation>\
             <order>Receive</order></interactionClass>"
        )) + &objects(&object_scaffold(
            "Vehicle",
            &format!("<directedInteraction><name>Toot</name>{directed}</directedInteraction>"),
        ))
    };
    let bare = toot("", "");
    let given = toot("<sharing>Publish</sharing>", "<sharing>Subscribe</sharing>");

    // One call, both orders: the same classes, compared without any sorting.
    let (forward, _) = accept(&[("bare.xml", &bare), ("given.xml", &given)]);
    let (backward, _) = accept(&[("given.xml", &given), ("bare.xml", &bare)]);
    assert_eq!(toot_sharing(&forward), (Sharing::Publish, Sharing::Subscribe));
    assert_eq!(forward.interaction_classes(), backward.interaction_classes());
    assert_eq!(forward.object_classes(), backward.object_classes());

    // Create then Join, both orders. Completing the sharing modifies the class.
    for (create, join, completed) in [(&bare, &given, true), (&given, &bare, false)] {
        let (mut fdd, _) = Fdd::create(None, &[base(), module("create.xml", create)]).expect("create");
        let report = fdd.merge(&[module("join.xml", join)]).expect("join");
        assert_eq!(toot_sharing(&fdd), (Sharing::Publish, Sharing::Subscribe));
        assert_eq!(fdd.interaction_classes(), forward.interaction_classes());
        assert_eq!(fdd.object_classes(), forward.object_classes());
        let expected: Vec<(ChangeCategory, String)> = if completed {
            vec![
                (ChangeCategory::InteractionClass, "HLAinteractionRoot.Toot (completed)".to_owned()),
                (
                    ChangeCategory::DirectedInteraction,
                    "HLAobjectRoot.Vehicle -> HLAinteractionRoot.Toot (completed)".to_owned(),
                ),
            ]
        } else {
            Vec::new()
        };
        assert_eq!(categories(&report, 0), expected);
        assert_eq!(report.modules[0].contributed, completed);
        // Once given, the sharing is fixed.
        let other = toot("<sharing>Subscribe</sharing>", "<sharing>Publish</sharing>");
        let error = fdd.clone().merge(&[module("late.xml", &other)]).expect_err("another sharing");
        assert!(error.to_string().contains("interactionClass HLAinteractionRoot.Toot"), "{error}");
    }

    // Left unspecified by every module, it is written without sharing and read back the same way.
    let (fdd, _) = accept(&[("bare.xml", &bare)]);
    assert_eq!(toot_sharing(&fdd), (Sharing::Neither, Sharing::Neither));
    let written = parse_module("written.xml", fdd.to_xml().as_bytes()).expect("the written FDD parses");
    let class = written.interaction_root().unwrap().subclasses.iter().find(|c| c.name == "Toot").unwrap();
    assert_eq!(class.sharing, None);
    let vehicle = written.object_root().unwrap().subclasses.iter().find(|c| c.name == "Vehicle").unwrap();
    let directed = vehicle.directed_interactions.iter().find(|d| d.name.ends_with("Toot")).unwrap();
    assert_eq!(directed.sharing, None);
    let honk = vehicle.directed_interactions.iter().find(|d| d.name.ends_with("Honk")).unwrap();
    assert_eq!(honk.sharing, Some(Sharing::Publish));
    let mut again = fdd.clone();
    let report = again.merge(&[written]).expect("the written FDD merges into its source");
    assert!(report.modules[0].changes.is_empty(), "{:?}", report.modules[0].changes);
    let (completed, _) = accept(&[("bare.xml", &bare), ("given.xml", &given)]);
    assert_eq!(toot_sharing(&completed), (Sharing::Publish, Sharing::Subscribe));

    // What is still unspecified survives a snapshot of the FDD (save and restore), and a Join after the
    // restore completes it as it would have before.
    let bytes = postcard::to_allocvec(&fdd).expect("serialize");
    let mut restored: Fdd = postcard::from_bytes(&bytes).expect("deserialize");
    assert_eq!(restored, fdd);
    let report = restored.merge(&[module("given.xml", &given)]).expect("join after a restore");
    assert!(report.modules[0].contributed);
    assert_eq!(toot_sharing(&restored), (Sharing::Publish, Sharing::Subscribe));
}

/// Interaction class `Honk.Beep`.
fn honk_beep() -> String {
    interactions(&interaction_scaffold("Honk", &interaction_class("Beep", "HLAreliable", "Receive", "")))
}

/// Object class `Vehicle.Car` with a directed interaction named `name`.
fn car_directed(name: &str) -> String {
    objects(&object_scaffold(
        "Vehicle",
        &object_class(
            "Car",
            &format!(
                "<directedInteraction><name>{name}</name><sharing>Publish</sharing></directedInteraction>"
            ),
        ),
    ))
}

/// Reference data type `CarRef` naming the class `class` and its attribute `attribute`.
fn car_reference(class: &str, attribute: &str) -> String {
    data_types(&format!(
        "<referenceDataTypes><referenceDataType><name>CarRef</name><representation>HLAboolean</representation>\
         <referenceClass>{class}</referenceClass><referencedAttribute>{attribute}</referencedAttribute>\
         </referenceDataType></referenceDataTypes>"
    ))
}

/// The directed interactions `Vehicle.Car` declares, by full name, and the class `CarRef` designates.
fn car_names(fdd: &Fdd) -> (Vec<String>, Option<String>) {
    let car = fdd.object_class_by_name("Vehicle.Car").expect("Vehicle.Car");
    let directed = fdd
        .object_class(car)
        .expect("Car")
        .declared_directed_interactions
        .iter()
        .map(|d| fdd.interaction_class_name(d.interaction_class).unwrap_or_default().to_owned())
        .collect();
    let reference = match fdd.data_type("CarRef") {
        Some(DataType::Reference(reference)) => Some(reference.reference_class.clone()),
        _ => None,
    };
    (directed, reference)
}

#[test]
fn class_names_may_be_qualified_to_the_depth_that_identifies_them() {
    // 1516.2 4.4.2 and 4.5.2: a class name carries its superclasses as deep as needed to identify the class
    // in the module's table.
    let body = honk_beep() + &car_directed("Beep") + &car_reference("Car", "Speed");
    let (fdd, _) = accept(&[("late.xml", &body)]);
    let full =
        (vec!["HLAinteractionRoot.Honk.Beep".to_owned()], Some("HLAobjectRoot.Vehicle.Car".to_owned()));
    assert_eq!(car_names(&fdd), full);
    // The reference is kept, and written, under its full name.
    assert!(fdd.to_xml().contains("<referenceClass>HLAobjectRoot.Vehicle.Car</referenceClass>"));
    // Full names give the same FDD.
    let body =
        honk_beep() + &car_directed("HLAinteractionRoot.Honk.Beep") + &car_reference("Vehicle.Car", "Speed");
    let (other, _) = accept(&[("late.xml", &body)]);
    assert_same_rows(&other, &fdd);
    // The referenced attribute is checked in the class found that way (6.2.17): Car has Speed, not Hull.
    let body = honk_beep() + &car_directed("Beep") + &car_reference("Car", "Hull");
    reject(&[("late.xml", &body)], "late.xml", &["dataType CarRef", "'Hull'", "HLAobjectRoot.Vehicle.Car"]);

    // A module whose own table has several classes of that name is invalid on its own.
    let two = interactions(&format!(
        "{}{}",
        interaction_scaffold("Honk", &interaction_class("Beep", "HLAreliable", "Receive", "")),
        interaction_class(
            "Toot",
            "HLAreliable",
            "Receive",
            &interaction_class("Beep", "HLAreliable", "Receive", "")
        )
    ));
    reject_invalid(
        &[("late.xml", &(two + &car_directed("Beep")))],
        "late.xml",
        &[
            "objectClass HLAobjectRoot.Vehicle.Car",
            "'Beep'",
            "of the module",
            "HLAinteractionRoot.Honk.Beep",
            "HLAinteractionRoot.Toot.Beep",
        ],
    );

    // A name the module does not define is looked up in the FDD and the other modules of the call; a call
    // that gives it several classes is refused, blaming the module that writes it.
    let toot_beep = interactions(&interaction_class(
        "Toot",
        "HLAreliable",
        "Receive",
        &interaction_class("Beep", "HLAreliable", "Receive", ""),
    ));
    reject(
        &[("beep.xml", &honk_beep()), ("toot.xml", &toot_beep), ("late.xml", &car_directed("Beep"))],
        "late.xml",
        &[
            "objectClass HLAobjectRoot.Vehicle.Car",
            "'Beep'",
            "HLAinteractionRoot.Honk.Beep",
            "HLAinteractionRoot.Toot.Beep",
        ],
    );
    let boat = objects(&object_class("Boat", &object_class("Car", "")));
    let vehicle_car = objects(&object_scaffold("Vehicle", &object_class("Car", "")));
    reject(
        &[
            ("car.xml", &vehicle_car),
            ("boat.xml", &boat),
            ("late.xml", &car_reference("Car", "HLAobjectInstanceName")),
        ],
        "late.xml",
        &["dataType CarRef", "'Car'", "HLAobjectRoot.Boat.Car", "HLAobjectRoot.Vehicle.Car"],
    );
    // A suffix must be made of whole names.
    reject(&[("late.xml", &(honk_beep() + &car_directed("eep")))], "late.xml", &["'eep'", "does not name"]);
}

#[test]
fn a_name_resolved_in_its_module_does_not_depend_on_other_modules() {
    // Second review, scenario a: A resolves `Beep` in its own table, B adds a root class `Beep`.
    let a = honk_beep() + &car_directed("Beep");
    let b = interactions(&interaction_class("Beep", "HLAreliable", "Receive", ""));
    let expected = vec!["HLAinteractionRoot.Honk.Beep".to_owned()];
    let together = create_then_join(&[("a.xml", &a), ("b.xml", &b)], &[]);
    let joined = create_then_join(&[("a.xml", &a)], &[("b.xml", &b)]);
    assert_eq!(together, joined, "Create{{A, B}} and Create{{A}} then Join{{B}}");
    let reversed = create_then_join(&[("b.xml", &b), ("a.xml", &a)], &[]);
    let reversed_joined = create_then_join(&[("b.xml", &b)], &[("a.xml", &a)]);
    assert_eq!(reversed, reversed_joined, "Create{{B, A}} and Create{{B}} then Join{{A}}");
    for fdd in [&together, &reversed] {
        assert_eq!(car_names(fdd).0, expected);
        assert!(fdd.interaction_class_by_name("Beep").is_some());
    }
    for fdd in [together, reversed] {
        joining_again_changes_nothing(&fdd, &[("a.xml", &a), ("b.xml", &b)]);
    }
}

#[test]
fn a_reference_resolved_in_its_module_stays_resolved() {
    // Second review, scenario b: A names `Car` and `Beep`, which its own table defines; B adds Toot.Beep and
    // Boat.Car, which would make both names ambiguous in the FDD.
    let a = honk_beep() + &car_directed("Beep") + &car_reference("Car", "Speed");
    let b = interactions(&interaction_class(
        "Toot",
        "HLAreliable",
        "Receive",
        &interaction_class("Beep", "HLAreliable", "Receive", ""),
    )) + &objects(&object_class("Boat", &object_class("Car", "")));
    let full =
        (vec!["HLAinteractionRoot.Honk.Beep".to_owned()], Some("HLAobjectRoot.Vehicle.Car".to_owned()));
    let together = create_then_join(&[("a.xml", &a), ("b.xml", &b)], &[]);
    let joined = create_then_join(&[("a.xml", &a)], &[("b.xml", &b)]);
    assert_eq!(together, joined);
    let reversed = create_then_join(&[("b.xml", &b), ("a.xml", &a)], &[]);
    let reversed_joined = create_then_join(&[("b.xml", &b)], &[("a.xml", &a)]);
    assert_eq!(reversed, reversed_joined);
    for fdd in [together, reversed] {
        assert_eq!(car_names(&fdd), full);
        joining_again_changes_nothing(&fdd, &[("a.xml", &a), ("b.xml", &b)]);
    }
}

#[test]
fn a_name_resolved_against_the_fdd_is_fixed_once_resolved() {
    // C names `Beep` and `Car` without defining them: they are resolved against the FDD of its call.
    let c = objects(&object_scaffold(
        "Vehicle",
        &object_scaffold(
            "Car",
            "<directedInteraction><name>Beep</name><sharing>Publish</sharing></directedInteraction>",
        ),
    )) + &car_reference("Car", "Speed");
    let vehicle_car = objects(&object_scaffold("Vehicle", &object_class("Car", "")));
    let toot_beep = interactions(&interaction_class(
        "Toot",
        "HLAreliable",
        "Receive",
        &interaction_class("Beep", "HLAreliable", "Receive", ""),
    ));
    let boat = objects(&object_class("Boat", &object_class("Car", "")));
    let full =
        (vec!["HLAinteractionRoot.Honk.Beep".to_owned()], Some("HLAobjectRoot.Vehicle.Car".to_owned()));
    let mut fdd =
        create_then_join(&[("beep.xml", &honk_beep()), ("car.xml", &vehicle_car), ("c.xml", &c)], &[]);
    assert_eq!(car_names(&fdd), full);
    // Later modules that give the names more classes do not move what is resolved.
    fdd.merge(&[module("toot.xml", &toot_beep), module("boat.xml", &boat)]).expect("more classes");
    assert_eq!(car_names(&fdd), full);
    joining_again_changes_nothing(&fdd, &[("c.xml", &c)]);
    // A new module that writes those names without defining them no longer identifies a class.
    let again = c.replace("<sharing>Publish</sharing>", "<sharing>Publish</sharing><!-- again -->");
    let error = fdd.clone().merge(&[module("again.xml", &again)]).expect_err("ambiguous now");
    assert_eq!(error.kind(), ExceptionKind::InconsistentFOM, "{error}");
    assert_eq!(error.designator(), "again.xml");
    assert!(error.to_string().contains("HLAinteractionRoot.Toot.Beep"), "{error}");
}

/// Joining with modules of the same content (under the same or another designator) changes no row, and
/// the FDD written back (MOM `HLAcurrentFDD`) still merges into itself and into a fresh FDD.
fn joining_again_changes_nothing(fdd: &Fdd, modules: &[(&str, &str)]) {
    for (designator, body) in modules {
        let mut same = fdd.clone();
        let report = same.merge(&[module(designator, body)]).expect("the same module again");
        assert!(report.modules[0].changes.is_empty() && report.modules[0].already_loaded, "{report:?}");
        assert_eq!(&same, fdd, "{designator} again");
        let report = same.merge(&[module("copy.xml", body)]).expect("a copy under another name");
        assert!(report.modules[0].changes.is_empty() && !report.modules[0].contributed, "{report:?}");
        assert_same_rows(&same, fdd);
    }
    let written = parse_module("current.xml", fdd.to_xml().as_bytes()).expect("the written FDD parses");
    let report =
        fdd.clone().merge(std::slice::from_ref(&written)).expect("the written FDD merges into its source");
    assert!(report.modules[0].changes.is_empty(), "{:?}", report.modules[0].changes);
    let mut fresh = Fdd::with_standard_mim();
    fresh.merge(&[written]).expect("the written FDD merges into a fresh FDD");
    assert_eq!(car_names(&fresh), car_names(fdd));
}

#[test]
fn a_repeated_definition_must_name_existing_data_types() {
    // Kept or not, a data type a definition names must exist: in either order of the definitions.
    let first = objects(&object_class("Boat", &attribute_with("Hull", ("dataType", "HLAboolean"))));
    let second = objects(&object_scaffold("Boat", &attribute_with("Hull", ("dataType", "Furlongs"))));
    for modules in
        [[("first.xml", &first), ("second.xml", &second)], [("second.xml", &second), ("first.xml", &first)]]
    {
        let modules: Vec<(&str, &str)> = modules.iter().map(|(d, b)| (*d, b.as_str())).collect();
        reject(&modules, "second.xml", &["attribute HLAobjectRoot.Boat.Hull", "data type 'Furlongs'"]);
    }
    let first = interactions(&interaction_class("Toot", "HLAreliable", "Receive", &parameter("Tone")));
    let second = interactions(&interaction_scaffold(
        "Toot",
        "<parameter><name>Tone</name><dataType>Ticks</dataType></parameter>",
    ));
    for modules in
        [[("first.xml", &first), ("second.xml", &second)], [("second.xml", &second), ("first.xml", &first)]]
    {
        let modules: Vec<(&str, &str)> = modules.iter().map(|(d, b)| (*d, b.as_str())).collect();
        reject(&modules, "second.xml", &["parameter HLAinteractionRoot.Toot.Tone", "data type 'Ticks'"]);
    }
    // The base module gives logicalTime first; a second table that names an unknown type is refused, and
    // so is the first of a call when it is the unknown one.
    let known = "<time><logicalTime><dataType>HLAinteger64Time</dataType></logicalTime></time>";
    let unknown = "<time><logicalTime><dataType>Ticks</dataType></logicalTime></time>";
    reject(
        &[("known.xml", known), ("second.xml", unknown)],
        "second.xml",
        &["time/logicalTime", "data type 'Ticks'"],
    );
    reject(
        &[("second.xml", unknown), ("known.xml", known)],
        "second.xml",
        &["time/logicalTime", "data type 'Ticks'"],
    );
}

#[test]
fn a_reference_checks_the_kept_data_type_of_its_attribute() {
    // The attribute keeps the data type of its first definition (only transportation and order are
    // compared, 1516.1 4.1.4), and 6.2.17 is checked against that one: which of two definitions comes first
    // decides whether the reference is accepted.
    let unicode =
        objects(&object_scaffold("Vehicle", &attribute_with("Id", ("dataType", "HLAunicodeString"))));
    let integer = objects(&object_scaffold("Vehicle", &attribute_with("Id", ("dataType", "HLAinteger32BE"))));
    let reference = data_types(
        "<referenceDataTypes><referenceDataType><name>IdRef</name><representation>HLAinteger32BE</representation>\
         <referenceClass>HLAobjectRoot.Vehicle</referenceClass><referencedAttribute>Id</referencedAttribute>\
         </referenceDataType></referenceDataTypes>",
    );
    reject(
        &[("unicode.xml", &unicode), ("integer.xml", &integer), ("reference.xml", &reference)],
        "reference.xml",
        &["dataType IdRef", "'Id'", "'HLAunicodeString'", "'HLAinteger32BE'"],
    );
    let (fdd, _) =
        accept(&[("integer.xml", &integer), ("unicode.xml", &unicode), ("reference.xml", &reference)]);
    assert_eq!(attribute(&fdd, "Vehicle", "Id").data_type.as_deref(), Some("HLAinteger32BE"));
    // The same over a Create and a Join.
    let fdd = create_then_join(
        &[("integer.xml", &integer)],
        &[("unicode.xml", &unicode), ("reference.xml", &reference)],
    );
    assert!(fdd.data_type("IdRef").is_some());
    let mut fdd = create_then_join(&[("unicode.xml", &unicode)], &[("integer.xml", &integer)]);
    let error =
        fdd.merge(&[module("reference.xml", &reference)]).expect_err("the kept type is HLAunicodeString");
    assert_eq!(error.kind(), ExceptionKind::InconsistentFOM, "{error}");
}
// --- Clause 7, fifth rule (MIM) -----------------------------------------------------------------------

#[test]
fn a_user_mim_must_contain_the_fdd_of_the_standard_mim() {
    let standard = String::from_utf8(STANDARD_MIM_XML.to_vec()).unwrap();
    // An extended MIM is accepted.
    let extended = standard.replace(
        "<name>HLAmanager</name>",
        "<name>HLAmanager</name><dimensions><dimension>HLAfederate</dimension></dimensions>",
    );
    assert_ne!(extended, standard);
    let fdd = Fdd::with_mim(parse_module("mine.xml", extended.as_bytes()).unwrap()).expect("an extended MIM");
    assert_eq!(fdd.mim_designator(), "mine.xml");
    // A column outside the FDD may differ: the user MIM's value stays.
    let ownership =
        standard.replacen("<ownership>DivestAcquire</ownership>", "<ownership>NoTransfer</ownership>", 1);
    let fdd =
        Fdd::with_mim(parse_module("mine.xml", ownership.as_bytes()).unwrap()).expect("other ownership");
    assert_eq!(
        attribute(&fdd, "HLAobjectRoot", "HLAprivilegeToDeleteObject").ownership,
        Some(Ownership::NoTransfer)
    );
    // A column of the FDD may not.
    let order = standard.replacen("<order>TimeStamp</order>", "<order>Receive</order>", 1);
    let error =
        Fdd::with_mim(parse_module("mine.xml", order.as_bytes()).unwrap()).expect_err("a changed MIM");
    assert_eq!(error.kind(), ExceptionKind::InvalidMIM, "{error}");
    let message = error.to_string();
    assert!(
        message.contains("HLAobjectRoot.HLAprivilegeToDeleteObject") && message.contains("order"),
        "{message}"
    );
}
// --- Clause 7, last paragraph; Annex C introduction ---------------------------------------------------

#[test]
fn the_union_does_not_depend_on_the_order_of_the_modules() {
    // Modules that complete each other, merged in both orders: the same rows in the same order, compared
    // without sorting (only the list of loaded modules differs).
    let enumerators = data_types(&enumerated("Color", None, &[("Red", &["7"]), ("Black", &["4"])]));
    let alternatives = data_types(&variant(
        "Shade",
        None,
        &[("Black", "Dark", "HLAboolean"), ("Red", "Warm", "HLAboolean")],
    ));
    let classes = objects(&object_scaffold(
        "Vehicle",
        &format!("{}{}", bare_attribute("Speed"), object_class("Car", "")),
    ));
    let modules = [
        ("enumerators.xml", enumerators.as_str()),
        ("alternatives.xml", alternatives.as_str()),
        ("classes.xml", classes.as_str()),
    ];
    let (forward, _) = accept(&modules);
    let mut reversed = modules;
    reversed.reverse();
    let (backward, _) = accept(&reversed);
    assert_same_rows(&forward, &backward);
    match data_type(&forward, "Shade") {
        DataType::VariantRecord(shade) => {
            let names: Vec<Option<&str>> = shade.alternatives.iter().map(|a| a.name.as_deref()).collect();
            assert_eq!(names, [Some("Warm"), Some("Dark")]);
        }
        other => panic!("unexpected {other:?}"),
    }
}
#[test]
fn a_combination_that_breaks_a_rule_adds_nothing_at_all() {
    // The first module alone is fine; the second contradicts it: the whole call fails and the FDD keeps
    // neither (1516.1 4.1.4.1; a non-compliant result, 1516.2 clause 7).
    let good = objects(&object_class("Boat", &bare_attribute("Hull")))
        + &data_types(&enumerated("Color", None, &[("Black", &["4"])]));
    let bad = objects(&object_scaffold("Boat", &attribute_with("Hull", ("order", "TimeStamp"))));
    reject(
        &[("good.xml", &good), ("bad.xml", &bad)],
        "bad.xml",
        &["attribute HLAobjectRoot.Boat.Hull", "order"],
    );
    let (fdd, _) = accept(&[("good.xml", &good)]);
    assert!(fdd.object_class_by_name("Boat").is_some());
}

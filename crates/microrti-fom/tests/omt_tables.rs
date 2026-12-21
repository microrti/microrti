//! The OMT tables of IEEE 1516.2-2025 one by one: the naming rules of 3.3.1, the columns and values of
//! clause 4 and the conformance checks of 6.2, with the exception of IEEE 1516.1-2025 (4.5.5, 4.11.5)
//! that each defect gives. A defect a module has on its own is InvalidFOM; a defect that only shows with
//! the other modules of the call or the current FDD is InconsistentFOM.

use crate::common;

use common::*;
use microrti_core::ExceptionKind;
use microrti_fom::*;

/// Parses `body` as module `bad.xml` and expects InvalidFOM with a message that contains all `needles`.
fn invalid(body: &str, needles: &[&str]) -> FomError {
    let error = parse_module("bad.xml", doc(body).as_bytes()).expect_err("the module must be invalid");
    assert_eq!(error.kind(), ExceptionKind::InvalidFOM, "{error}");
    assert!(matches!(error, FomError::Invalid { role: ModuleRole::Fom, .. }), "{error:?}");
    let message = error.to_string();
    assert!(message.contains("bad.xml"), "{message}");
    for needle in needles {
        assert!(message.contains(needle), "'{needle}' not in: {message}");
    }
    error
}

/// Parses `body` (it must be a valid module), merges it on the standard MIM and expects InconsistentFOM
/// with a message that contains all `needles`; the FDD stays unchanged.
fn inconsistent(body: &str, needles: &[&str]) -> FomError {
    let mut fdd = Fdd::with_standard_mim();
    let before = fdd.clone();
    let error = fdd.merge(&[module("late.xml", body)]).expect_err("the module must be inconsistent");
    assert_eq!(error.kind(), ExceptionKind::InconsistentFOM, "{error}");
    assert_eq!(error.designator(), "late.xml");
    let message = error.to_string();
    for needle in needles {
        assert!(message.contains(needle), "'{needle}' not in: {message}");
    }
    assert_eq!(fdd, before, "a rejected merge must not change the FDD");
    error
}

/// Parses `body` and merges it on the standard MIM; panics when either fails.
fn accepted(body: &str) -> Fdd {
    let mut fdd = Fdd::with_standard_mim();
    fdd.merge(&[module("good.xml", body)]).unwrap_or_else(|error| panic!("{error}"));
    fdd
}

fn data_types(tables: &str) -> String {
    format!("<dataTypes>{tables}</dataTypes>")
}

fn simple(name: &str, representation: &str) -> String {
    data_types(&format!(
        "<simpleDataTypes><simpleData><name>{name}</name><representation>{representation}</representation>\
         </simpleData></simpleDataTypes>"
    ))
}

fn enumerated(name: &str, representation: &str, enumerators: &[(&str, &str)]) -> String {
    let enumerators: String = enumerators
        .iter()
        .map(|(name, values)| {
            let values: String = values.split(',').map(|v| format!("<value>{}</value>", v.trim())).collect();
            format!("<enumerator><name>{name}</name>{values}</enumerator>")
        })
        .collect();
    let representation = if representation.is_empty() {
        String::new()
    } else {
        format!("<representation>{representation}</representation>")
    };
    format!("<enumeratedData><name>{name}</name>{representation}{enumerators}</enumeratedData>")
}

fn array(name: &str, element: &str, cardinality: &str) -> String {
    data_types(&format!(
        "<arrayDataTypes><arrayData><name>{name}</name><dataType>{element}</dataType>\
         <cardinality>{cardinality}</cardinality><encoding>HLAvariableArray</encoding></arrayData></arrayDataTypes>"
    ))
}

/// A variant record; alternatives are (enumerator set, alternative name).
fn variant(name: &str, discriminant_type: &str, encoding: &str, alternatives: &[(&str, &str)]) -> String {
    let alternatives: String = alternatives
        .iter()
        .map(|(set, alternative)| {
            format!(
                "<alternative><enumerator>{set}</enumerator><name>{alternative}</name>\
                 <dataType>HLAboolean</dataType></alternative>"
            )
        })
        .collect();
    let encoding =
        if encoding.is_empty() { String::new() } else { format!("<encoding>{encoding}</encoding>") };
    format!(
        "<variantRecordData><name>{name}</name><discriminant>D</discriminant><dataType>{discriminant_type}</dataType>\
         {alternatives}{encoding}</variantRecordData>"
    )
}

/// The enumerated type `Level` (Low = 1, Mid = 2, High = 3, Top = 4) and the variant records given.
fn level_and(variants: &str) -> String {
    data_types(&format!(
        "<enumeratedDataTypes>{}</enumeratedDataTypes><variantRecordDataTypes>{variants}</variantRecordDataTypes>",
        enumerated("Level", "HLAinteger32BE", &[("Low", "1"), ("Mid", "2"), ("High", "3"), ("Top", "4")])
    ))
}

fn reference(name: &str, representation: &str, class: &str, attribute: &str) -> String {
    data_types(&format!(
        "<referenceDataTypes><referenceDataType><name>{name}</name><representation>{representation}</representation>\
         <referenceClass>{class}</referenceClass><referencedAttribute>{attribute}</referencedAttribute>\
         </referenceDataType></referenceDataTypes>"
    ))
}

fn attribute_of_type(name: &str, data_type: &str) -> String {
    format!(
        "<attribute><name>{name}</name><dataType>{data_type}</dataType><transportation>HLAreliable</transportation>\
         <order>Receive</order></attribute>"
    )
}

// --- 3.3.1 names -------------------------------------------------------------------------------------

#[test]
fn names_follow_the_xml_and_hla_naming_conventions() {
    // Accepted: letters, digits after the first character, hyphens, underscores, any script.
    let fdd = accepted(&format!(
        "{}{}",
        objects(&object_class("_Car-2", &attribute("Speed_kmh", "HLAreliable", "Receive"))),
        data_types(&format!(
            "<enumeratedDataTypes>{}</enumeratedDataTypes>",
            enumerated("Größe", "HLAinteger32BE", &[("NA", "0"), ("Big", "1")])
        )),
    ));
    let car = fdd.object_class_by_name("_Car-2").expect("the class is in the FDD");
    assert!(fdd.attribute_by_name(car, "Speed_kmh").is_some());
    // "NA" is tolerated as an enumerator: the official Restaurant FOM module has one.
    match fdd.data_type("Größe") {
        Some(DataType::Enumerated(e)) => assert_eq!(e.enumerators[0].name, "NA"),
        other => panic!("unexpected {other:?}"),
    }

    // Refused, one per kind of name and per rule: first character, period, colon, white space, other
    // characters, reserved "NA".
    invalid(&objects(&object_class("9Lives", "")), &["objectClass", "'9Lives'", "3.3.1"]);
    invalid(
        &objects(&object_class("A", &attribute("Speed:kmh", "HLAreliable", "Receive"))),
        &["'Speed:kmh'", "3.3.1 b"],
    );
    invalid(
        &interactions(&interaction_class("I", "HLAreliable", "Receive", &parameter("-p"))),
        &["'-p'", "3.3.1"],
    );
    invalid(&simple("My Type", "HLAinteger32BE"), &["'My Type'", "white space"]);
    invalid(&simple("NA", "HLAinteger32BE"), &["simpleData", "'NA'", "3.3.1 e"]);
    invalid(&format!("<dimensions>{}</dimensions>", dimension("na", "10", "Excluded")), &["'na'", "3.3.1 e"]);
    invalid(
        "<transportations><transportation><name>Fast.Lane</name><reliable>No</reliable></transportation>\
         </transportations>",
        &["'Fast.Lane'", "3.3.1 a"],
    );
    invalid(
        "<updateRates><updateRate><name>Na</name><rate>1</rate></updateRate></updateRates>",
        &["'Na'", "3.3.1 e"],
    );
    invalid(
        &data_types(
            "<basicDataRepresentations><basicData><name>B/1</name><size>8</size><endian>Big</endian></basicData>\
             </basicDataRepresentations>",
        ),
        &["'B/1'", "3.3.1"],
    );
    invalid(
        &data_types(&format!(
            "<enumeratedDataTypes>{}</enumeratedDataTypes>",
            enumerated("E", "HLAinteger32BE", &[("E.1", "1")])
        )),
        &["'E.1'", "3.3.1 a"],
    );
    invalid(
        &data_types(
            "<fixedRecordDataTypes><fixedRecordData><name>R</name><field><name>f.g</name><dataType>HLAboolean</dataType>\
             </field><encoding>HLAfixedRecord</encoding></fixedRecordData></fixedRecordDataTypes>",
        ),
        &["'f.g'", "3.3.1 a"],
    );
    invalid(
        &data_types(
            "<enumeratedDataTypes><enumeratedData><name>K</name><representation>HLAinteger32BE</representation>\
             <enumerator><name>A</name><value>0</value></enumerator></enumeratedData></enumeratedDataTypes>\
             <variantRecordDataTypes><variantRecordData><name>V</name><discriminant>1d</discriminant>\
             <dataType>K</dataType><encoding>HLAvariantRecord</encoding></variantRecordData></variantRecordDataTypes>",
        ),
        &["'1d'", "3.3.1"],
    );
    invalid(&level_and(&variant("V", "Level", "HLAvariantRecord", &[("Low", "a#b")])), &["'a#b'", "3.3.1"]);
}

/// 3.3.1 c reserves the names that begin with "hla", in any case, for the standard. Neither the reader
/// nor the merge checks it: only the current FDD tells a standard name repeated by a module from a new
/// one, and a module may carry copies of standard constructs of another edition that the MIM of 2025 does
/// not have. A module that defines such names is accepted.
#[test]
fn names_beginning_with_hla_are_not_refused() {
    let fdd = accepted(&format!(
        "{}{}",
        objects(&object_class("HLAvehicle", &attribute("hlaSpeed", "HLAreliable", "Receive"))),
        simple("HlaMeters", "HLAfloat64BE"),
    ));
    let vehicle = fdd.object_class_by_name("HLAvehicle").expect("the class is in the FDD");
    assert!(fdd.attribute_by_name(vehicle, "hlaSpeed").is_some());
    assert!(
        matches!(fdd.data_type("HlaMeters"), Some(DataType::Simple(_))),
        "{:?}",
        fdd.data_type("HlaMeters")
    );
}

// --- 4.2, 4.3 class structure tables (6.2.2, 6.2.3) --------------------------------------------------

#[test]
fn class_structure_tables_take_the_four_publish_subscribe_values() {
    for sharing in ["Publish", "Subscribe", "PublishSubscribe", "Neither"] {
        let body = format!(
            "{}{}",
            objects(&format!("<objectClass><name>O</name><sharing>{sharing}</sharing></objectClass>")),
            interactions(&format!(
                "<interactionClass><name>I</name><sharing>{sharing}</sharing><transportation>HLAreliable\
                 </transportation><order>Receive</order></interactionClass>"
            )),
        );
        let fdd = accepted(&body);
        let class = fdd.object_class_by_name("O").unwrap();
        assert_eq!(fdd.object_class(class).unwrap().sharing.name(), sharing);
    }
    // The tabular abbreviations are not the XML spelling.
    invalid(
        &objects("<objectClass><name>O</name><sharing>PS</sharing></objectClass>"),
        &["'sharing'", "'PS'"],
    );
}

#[test]
fn a_regular_interaction_class_has_transportation_and_order() {
    // With sharing the description is regular (clause 3); 4.6.2 gives every interaction class its
    // transportation and order.
    invalid(
        &interactions("<interactionClass><name>I</name><sharing>Publish</sharing></interactionClass>"),
        &["interactionClass HLAinteractionRoot.I", "'sharing'", "4.6.2"],
    );
    // Name only: scaffolding, which another module must define.
    inconsistent(
        &interactions(&interaction_scaffold("I", "")),
        &["interactionClass HLAinteractionRoot.I", "no full definition"],
    );
    // Transportation and order without sharing: tolerated (sharing optional in the 2010 schema), Neither.
    let fdd = accepted(&interactions(
        "<interactionClass><name>I</name><transportation>HLAbestEffort</transportation><order>TimeStamp</order>\
         </interactionClass>",
    ));
    let class = fdd.interaction_class_by_name("I").unwrap();
    let class = fdd.interaction_class(class).unwrap();
    assert_eq!(class.sharing, Sharing::Neither);
    assert_eq!(class.order, OrderType::TimeStamp);
    assert_eq!(fdd.transportation_name(class.transportation), Some("HLAbestEffort"));
}

// --- 4.4 directed interaction table (6.2.4) ----------------------------------------------------------

#[test]
fn directed_interactions_name_an_interaction_class_and_take_publish_subscribe_values() {
    let body = format!(
        "{}{}",
        interactions(&interaction_class("Order", "HLAreliable", "Receive", "")),
        objects(&object_class(
            "Waiter",
            "<directedInteraction><name>HLAinteractionRoot.Order</name><sharing>Subscribe</sharing>\
             </directedInteraction>",
        )),
    );
    let fdd = accepted(&body);
    let waiter = fdd.object_class_by_name("Waiter").unwrap();
    let order = fdd.interaction_class_by_name("Order").unwrap();
    let declared = &fdd.object_class(waiter).unwrap().declared_directed_interactions;
    assert_eq!(declared.len(), 1);
    assert_eq!((declared[0].interaction_class, declared[0].sharing), (order, Sharing::Subscribe));

    invalid(
        &objects(&object_class(
            "Waiter",
            "<directedInteraction><name>HLAinteractionRoot.Order</name><sharing>S</sharing></directedInteraction>",
        )),
        &["directedInteraction", "'S'"],
    );
    inconsistent(
        &objects(&object_class(
            "Waiter",
            "<directedInteraction><name>HLAinteractionRoot.Nothing</name></directedInteraction>",
        )),
        &["'HLAinteractionRoot.Nothing'"],
    );
}

// --- 4.5, 4.6 attribute and parameter tables (6.2.5, 6.2.6) ------------------------------------------

#[test]
fn attributes_and_parameters_may_use_a_basic_representation_or_no_data_type() {
    // 4.5.2 and 4.6.2 name the data type tables other than the basic one; tolerated (6.2.5(3) and
    // 6.2.6(3) only ask for a name of "the data type table"), and "NA" is a data type of its own.
    let body = format!(
        "{}{}",
        objects(&object_class(
            "Probe",
            &format!("{}{}", attribute_of_type("Raw", "HLAfloat64BE"), attribute_of_type("Token", "NA")),
        )),
        interactions(&interaction_class(
            "Ping",
            "HLAreliable",
            "Receive",
            "<parameter><name>Count</name><dataType>HLAinteger32BE</dataType></parameter>",
        )),
    );
    let fdd = accepted(&body);
    let probe = fdd.object_class_by_name("Probe").unwrap();
    let raw = fdd.attribute_by_name(probe, "Raw").unwrap();
    assert_eq!(fdd.attribute(raw).unwrap().data_type.as_deref(), Some("HLAfloat64BE"));
    let ping = fdd.interaction_class_by_name("Ping").unwrap();
    let count = fdd.parameter_by_name(ping, "Count").unwrap();
    assert_eq!(fdd.parameter(count).unwrap().data_type.as_deref(), Some("HLAinteger32BE"));
    // A data type that no table defines is refused.
    inconsistent(&objects(&object_class("Probe", &attribute_of_type("Raw", "Float64"))), &["'Float64'"]);
}

// --- 4.7 dimension table (6.2.7) ---------------------------------------------------------------------

#[test]
fn the_value_when_unspecified_lies_within_the_upper_bound() {
    for value in ["[0..10)", "[9..10)", "9", "[9)", "Excluded"] {
        let fdd = accepted(&format!("<dimensions>{}</dimensions>", dimension("D", "10", value)));
        assert!(fdd.dimension_by_name("D").is_some(), "{value}");
    }
    for value in ["[0..11)", "10", "[10)", "[5..12)"] {
        invalid(
            &format!("<dimensions>{}</dimensions>", dimension("D", "10", value)),
            &["dimension D", "4.7.2"],
        );
    }
    // Without an upper bound there is nothing to compare (tolerated: Annex D allows incomplete documents).
    let fdd =
        accepted("<dimensions><dimension><name>D</name><value>[0..1000)</value></dimension></dimensions>");
    let id = fdd.dimension_by_name("D").unwrap();
    assert_eq!(fdd.dimension(id).unwrap().upper_bound, None);
}

// --- 4.8 time representation table (6.2.8) ----------------------------------------------------------

#[test]
fn logical_time_types_are_no_reference_types() {
    let time = "<time><logicalTime><dataType>Stamp</dataType></logicalTime>\
                <logicalTimeInterval><dataType>HLAinteger64Time</dataType></logicalTimeInterval></time>";
    // The reference type is in the same module: invalid on its own.
    invalid(
        &format!(
            "{time}{}",
            reference("Stamp", "HLAobjectInstanceHandle", "HLAobjectRoot", "HLAobjectInstanceHandle")
        ),
        &["time/logicalTime", "'Stamp'", "4.8.2"],
    );
    // The reference type is the one of the MIM: inconsistent.
    inconsistent(
        "<time><logicalTime><dataType>HLAobjectInstanceReference</dataType></logicalTime></time>",
        &["time/logicalTime", "4.8.2"],
    );
    let fdd = accepted(&format!("{time}{}", simple("Stamp", "HLAinteger64BE")));
    assert_eq!(fdd.time().logical_time.as_deref(), Some("Stamp"));
    assert_eq!(fdd.time().logical_time_interval.as_deref(), Some("HLAinteger64Time"));
}

// --- 4.12 update rate table (6.2.12) ----------------------------------------------------------------

#[test]
fn a_maximum_update_rate_is_greater_than_zero() {
    for rate in ["0", "0.0", "+0", "-0.5"] {
        invalid(
            &format!("<updateRates><updateRate><name>R</name><rate>{rate}</rate></updateRate></updateRates>"),
            &["updateRate R", "greater than zero", "4.12.2"],
        );
    }
    let fdd = accepted("<updateRates><updateRate><name>R</name><rate>0.2</rate></updateRate></updateRates>");
    let id = fdd.update_rate_by_name("R").unwrap();
    assert_eq!(fdd.update_rate(id).unwrap().rate, 0.2);
}

// --- 4.13 switches table (6.2.13) -------------------------------------------------------------------

#[test]
fn switches_left_out_take_the_defaults_of_4_13_3() {
    // No switches table: every switch disabled, the automatic resign action CancelThenDeleteThenDivest.
    let fdd = accepted(&objects(&object_class("A", "")));
    let defaults = fdd.switches();
    assert_eq!(defaults.automatic_resign_action, ResignAction::CancelThenDeleteThenDivest);
    for &switch in Switch::ALL {
        assert!(!fdd.is_switch_specified(switch), "{switch}");
        if switch != Switch::AutomaticResignAction {
            assert_eq!(defaults.get(switch), SwitchValue::Enabled(false), "{switch}");
        }
    }
    assert_eq!(*defaults, Switches::default());

    // The table is final after Create Federation Execution (1516.1 4.1.4.1): a Join may repeat the default
    // but not give No Action, neither explicitly nor through the default of the schema.
    let mut fdd = Fdd::with_standard_mim();
    fdd.merge(&[module("create.xml", &objects(&object_class("A", "")))]).unwrap();
    for switches in [
        "<switches><automaticResignAction resignAction=\"NoAction\"/></switches>",
        "<switches><automaticResignAction/></switches>",
    ] {
        let error = fdd.merge(&[module("join.xml", switches)]).expect_err("the directive is final");
        assert_eq!(error.kind(), ExceptionKind::InconsistentFOM, "{error}");
        assert!(error.to_string().contains("switch automaticResignAction"), "{error}");
    }
    fdd.merge(&[module(
        "join.xml",
        "<switches><automaticResignAction resignAction=\"CancelThenDeleteThenDivest\"/></switches>",
    )])
    .unwrap_or_else(|error| panic!("{error}"));

    // A module that specifies the directive overrides the default.
    let fdd = accepted("<switches><automaticResignAction resignAction=\"NoAction\"/></switches>");
    assert_eq!(fdd.switches().automatic_resign_action, ResignAction::NoAction);
    assert!(fdd.is_switch_specified(Switch::AutomaticResignAction));
    // An element without its attribute takes the default of the schema (Annex D), not the one of 4.13.3.
    let fdd = accepted("<switches><automaticResignAction/><autoProvide/></switches>");
    assert_eq!(fdd.switches().automatic_resign_action, ResignAction::NoAction);
    assert!(!fdd.switches().auto_provide);

    // 6.2.13(1): only the six resign actions.
    invalid(
        "<switches><automaticResignAction resignAction=\"DeleteEverything\"/></switches>",
        &["switch automaticResignAction", "'DeleteEverything'"],
    );
    // 6.2.13(3): Enabled or Disabled, spelled as an XML boolean.
    invalid(
        "<switches><serviceReporting isEnabled=\"Enabled\"/></switches>",
        &["switch serviceReporting", "'Enabled'"],
    );
}

// --- 4.14.4 simple data types (6.2.15) --------------------------------------------------------------

#[test]
fn a_simple_data_type_is_based_on_a_scalar() {
    // A basic data representation, or (as the official Restaurant FOM does with HLAboolean) another scalar.
    for representation in ["HLAinteger32BE", "HLAboolean", "HLAcount"] {
        let fdd = accepted(&simple("Amount", representation));
        assert!(matches!(fdd.data_type("Amount"), Some(DataType::Simple(_))), "{representation}");
    }
    // A constructed type defined in the same module: invalid.
    invalid(
        &data_types(
            "<simpleDataTypes><simpleData><name>Amount</name><representation>Pair</representation></simpleData>\
             </simpleDataTypes><arrayDataTypes><arrayData><name>Pair</name><dataType>HLAbyte</dataType>\
             <cardinality>2</cardinality><encoding>HLAfixedArray</encoding></arrayData></arrayDataTypes>",
        ),
        &["dataType Amount", "'Pair'", "6.2.15"],
    );
    // A constructed type of the MIM: inconsistent.
    inconsistent(&simple("Amount", "HLAASCIIstring"), &["dataType Amount", "'HLAASCIIstring'", "6.2.15"]);
}

// --- 4.14.5 enumerated data types (6.2.16) ----------------------------------------------------------

#[test]
fn enumerator_values_are_integers_of_the_representation() {
    let table = |representation: &str, enumerators: &[(&str, &str)]| {
        data_types(&format!(
            "<enumeratedDataTypes>{}</enumeratedDataTypes>",
            enumerated("E", representation, enumerators)
        ))
    };
    // Bounds of the representation, several values per enumerator, hexadecimal spelling.
    let fdd =
        accepted(&table("HLAinteger16BE", &[("Min", "-32768"), ("Max", "32767"), ("Some", "1, 2, 0x10")]));
    match fdd.data_type("E") {
        Some(DataType::Enumerated(e)) => assert_eq!(e.enumerators[2].values, ["1", "2", "0x10"]),
        other => panic!("unexpected {other:?}"),
    }
    accepted(&table("HLAunsignedInteger8", &[("Zero", "0"), ("Full", "255")]));

    invalid(&table("HLAinteger32BE", &[("A", "1.5")]), &["dataType E", "'1.5'", "not an integer"]);
    invalid(&table("HLAinteger32BE", &[("A", "one")]), &["'one'", "4.14.5"]);
    invalid(&table("HLAunsignedInteger8", &[("A", "256")]), &["256", "HLAunsignedInteger8", "4.14.5"]);
    invalid(&table("HLAinteger16BE", &[("A", "-32769")]), &["-32769", "4.14.5"]);
    invalid(&table("HLAunsignedInteger16BE", &[("A", "-1")]), &["-1", "4.14.5"]);
    invalid(&table("HLAfloat32BE", &[("A", "1")]), &["'HLAfloat32BE'", "discrete", "6.2.16"]);
    // One value, one enumerator.
    invalid(&table("HLAinteger32BE", &[("A", "1"), ("B", "2, 1")]), &["value '1'", "'A'", "'B'", "4.14.5"]);
    invalid(
        &table("HLAinteger32BE", &[("A", "16"), ("B", "0x10")]),
        &["value '0x10'", "'A'", "'B'", "4.14.5"],
    );
    // The representation is a basic data representation (or a scalar), not a constructed type.
    inconsistent(&table("HLAASCIIstring", &[("A", "1")]), &["'HLAASCIIstring'", "6.2.16"]);
}

#[test]
fn an_extension_may_not_reuse_a_value_of_another_enumerator() {
    // HLAboolean of the MIM: HLAfalse = 0, HLAtrue = 1. An extension adds an enumerator.
    let extension = |value: &str| {
        data_types(&format!(
            "<enumeratedDataTypes>{}</enumeratedDataTypes>",
            enumerated("HLAboolean", "", &[("Unknown", value)])
        ))
    };
    let fdd = accepted(&extension("2"));
    match fdd.data_type("HLAboolean") {
        Some(DataType::Enumerated(e)) => assert_eq!(e.enumerators.len(), 3),
        other => panic!("unexpected {other:?}"),
    }
    inconsistent(&extension("1"), &["dataType HLAboolean", "value '1'", "'HLAtrue'", "'Unknown'"]);
    // Out of the range of the representation of the definition it extends.
    inconsistent(&extension("4294967296"), &["dataType HLAboolean", "HLAinteger32BE"]);
}

#[test]
fn the_module_that_completes_a_duplicate_value_is_blamed() {
    // Create Federation Execution with [a.xml, b.xml]: b.xml extends the enumerated type of a.xml with a
    // value a.xml gave already. The error names b.xml, as a Join of b.xml alone would.
    let a = module(
        "a.xml",
        &data_types(&format!(
            "<enumeratedDataTypes>{}</enumeratedDataTypes>",
            enumerated("Color", "HLAinteger32BE", &[("Red", "1")])
        )),
    );
    let b = module(
        "b.xml",
        &data_types(&format!(
            "<enumeratedDataTypes>{}</enumeratedDataTypes>",
            enumerated("Color", "", &[("Rouge", "1")])
        )),
    );
    let mut fdd = Fdd::with_standard_mim();
    let error = fdd.merge(&[a.clone(), b.clone()]).expect_err("a value for two enumerators");
    assert_eq!(error.kind(), ExceptionKind::InconsistentFOM);
    assert_eq!(error.designator(), "b.xml", "{error}");
    fdd.merge(&[a]).unwrap();
    let error = fdd.merge(&[b]).expect_err("the same by Join");
    assert_eq!(error.designator(), "b.xml", "{error}");
}

#[test]
fn representations_do_not_form_a_cycle_and_enumerators_rest_on_discrete_values() {
    let simples = |pairs: &[(&str, &str)]| -> String {
        pairs
            .iter()
            .map(|(name, representation)| {
                format!("<simpleData><name>{name}</name><representation>{representation}</representation></simpleData>")
            })
            .collect()
    };
    // A -> B -> A in one module: invalid.
    invalid(
        &data_types(&format!("<simpleDataTypes>{}</simpleDataTypes>", simples(&[("A", "B"), ("B", "A")]))),
        &["dataType A", "cycle", "A -> B -> A"],
    );
    invalid(
        &data_types(&format!("<simpleDataTypes>{}</simpleDataTypes>", simples(&[("Self", "Self")]))),
        &["dataType Self", "cycle"],
    );
    // A in one module, B in another of the same call: inconsistent.
    let first = module(
        "first.xml",
        &data_types(&format!("<simpleDataTypes>{}</simpleDataTypes>", simples(&[("A", "B")]))),
    );
    let second = module(
        "second.xml",
        &data_types(&format!("<simpleDataTypes>{}</simpleDataTypes>", simples(&[("B", "A")]))),
    );
    let mut fdd = Fdd::with_standard_mim();
    let error = fdd.merge(&[first, second]).expect_err("a cycle across modules");
    assert_eq!(error.kind(), ExceptionKind::InconsistentFOM);
    assert!(error.to_string().contains("cycle"), "{error}");
    // A chain that ends on a basic representation is fine.
    let fdd = accepted(&data_types(&format!(
        "<simpleDataTypes>{}</simpleDataTypes>",
        simples(&[("Meters", "Length"), ("Length", "HLAfloat64BE")])
    )));
    assert!(fdd.data_type("Meters").is_some());

    // An enumerated type that rests on a floating point representation through a simple type.
    invalid(
        &data_types(&format!(
            "<simpleDataTypes>{}</simpleDataTypes><enumeratedDataTypes>{}</enumeratedDataTypes>",
            simples(&[("Real", "HLAfloat64BE")]),
            enumerated("E", "Real", &[("A", "1")])
        )),
        &["dataType E", "'HLAfloat64BE'", "discrete", "6.2.16"],
    );
    // The same through HLAfloat64Time of the MIM: inconsistent.
    inconsistent(
        &data_types(&format!(
            "<enumeratedDataTypes>{}</enumeratedDataTypes>",
            enumerated("E", "HLAfloat64Time", &[("A", "1")])
        )),
        &["dataType E", "'HLAfloat64BE'", "discrete"],
    );
    // Through an integer simple type of the MIM: accepted, and the range of HLAinteger32BE applies.
    accepted(&data_types(&format!(
        "<enumeratedDataTypes>{}</enumeratedDataTypes>",
        enumerated("E", "HLAcount", &[("A", "1")])
    )));
    inconsistent(
        &data_types(&format!(
            "<enumeratedDataTypes>{}</enumeratedDataTypes>",
            enumerated("E", "HLAcount", &[("A", "2147483648")])
        )),
        &["dataType E", "2147483648", "HLAinteger32BE"],
    );
}

// --- 4.14.6 array data types (6.2.18) ---------------------------------------------------------------

#[test]
fn array_cardinality_is_a_list_of_numbers_ranges_or_dynamic() {
    for cardinality in ["Dynamic", "0", "3", "[1..4]", "2,3", "Dynamic, [0..2]"] {
        let fdd = accepted(&array("A", "HLAbyte", cardinality));
        match fdd.data_type("A") {
            Some(DataType::Array(a)) => assert_eq!(a.cardinality.as_deref(), Some(cardinality)),
            other => panic!("unexpected {other:?}"),
        }
    }
    for cardinality in ["lots", "[4..1]", "1+", "[1..Dynamic]", "(1..4)", "2;3", "-1"] {
        invalid(&array("A", "HLAbyte", cardinality), &["dataType A", "cardinality", "4.14.6"]);
    }
}

// --- 4.14.7 fixed record data types (6.2.19) --------------------------------------------------------

#[test]
fn fixed_record_fields_are_named_and_may_use_basic_representations() {
    let record = |field: &str, data_type: &str| {
        data_types(&format!(
            "<fixedRecordDataTypes><fixedRecordData><name>R</name><field><name>{field}</name>\
             <dataType>{data_type}</dataType></field><encoding>HLAfixedRecord</encoding></fixedRecordData>\
             </fixedRecordDataTypes>"
        ))
    };
    let fdd = accepted(&record("Value", "HLAinteger32BE"));
    match fdd.data_type("R") {
        Some(DataType::FixedRecord(r)) => {
            assert_eq!(r.fields[0].data_type.as_deref(), Some("HLAinteger32BE"))
        }
        other => panic!("unexpected {other:?}"),
    }
    invalid(&record("NA", "HLAinteger32BE"), &["'NA'", "3.3.1 e"]);
    inconsistent(&record("Value", "Nothing"), &["'Nothing'"]);
}

// --- 4.14.8 variant record data types (6.2.20) ------------------------------------------------------

#[test]
fn variant_record_selectors_are_enumerators_ranges_or_hla_other() {
    let fdd = accepted(&level_and(&variant(
        "V",
        "Level",
        "HLAvariantRecord",
        &[("Low", "First"), ("[Mid .. High]", "Middle"), ("HLAother", "Rest")],
    )));
    match fdd.data_type("V") {
        Some(DataType::VariantRecord(v)) => assert_eq!(v.alternatives.len(), 3),
        other => panic!("unexpected {other:?}"),
    }

    // 6.2.20(4), (5): the form of the set.
    for set in ["[Low..]", "Low..High", "[Low-High]", "Low,", "[Low..Mid"] {
        invalid(
            &level_and(&variant("V", "Level", "HLAvariantRecord", &[(set, "A")])),
            &["dataType V", "6.2.20"],
        );
    }
    // 6.2.20(6): HLAother at most once.
    invalid(
        &level_and(&variant("V", "Level", "HLAvariantRecord", &[("HLAother", "A"), ("HLAother", "B")])),
        &["HLAother", "6.2.20"],
    );
    // One enumerator, one alternative, single or in a range, whatever the names of the alternatives.
    invalid(
        &level_and(&variant("V", "Level", "HLAvariantRecord", &[("Low", "A"), ("Mid, Low", "B")])),
        &["dataType V", "'Low'", "two alternatives"],
    );
    invalid(
        &level_and(&variant("V", "Level", "HLAvariantRecord", &[("[Low..High]", "A"), ("Mid", "B")])),
        &["dataType V", "'Mid'", "'A'", "'B'", "4.14.8"],
    );
    // Every name is an enumerator of the discriminant type (which other modules may extend: decided once
    // merged).
    inconsistent(
        &level_and(&variant("V", "Level", "HLAvariantRecord", &[("Huge", "A")])),
        &["'Huge'", "'Level'"],
    );
    // A range names its first bound first, in the order of definition, like a cardinality '[lower..upper]'.
    accepted(&level_and(&variant("V", "Level", "HLAvariantRecord", &[("[Mid..High]", "A"), ("Low", "B")])));
    invalid(
        &level_and(&variant("V", "Level", "HLAvariantRecord", &[("[High..Mid]", "A"), ("Low", "B")])),
        &["dataType V", "[High..Mid]", "'Mid' comes first"],
    );
}

#[test]
fn two_alternatives_of_the_same_name_do_not_share_an_enumerator() {
    // Two alternatives 'A' of different types on 'Low': which one 'Low' selects is undecided (4.14.8).
    let body = data_types(
        "<enumeratedDataTypes><enumeratedData><name>Level</name><representation>HLAinteger32BE</representation>\
         <enumerator><name>Low</name><value>1</value></enumerator><enumerator><name>High</name><value>2</value>\
         </enumerator></enumeratedData></enumeratedDataTypes><variantRecordDataTypes><variantRecordData>\
         <name>V</name><discriminant>D</discriminant><dataType>Level</dataType>\
         <alternative><enumerator>Low</enumerator><name>A</name><dataType>HLAboolean</dataType></alternative>\
         <alternative><enumerator>Low</enumerator><name>A</name><dataType>HLAinteger32BE</dataType></alternative>\
         <encoding>HLAvariantRecord</encoding></variantRecordData></variantRecordDataTypes>",
    );
    invalid(&body, &["dataType V", "'Low'", "two alternatives", "'A'"]);
    // The same through a range, and across alternatives of the same name: still two alternatives.
    invalid(
        &level_and(&variant("V", "Level", "HLAvariantRecord", &[("[Low..High]", "A"), ("High", "A")])),
        &["dataType V", "'High'", "two alternatives"],
    );
}

#[test]
fn ranges_over_a_discriminant_of_another_module_are_checked_once_merged() {
    // HLAboolean comes from the MIM: HLAfalse is defined before HLAtrue.
    let over_boolean = |sets: &[(&str, &str)]| {
        data_types(&format!(
            "<variantRecordDataTypes>{}</variantRecordDataTypes>",
            variant("V", "HLAboolean", "HLAvariantRecord", sets)
        ))
    };
    accepted(&over_boolean(&[("[HLAfalse..HLAtrue]", "A")]));
    inconsistent(&over_boolean(&[("[HLAtrue..HLAfalse]", "A")]), &["dataType V", "'HLAfalse' comes first"]);
    inconsistent(
        &over_boolean(&[("[HLAfalse..HLAtrue]", "A"), ("HLAtrue", "B")]),
        &["'HLAtrue'", "two alternatives"],
    );
}

#[test]
fn a_large_variant_record_is_read_without_expanding_its_ranges() {
    // 20 000 enumerators and 2 000 alternatives of the same name, each over the whole range: about 1 MB.
    // Expanding every range would take 40 million steps; the first clash is found at the second entry.
    const ENUMERATORS: usize = 20_000;
    const ALTERNATIVES: usize = 2_000;
    let enumerators: String = (0..ENUMERATORS)
        .map(|i| format!("<enumerator><name>E{i}</name><value>{i}</value></enumerator>"))
        .collect();
    let whole = format!("[E0..E{}]", ENUMERATORS - 1);
    let alternatives: String = (0..ALTERNATIVES)
        .map(|_| format!("<alternative><enumerator>{whole}</enumerator><name>A</name><dataType>HLAboolean</dataType></alternative>"))
        .collect();
    let body = data_types(&format!(
        "<enumeratedDataTypes><enumeratedData><name>Wide</name><representation>HLAinteger32BE</representation>\
         {enumerators}</enumeratedData></enumeratedDataTypes><variantRecordDataTypes><variantRecordData><name>V</name>\
         <discriminant>D</discriminant><dataType>Wide</dataType>{alternatives}<encoding>HLAvariantRecord</encoding>\
         </variantRecordData></variantRecordDataTypes>"
    ));
    assert!(body.len() > 1_000_000, "{}", body.len());
    invalid(&body, &["dataType V", "'E0'", "two alternatives"]);
    // One alternative that repeats the whole range 2 000 times is valid and read the same way.
    let repeated = vec![whole.as_str(); ALTERNATIVES].join(", ");
    let body = data_types(&format!(
        "<enumeratedDataTypes><enumeratedData><name>Wide</name><representation>HLAinteger32BE</representation>\
         {enumerators}</enumeratedData></enumeratedDataTypes><variantRecordDataTypes><variantRecordData><name>V</name>\
         <discriminant>D</discriminant><dataType>Wide</dataType><alternative><enumerator>{repeated}</enumerator>\
         <name>A</name><dataType>HLAboolean</dataType></alternative><encoding>HLAvariantRecord</encoding>\
         </variantRecordData></variantRecordDataTypes>"
    ));
    let fdd = accepted(&body);
    assert!(matches!(fdd.data_type("V"), Some(DataType::VariantRecord(_))));
}

#[test]
fn the_discriminant_is_an_enumerated_data_type() {
    // 6.2.20(3): a type of the same module that is not enumerated makes the module invalid.
    invalid(
        &data_types(&format!(
            "<simpleDataTypes><simpleData><name>Code</name><representation>HLAinteger32BE</representation>\
             </simpleData></simpleDataTypes><variantRecordDataTypes>{}</variantRecordDataTypes>",
            variant("V", "Code", "HLAvariantRecord", &[("A", "X")])
        )),
        &["dataType V", "'Code'", "6.2.20"],
    );
    // A type of the MIM that is not enumerated: inconsistent.
    inconsistent(
        &data_types(&format!(
            "<variantRecordDataTypes>{}</variantRecordDataTypes>",
            variant("V", "HLAcount", "HLAvariantRecord", &[("A", "X")])
        )),
        &["dataType V", "'HLAcount'", "6.2.20"],
    );
}

#[test]
fn hla_other_is_refused_with_the_extendable_encoding_when_merged() {
    // 4.14.8 and C.3: the merge fails. The module still reads: the official Restaurant SOM sample
    // (ServerValue) does this, and an extension may leave the encoding out.
    let body =
        level_and(&variant("V", "Level", "HLAextendableVariantRecord", &[("Low", "A"), ("HLAother", "B")]));
    assert!(parse_module("v.xml", doc(&body).as_bytes()).is_ok());
    inconsistent(&body, &["dataType V", "HLAother", "HLAextendableVariantRecord"]);
}

#[test]
fn an_extension_of_the_discriminant_type_keeps_the_selectors_apart() {
    // An extendable variant record of one call; a later call adds an enumerator to the discriminant and
    // an alternative for it.
    let base = level_and(&variant("V", "Level", "HLAextendableVariantRecord", &[("[Low..Mid]", "A")]));
    let mut fdd = Fdd::with_standard_mim();
    fdd.merge(&[module("base.xml", &base)]).unwrap();
    let extension = data_types(&format!(
        "<enumeratedDataTypes>{}</enumeratedDataTypes><variantRecordDataTypes>{}</variantRecordDataTypes>",
        enumerated("Level", "", &[("Extra", "5")]),
        variant("V", "", "", &[("Extra", "E")])
    ));
    fdd.merge(&[module("extension.xml", &extension)]).unwrap_or_else(|error| panic!("{error}"));
    match fdd.data_type("V") {
        Some(DataType::VariantRecord(v)) => assert_eq!(v.alternatives.len(), 2),
        other => panic!("unexpected {other:?}"),
    }
    // An alternative for an enumerator that the range already selects is refused.
    let clash = data_types(&format!(
        "<variantRecordDataTypes>{}</variantRecordDataTypes>",
        variant("V", "", "", &[("Low", "Again")])
    ));
    let before = fdd.clone();
    let error = fdd.merge(&[module("clash.xml", &clash)]).expect_err("Low selects A already");
    assert_eq!(error.kind(), ExceptionKind::InconsistentFOM);
    assert!(error.to_string().contains("'Low'"), "{error}");
    assert_eq!(fdd, before);
}

// --- 4.14.9 reference data types (6.2.17) -----------------------------------------------------------

#[test]
fn a_reference_names_an_attribute_of_its_class_with_the_same_data_type() {
    let class = objects(&object_class(
        "Person",
        &format!("{}{}", attribute_of_type("Name", "HLAunicodeString"), object_class("Cook", "")),
    ));
    // An attribute of the class, an inherited one, and the two instance identifiers of 4.14.9.
    for (representation, target, attribute) in [
        ("HLAunicodeString", "HLAobjectRoot.Person", "Name"),
        ("HLAunicodeString", "HLAobjectRoot.Person.Cook", "Name"),
        ("HLAunicodeString", "HLAobjectRoot.Person", "HLAobjectInstanceName"),
        ("HLAobjectInstanceHandle", "HLAobjectRoot.Person", "HLAobjectInstanceHandle"),
    ] {
        let fdd = accepted(&format!("{class}{}", reference("Ref", representation, target, attribute)));
        match fdd.data_type("Ref") {
            Some(DataType::Reference(r)) => assert_eq!(r.referenced_attribute, attribute),
            other => panic!("unexpected {other:?}"),
        }
    }
    // 6.2.17(4): no such attribute.
    inconsistent(
        &format!("{class}{}", reference("Ref", "HLAunicodeString", "HLAobjectRoot.Person", "Nickname")),
        &["dataType Ref", "'Nickname'", "4.14.9"],
    );
    // 6.2.17(5): the representation is the data type of the attribute.
    inconsistent(
        &format!("{class}{}", reference("Ref", "HLAASCIIstring", "HLAobjectRoot.Person", "Name")),
        &["dataType Ref", "'HLAunicodeString'", "'HLAASCIIstring'", "6.2.17"],
    );
    // 6.2.17(2): not a reference data type itself (here the one of the MIM).
    inconsistent(
        &reference("Ref", "HLAfederateReference", "HLAobjectRoot", "HLAobjectInstanceHandle"),
        &["dataType Ref", "'HLAfederateReference'", "6.2.17"],
    );
}

// --- tables the RTI does not keep (4.1, 4.9, 4.10, 4.15, clause 5, 6.3) ------------------------------

#[test]
fn tables_outside_the_fdd_are_not_validated() {
    // 1516.1 4.1.4 lists the tables of the FDD; the RTI considers only the FDD (4.1.4.1). The identification,
    // user-supplied tags, synchronization points, notes and service usage are read past.
    let body = "<modelIdentification><name>not a name</name><type>Neither</type><modificationDate>yesterday\
                </modificationDate></modelIdentification>\
                <serviceUtilization><createFederationExecution isUsed=\"perhaps\"/></serviceUtilization>\
                <tags><updateReflectTag><dataType>Nothing</dataType></updateReflectTag></tags>\
                <synchronizations><synchronizationPoint><label>9.bad</label><dataType>Nothing</dataType>\
                <capability>Sometimes</capability></synchronizationPoint></synchronizations>\
                <notes><note><label>_n1</label><semantics>x</semantics></note></notes>";
    let fdd = accepted(&format!("{body}{}", objects(&object_class("A", ""))));
    assert!(fdd.object_class_by_name("A").is_some());
}

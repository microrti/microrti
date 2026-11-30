//! Helpers shared by the integration tests.
#![allow(dead_code)]

use std::collections::BTreeMap;

use microrti_fom::{DataType, Fdd, FomModule, parse_module};

/// Reads one of the official sample files of the repository `fom/` directory.
pub fn fom_file(name: &str) -> Vec<u8> {
    let path = format!("{}/../../fom/{name}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read(&path).unwrap_or_else(|error| panic!("cannot read {path}: {error}"))
}

/// The Restaurant sample FOM module.
pub fn restaurant() -> FomModule {
    let name = "RestaurantFOMmodule-2025.xml";
    parse_module(name, &fom_file(name)).expect("the Restaurant FOM module parses")
}

/// The Restaurant extension sample FOM module.
pub fn restaurant_extension() -> FomModule {
    let name = "RestaurantExtensionFOMmodule-2025.xml";
    parse_module(name, &fom_file(name)).expect("the Restaurant extension FOM module parses")
}

/// Wraps object model sections into a 2025 document.
pub fn doc(body: &str) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <objectModel xmlns=\"http://standards.ieee.org/IEEE1516-2025\">\n{body}\n</objectModel>\n"
    )
}

/// Parses a 2025 document made of the given sections; panics when it is not a valid module.
pub fn module(designator: &str, body: &str) -> FomModule {
    parse_module(designator, doc(body).as_bytes()).unwrap_or_else(|error| panic!("{designator}: {error}"))
}

/// An `objects` section with a scaffolding root around `inner`.
pub fn objects(inner: &str) -> String {
    format!("<objects><objectClass><name>HLAobjectRoot</name>{inner}</objectClass></objects>")
}

/// An `interactions` section with a scaffolding root around `inner`.
pub fn interactions(inner: &str) -> String {
    format!(
        "<interactions><interactionClass><name>HLAinteractionRoot</name>{inner}</interactionClass></interactions>"
    )
}

/// A full object class definition.
pub fn object_class(name: &str, inner: &str) -> String {
    format!("<objectClass><name>{name}</name><sharing>PublishSubscribe</sharing>{inner}</objectClass>")
}

/// A scaffolding / extension object class (name only).
pub fn object_scaffold(name: &str, inner: &str) -> String {
    format!("<objectClass><name>{name}</name>{inner}</objectClass>")
}

/// An attribute with all OMT columns.
pub fn attribute(name: &str, transportation: &str, order: &str) -> String {
    format!(
        "<attribute><name>{name}</name><dataType>HLAboolean</dataType><updateType>Static</updateType>\
         <updateCondition>NA</updateCondition><ownership>NoTransfer</ownership>\
         <sharing>PublishSubscribe</sharing><transportation>{transportation}</transportation>\
         <order>{order}</order></attribute>"
    )
}

/// A full interaction class definition.
pub fn interaction_class(name: &str, transportation: &str, order: &str, inner: &str) -> String {
    format!(
        "<interactionClass><name>{name}</name><sharing>PublishSubscribe</sharing>\
         <transportation>{transportation}</transportation><order>{order}</order>{inner}</interactionClass>"
    )
}

/// A scaffolding / extension interaction class (name only).
pub fn interaction_scaffold(name: &str, inner: &str) -> String {
    format!("<interactionClass><name>{name}</name>{inner}</interactionClass>")
}

/// A parameter of type HLAboolean.
pub fn parameter(name: &str) -> String {
    format!("<parameter><name>{name}</name><dataType>HLAboolean</dataType></parameter>")
}

/// A dimension table row.
pub fn dimension(name: &str, upper_bound: &str, value: &str) -> String {
    format!(
        "<dimension><name>{name}</name><inputDataTypes/><inputDataDescription>NA</inputDataDescription>\
         <upperBound>{upper_bound}</upperBound><normalization>NA</normalization>\
         <outputDataSemantics>NA</outputDataSemantics><value>{value}</value></dimension>"
    )
}

/// An FDD with the standard MIM and the Restaurant FOM module.
pub fn restaurant_fdd() -> Fdd {
    let mut fdd = Fdd::with_standard_mim();
    fdd.merge(&[restaurant()]).expect("the Restaurant FOM merges on the standard MIM");
    fdd
}

/// A description of all FDD tables keyed by names only, so that two FDDs with the same content but
/// different ids (or a different order of extension) compare equal.
pub fn canonical(fdd: &Fdd) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let transportation = |id| fdd.transportation_name(id).unwrap_or("?").to_owned();
    let dimension_names = |ids: &mut dyn Iterator<Item = microrti_fom::DimensionId>| -> Vec<String> {
        let mut names: Vec<String> = ids.map(|id| fdd.dimension_name(id).unwrap_or("?").to_owned()).collect();
        names.sort();
        names
    };

    for class in fdd.object_classes() {
        let mut declared: Vec<String> = class
            .declared_attributes
            .iter()
            .map(|id| {
                let a = fdd.attribute(*id).expect("declared attribute exists");
                format!(
                    "{}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{}|{}|{:?}",
                    a.name,
                    a.data_type,
                    a.update_type,
                    a.update_condition,
                    a.value_required,
                    a.ownership,
                    a.sharing,
                    transportation(a.transportation),
                    a.order,
                    a.semantics
                )
            })
            .collect();
        declared.sort();
        let mut available: Vec<&str> =
            class.attributes.iter().map(|id| fdd.attribute_name(*id).unwrap_or("?")).collect();
        available.sort();
        let mut directed: Vec<String> = class
            .directed_interactions
            .iter()
            .map(|d| {
                format!(
                    "{}|{}|{}",
                    fdd.interaction_class_name(d.interaction_class).unwrap_or("?"),
                    d.sharing,
                    fdd.object_class_name(d.declared_in).unwrap_or("?")
                )
            })
            .collect();
        directed.sort();
        let parent = class.parent.and_then(|id| fdd.object_class_name(id)).unwrap_or("-");
        out.insert(
            format!("object {}", class.qualified_name),
            format!(
                "parent={parent} sharing={} semantics={:?} declared={declared:?} available={available:?} \
                 declared_dims={:?} dims={:?} directed={directed:?}",
                class.sharing,
                class.semantics,
                dimension_names(&mut class.declared_dimensions.iter().copied()),
                dimension_names(&mut class.dimensions.iter().copied()),
            ),
        );
    }

    for class in fdd.interaction_classes() {
        let mut declared: Vec<String> = class
            .declared_parameters
            .iter()
            .map(|id| {
                let p = fdd.parameter(*id).expect("declared parameter exists");
                format!("{}|{:?}|{:?}", p.name, p.data_type, p.semantics)
            })
            .collect();
        declared.sort();
        let mut available: Vec<&str> =
            class.parameters.iter().map(|id| fdd.parameter_name(*id).unwrap_or("?")).collect();
        available.sort();
        let parent = class.parent.and_then(|id| fdd.interaction_class_name(id)).unwrap_or("-");
        out.insert(
            format!("interaction {}", class.qualified_name),
            format!(
                "parent={parent} sharing={} transportation={} order={} semantics={:?} declared={declared:?} \
                 available={available:?} declared_dims={:?} dims={:?}",
                class.sharing,
                transportation(class.transportation),
                class.order,
                class.semantics,
                dimension_names(&mut class.declared_dimensions.iter().copied()),
                dimension_names(&mut class.dimensions.iter().copied()),
            ),
        );
    }

    for d in fdd.dimensions() {
        out.insert(
            format!("dimension {}", d.name),
            format!(
                "{:?}|{:?}|{:?}|{:?}|{:?}|{:?}",
                d.input_data_types,
                d.input_data_description,
                d.upper_bound,
                d.normalization,
                d.output_data_semantics,
                d.value
            ),
        );
    }
    for t in fdd.transportations() {
        out.insert(format!("transportation {}", t.name), format!("{}|{:?}", t.reliable, t.semantics));
    }
    for r in fdd.update_rates() {
        out.insert(format!("updateRate {}", r.name), format!("{}|{:?}", r.rate, r.semantics));
    }
    out.insert("switches".to_owned(), format!("{:?}", fdd.switches()));
    out.insert("time".to_owned(), format!("{:?}", fdd.time()));
    for data_type in fdd.data_types() {
        let mut data_type = data_type.clone();
        match &mut data_type {
            DataType::Enumerated(e) => e.enumerators.sort_by(|a, b| a.name.cmp(&b.name)),
            DataType::VariantRecord(v) => v.alternatives.sort_by(|a, b| a.enumerator.cmp(&b.enumerator)),
            _ => {}
        }
        out.insert(format!("dataType {}", data_type.name()), format!("{data_type:?}"));
    }
    out
}

/// Asserts that two canonical descriptions are equal, reporting the first differing entry.
pub fn assert_same_tables(left: &Fdd, right: &Fdd) {
    let (left, right) = (canonical(left), canonical(right));
    for (key, value) in &left {
        match right.get(key) {
            Some(other) => assert_eq!(value, other, "entry '{key}' differs"),
            None => panic!("entry '{key}' is missing on the right side"),
        }
    }
    for key in right.keys() {
        assert!(left.contains_key(key), "entry '{key}' is missing on the left side");
    }
}

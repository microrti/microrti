//! Writing the current FDD as XML, reading it back, and snapshotting an FDD with serde.

use crate::common;

use common::*;
use microrti_fom::*;

fn full_fdd() -> Fdd {
    let mut fdd = restaurant_fdd();
    fdd.merge(&[restaurant_extension()]).expect("the extension merges");
    fdd
}

#[test]
fn to_xml_round_trip_gives_the_same_tables() {
    let fdd = full_fdd();
    let xml = fdd.to_xml();
    assert!(xml.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?>"));
    assert!(xml.contains("<objectModel xmlns=\"http://standards.ieee.org/IEEE1516-2025\">"));
    let parsed = parse_module("current-fdd.xml", xml.as_bytes()).expect("the written FDD parses");
    assert_eq!(parsed.version(), OmtVersion::Hla2025);
    assert_eq!(parsed.switches().len(), 14, "the switches table is written completely");

    // Merged into a fresh FDD it reproduces every table.
    let mut fresh = Fdd::with_standard_mim();
    let report = fresh.merge(std::slice::from_ref(&parsed)).expect("the written FDD merges on the MIM");
    assert!(report.modules[0].contributed);
    assert_same_tables(&fdd, &fresh);
    assert_eq!(fresh.object_classes().len(), fdd.object_classes().len());
    assert_eq!(fresh.attributes().len(), fdd.attributes().len());
    assert_eq!(fresh.interaction_classes().len(), fdd.interaction_classes().len());
    assert_eq!(fresh.parameters().len(), fdd.parameters().len());
    assert_eq!(fresh.dimensions(), fdd.dimensions());
    assert_eq!(fresh.transportations(), fdd.transportations());
    assert_eq!(fresh.update_rates(), fdd.update_rates());
    assert_eq!(fresh.switches(), fdd.switches());
    assert_eq!(fresh.time(), fdd.time());
    assert_eq!(fresh.data_types().len(), fdd.data_types().len());

    // It contains the whole standard MIM, so it also works as a user-supplied MIM.
    let as_mim = Fdd::with_mim(parsed.clone()).expect("the written FDD is a complete MIM");
    assert_same_tables(&fdd, &as_mim);
    assert_eq!(as_mim.mim_designator(), "current-fdd.xml");

    // Merged into the FDD it was written from, it adds nothing at all.
    let mut same = fdd.clone();
    let report = same.merge(&[parsed]).expect("the written FDD is consistent with itself");
    assert!(report.modules[0].changes.is_empty(), "{:?}", report.modules[0].changes);
    assert!(!report.modules[0].contributed);
    assert_same_tables(&fdd, &same);

    // Writing is stable: the re-read FDD writes the same class and data content again.
    let again = parse_module("again.xml", fresh.to_xml().as_bytes()).unwrap();
    let mut third = Fdd::with_standard_mim();
    third.merge(&[again]).unwrap();
    assert_same_tables(&fresh, &third);
    assert_eq!(third.object_classes(), fresh.object_classes(), "tree order is a fixed point for the ids");
}

#[test]
fn to_xml_of_the_standard_mim_matches_the_standard_mim() {
    let fdd = Fdd::with_standard_mim();
    let xml = fdd.to_xml();
    let parsed = parse_module("mim-copy.xml", xml.as_bytes()).unwrap();
    let copy = Fdd::with_mim(parsed).expect("a written standard MIM is a valid MIM");
    assert_same_tables(&fdd, &copy);
    // The MIM is written in document order, so even the ids are the same.
    assert_eq!(copy.object_classes(), fdd.object_classes());
    assert_eq!(copy.attributes(), fdd.attributes());
    assert_eq!(copy.interaction_classes(), fdd.interaction_classes());
    assert_eq!(copy.parameters(), fdd.parameters());
    assert_eq!(copy.dimensions(), fdd.dimensions());
    assert_eq!(copy.data_types().len(), fdd.data_types().len());
}

#[test]
fn to_xml_escapes_markup_in_names_and_text() {
    let body = objects(
        "<objectClass><name>A</name><sharing>Publish</sharing>\
         <semantics>a &lt; b &amp;&amp; c &gt; d, \"quoted\" &#169; line one\n   line two</semantics></objectClass>",
    ) + "<transportations><transportation><name>TT</name><reliable>Yes</reliable>\
         <semantics>&lt;![CDATA[ not cdata ]]&gt;</semantics></transportation></transportations>";
    // Markup characters cannot occur in names (IEEE 1516.2-2025 3.3.1), only in text.
    let named = "<transportations><transportation><name>T&amp;T</name><reliable>Yes</reliable>\
                 </transportation></transportations>";
    assert!(parse_module("named.xml", doc(named).as_bytes()).is_err());
    let mut fdd = Fdd::with_standard_mim();
    fdd.merge(&[module("odd.xml", &body)]).unwrap();
    let a = fdd.object_class_by_name("A").unwrap();
    assert_eq!(
        fdd.object_class(a).unwrap().semantics.as_deref(),
        Some("a < b && c > d, \"quoted\" \u{a9} line one\n   line two")
    );
    assert!(fdd.transportation_by_name("TT").is_some());

    let xml = fdd.to_xml();
    assert!(xml.contains("&lt;![CDATA[ not cdata ]]&gt;"));
    assert!(xml.contains("a &lt; b &amp;&amp; c &gt; d"));
    let mut again = Fdd::with_standard_mim();
    again.merge(&[parse_module("odd2.xml", xml.as_bytes()).unwrap()]).unwrap();
    assert_same_tables(&fdd, &again);
}

#[test]
fn postcard_round_trip_of_an_fdd() {
    let fdd = full_fdd();
    let bytes = postcard::to_allocvec(&fdd).expect("serialize");
    let restored: Fdd = postcard::from_bytes(&bytes).expect("deserialize");
    assert_eq!(restored, fdd);

    // The restored FDD answers lookups and keeps the module contents.
    let soda = restored.object_class_by_name("Food.Drink.Soda").unwrap();
    assert_eq!(soda, fdd.object_class_by_name("Food.Drink.Soda").unwrap());
    assert!(restored.attribute_by_name(soda, "Organic").is_some());
    assert_eq!(restored.modules().len(), 3);
    assert_eq!(restored.mim().unwrap().content, STANDARD_MIM_XML);
    assert!(restored.switches_final());
    assert_eq!(restored.to_xml(), fdd.to_xml());

    // It continues exactly like the original: same ids for later modules, same rejections.
    let later = module(
        "later.xml",
        &objects(&object_class("Robot", &attribute("Battery", "HLAreliable", "Receive"))),
    );
    let (mut a, mut b) = (fdd.clone(), restored.clone());
    a.merge(std::slice::from_ref(&later)).unwrap();
    b.merge(&[later]).unwrap();
    assert_eq!(a, b);
    let conflicting = module("conflict.xml", "<switches><autoProvide isEnabled=\"false\"/></switches>");
    assert!(b.merge(&[conflicting]).is_err());

    // An FDD before Create (switches still open) survives a snapshot too.
    let open = Fdd::with_standard_mim();
    let restored: Fdd = postcard::from_bytes(&postcard::to_allocvec(&open).unwrap()).unwrap();
    assert_eq!(restored, open);
    assert!(!restored.switches_final());
}

#[test]
fn ids_and_values_serialize_compactly() {
    let id = AttributeId(300);
    let bytes = postcard::to_allocvec(&id).unwrap();
    assert_eq!(postcard::from_bytes::<AttributeId>(&bytes).unwrap(), id);
    assert!(bytes.len() <= 2);
    let switches = Switches {
        auto_provide: true,
        automatic_resign_action: ResignAction::DeleteObjects,
        ..Switches::default()
    };
    let restored: Switches = postcard::from_bytes(&postcard::to_allocvec(&switches).unwrap()).unwrap();
    assert_eq!(restored, switches);
    for value in [
        DimensionDefault::Excluded,
        DimensionDefault::Value(3),
        DimensionDefault::Range { lower: 1, upper: 9 },
    ] {
        let restored: DimensionDefault =
            postcard::from_bytes(&postcard::to_allocvec(&value).unwrap()).unwrap();
        assert_eq!(restored, value);
        assert_eq!(DimensionDefault::parse(&value.to_string()), Some(value));
    }
    assert_eq!(DimensionDefault::parse("7"), Some(DimensionDefault::Value(7)));
    assert_eq!(DimensionDefault::parse(" [2 .. 5) "), Some(DimensionDefault::Range { lower: 2, upper: 5 }));
    assert_eq!(DimensionDefault::Excluded.range(), None);
}

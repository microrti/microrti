//! Parsing: document structure, encodings, the 2010 namespace and malformed input.

use crate::common;

use common::*;
use microrti_core::ExceptionKind;
use microrti_fom::*;

fn expect_invalid(body: &str, needles: &[&str]) {
    let error = parse_module("bad.xml", doc(body).as_bytes()).expect_err("the document must be rejected");
    assert_eq!(error.kind(), ExceptionKind::InvalidFOM, "{error}");
    let message = error.to_string();
    assert!(message.contains("bad.xml"), "{message}");
    for needle in needles {
        assert!(message.contains(needle), "'{needle}' not in: {message}");
    }
}

fn expect_unreadable(content: &[u8]) -> FomError {
    let error = parse_module("unreadable.xml", content).expect_err("the content must be rejected");
    assert_eq!(error.kind(), ExceptionKind::ErrorReadingFOM, "{error}");
    assert!(matches!(error, FomError::ErrorReading { role: ModuleRole::Fom, .. }));
    assert!(error.to_string().contains("unreadable.xml"));
    error
}

// --- module model ------------------------------------------------------------------------------------

#[test]
fn restaurant_module_model() {
    let content = fom_file("RestaurantFOMmodule-2025.xml");
    let module = parse_module("some/dir/Restaurant.xml", &content).unwrap();
    assert_eq!(module.designator(), "some/dir/Restaurant.xml");
    assert_eq!(module.content(), content.as_slice());
    assert_eq!(module.version(), OmtVersion::Hla2025);
    assert_eq!(module.version().namespace(), NAMESPACE_2025);
    assert_eq!(module.identification().name.as_deref(), Some("Restaurant FOM Module Example"));
    assert_eq!(module.identification().model_type.as_deref(), Some("FOM"));
    assert!(module.identification().version.is_some());

    let root = module.object_root().expect("object classes");
    assert_eq!(root.name, "HLAobjectRoot");
    assert_eq!(root.sharing, Some(Sharing::Neither));
    assert!(root.is_full_definition());
    let food = root.subclasses.iter().find(|c| c.name == "Food").unwrap();
    let drink = food.subclasses.iter().find(|c| c.name == "Drink").unwrap();
    assert_eq!(drink.dimensions, ["BarQuantity"]);
    assert_eq!(drink.sharing, Some(Sharing::Subscribe));
    let cups = &drink.attributes[0];
    assert_eq!(cups.name, "NumberCups");
    assert_eq!(cups.data_type.as_deref(), Some("DrinkCount"));
    assert_eq!(cups.update_type, Some(UpdateType::Conditional));
    assert_eq!(cups.update_condition.as_deref(), Some("Customer request"));
    assert_eq!(cups.value_required, Some(true));
    assert_eq!(cups.ownership, Some(Ownership::NoTransfer));
    assert_eq!(cups.sharing, Some(Sharing::PublishSubscribe));
    assert_eq!(cups.transportation, "HLAreliable");
    assert_eq!(cups.order, OrderType::TimeStamp);
    let employee = root.subclasses.iter().find(|c| c.name == "Employee").unwrap();
    let server = employee.subclasses.iter().find(|c| c.name == "Server").unwrap();
    assert_eq!(server.directed_interactions[0].name, "HLAinteractionRoot.ServerAction.TakeOrder");
    assert_eq!(server.directed_interactions[0].sharing, Some(Sharing::PublishSubscribe));

    let interactions = module.interaction_root().expect("interaction classes");
    assert_eq!(interactions.name, "HLAinteractionRoot");
    assert!(!interactions.is_full_definition(), "the sample only names the root");
    let transactions = &interactions.subclasses[0];
    assert_eq!(transactions.name, "CustomerTransactions");
    assert_eq!(transactions.transportation.as_deref(), Some("HLAreliable"));
    assert_eq!(transactions.order, Some(OrderType::TimeStamp));
    assert!(transactions.is_full_definition());

    assert_eq!(module.dimensions().len(), 5);
    assert_eq!(module.dimensions()[0].name, "SodaFlavor");
    assert_eq!(module.dimensions()[0].upper_bound, Some(4));
    assert_eq!(module.transportations().len(), 1);
    assert!(!module.transportations()[0].reliable);
    assert_eq!(module.update_rates().len(), 3);
    assert_eq!(module.update_rates()[2].rate, 0.2);
    assert_eq!(module.switches().len(), 4);
    assert_eq!(module.switches().get(&Switch::AutoProvide), Some(&SwitchValue::Enabled(true)));
    assert_eq!(module.time().logical_time.as_deref(), Some("HLAinteger64Time"));
    assert!(
        module
            .data_types()
            .iter()
            .any(|t| t.name() == "DrinkGarnish" && t.kind() == DataTypeKind::VariantRecord)
    );
    assert_eq!(module.data_types()[0].kind(), DataTypeKind::Basic);
}

#[test]
fn extension_and_som_modules_parse() {
    let extension = restaurant_extension();
    let root = extension.object_root().unwrap();
    assert!(!root.is_full_definition());
    let wine = &root.subclasses[1].subclasses[0].subclasses[1];
    assert_eq!(wine.name, "Wine");
    assert_eq!(wine.dimensions, ["WineCountry"]);
    assert!(extension.dimensions()[0].input_data_types.is_empty());
    assert_eq!(extension.switches().len(), 1);
    match extension.data_types().iter().find(|t| t.name() == "DrinkType") {
        Some(DataType::Enumerated(e)) => {
            assert!(e.representation.is_none());
            assert_eq!(e.enumerators.len(), 1);
        }
        other => panic!("unexpected {other:?}"),
    }

    let som =
        parse_module("som.xml", &fom_file("RestaurantSOMmodule-2025.xml")).expect("the SOM sample parses");
    assert_eq!(som.identification().model_type.as_deref(), Some("SOM"));
    assert!(som.object_root().is_some());
}

// --- encodings ---------------------------------------------------------------------------------------

fn sample_document(encoding: &str, semantics: &str) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"{encoding}\"?>\n\
         <objectModel xmlns=\"http://standards.ieee.org/IEEE1516-2025\">{}</objectModel>",
        objects(&format!(
            "<objectClass><name>Cafe</name><sharing>Publish</sharing><semantics>{semantics}</semantics></objectClass>"
        ))
    )
}

fn semantics_of_first_class(module: &FomModule) -> String {
    module.object_root().unwrap().subclasses[0].semantics.clone().unwrap()
}

#[test]
fn utf8_with_and_without_byte_order_mark() {
    let text = sample_document("UTF-8", "Café ©2025 – 東京");
    let plain = parse_module("a.xml", text.as_bytes()).unwrap();
    assert_eq!(semantics_of_first_class(&plain), "Café ©2025 – 東京");

    let mut with_bom = vec![0xEF, 0xBB, 0xBF];
    with_bom.extend_from_slice(text.as_bytes());
    let module = parse_module("b.xml", &with_bom).unwrap();
    assert_eq!(semantics_of_first_class(&module), "Café ©2025 – 東京");
    assert_eq!(module.content(), with_bom.as_slice(), "the raw bytes are kept, byte order mark included");

    // No XML declaration at all is UTF-8.
    let bare = doc(&objects(""));
    assert!(parse_module("c.xml", bare.as_bytes()).is_ok());
    // The official files declare lower case "utf-8"; an upper case name in single quotes works too.
    let quoted = text.replace("encoding=\"UTF-8\"", "encoding='Utf-8'");
    assert!(parse_module("d.xml", quoted.as_bytes()).is_ok());
}

#[test]
fn utf16_documents() {
    let text = sample_document("UTF-16", "Café – 東京 😀");
    let little: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let big: Vec<u8> = text.encode_utf16().flat_map(u16::to_be_bytes).collect();

    let mut le_bom = vec![0xFF, 0xFE];
    le_bom.extend_from_slice(&little);
    let mut be_bom = vec![0xFE, 0xFF];
    be_bom.extend_from_slice(&big);
    for (designator, bytes) in [("le-bom", &le_bom), ("be-bom", &be_bom), ("le", &little), ("be", &big)] {
        let module = parse_module(designator, bytes).unwrap_or_else(|error| panic!("{designator}: {error}"));
        assert_eq!(semantics_of_first_class(&module), "Café – 東京 😀", "{designator}");
        assert_eq!(module.content(), bytes.as_slice());
    }

    // A UTF-16 module merges like any other and is stored with its original bytes.
    let mut fdd = Fdd::with_standard_mim();
    fdd.merge(&[parse_module("le-bom", &le_bom).unwrap()]).unwrap();
    assert_eq!(fdd.module("le-bom").unwrap().content, le_bom);
    let cafe = fdd.object_class_by_name("Cafe").unwrap();
    assert_eq!(fdd.object_class(cafe).unwrap().semantics.as_deref(), Some("Café – 東京 😀"));

    // Broken UTF-16: odd length, unpaired surrogate.
    let mut odd = le_bom.clone();
    odd.push(0x00);
    expect_unreadable(&odd);
    let mut unpaired = vec![0xFF, 0xFE];
    unpaired.extend_from_slice(&[0x3C, 0x00, 0x00, 0xD8, 0x3E, 0x00]);
    expect_unreadable(&unpaired);
    // Declared UTF-16 but stored as UTF-8.
    expect_unreadable(sample_document("UTF-16", "x").as_bytes());
}

#[test]
fn latin1_ascii_and_unsupported_encodings() {
    let text = sample_document("ISO-8859-1", "Caf\u{e9}");
    let latin1: Vec<u8> = text.chars().map(|c| c as u32 as u8).collect();
    assert!(std::str::from_utf8(&latin1).is_err(), "the test document is not valid UTF-8");
    let module = parse_module("latin1.xml", &latin1).unwrap();
    assert_eq!(semantics_of_first_class(&module), "Café");

    let ascii = sample_document("US-ASCII", "Cafe");
    assert!(parse_module("ascii.xml", ascii.as_bytes()).is_ok());
    let not_ascii = sample_document("US-ASCII", "Café");
    expect_unreadable(not_ascii.as_bytes());

    let error = expect_unreadable(sample_document("EBCDIC-CP-US", "Cafe").as_bytes());
    assert!(error.to_string().contains("ebcdic-cp-us"), "{error}");
    // UTF-32 byte order marks.
    expect_unreadable(&[0xFF, 0xFE, 0x00, 0x00, 0x3C, 0x00, 0x00, 0x00]);
    expect_unreadable(&[0x00, 0x00, 0xFE, 0xFF, 0x00, 0x00, 0x00, 0x3C]);
    // Invalid UTF-8 in a document that claims UTF-8.
    let mut broken = sample_document("UTF-8", "Cafe").into_bytes();
    let position = broken.len() - 30;
    broken[position] = 0xFF;
    let error = expect_unreadable(&broken);
    assert!(error.to_string().contains("UTF-8"), "{error}");
}

// --- malformed input ---------------------------------------------------------------------------------

#[test]
fn garbage_and_truncated_documents_are_reading_errors() {
    expect_unreadable(b"");
    expect_unreadable(b"   ");
    expect_unreadable(b"this is not xml at all");
    expect_unreadable(&[0x00, 0x01, 0x02, 0x03, 0xFF, 0xFE, 0xFD]);
    expect_unreadable(b"PK\x03\x04\x14\x00\x00\x00\x08\x00");
    expect_unreadable(b"<objectModel xmlns=\"http://standards.ieee.org/IEEE1516-2025\">");
    expect_unreadable(
        b"<objectModel xmlns=\"http://standards.ieee.org/IEEE1516-2025\"><objects></objectModel>",
    );
    expect_unreadable(b"<a><b></a></b>");
    expect_unreadable(b"<?xml version=\"1.0\"?>");

    let restaurant = fom_file("RestaurantFOMmodule-2025.xml");
    expect_unreadable(&restaurant[..restaurant.len() / 2]);
    expect_unreadable(&restaurant[..restaurant.len() - 5]);
    expect_unreadable(&restaurant[3..]);

    // A document type declaration is refused (no entity expansion).
    let with_dtd = "<?xml version=\"1.0\"?><!DOCTYPE objectModel [<!ENTITY e \"x\">]>\
                    <objectModel xmlns=\"http://standards.ieee.org/IEEE1516-2025\"/>";
    expect_unreadable(with_dtd.as_bytes());
}

#[test]
fn parsing_never_panics_on_damaged_input() {
    let original = fom_file("RestaurantExtensionFOMmodule-2025.xml");
    // Every truncation point in steps, and single damaged bytes spread over the document.
    for length in (0..original.len()).step_by(211) {
        let _ = parse_module("cut.xml", &original[..length]);
    }
    let base = restaurant_fdd();
    for position in (0..original.len()).step_by(173) {
        for replacement in [b'<', b'>', b'&', b'"', 0x00, 0xFF] {
            let mut damaged = original.clone();
            damaged[position] = replacement;
            if let Ok(module) = parse_module("damaged.xml", &damaged) {
                // Whatever still parses must merge or be rejected cleanly.
                let mut fdd = base.clone();
                if fdd.merge(&[module]).is_err() {
                    assert_eq!(fdd, base);
                }
            }
        }
    }
}

#[test]
fn wrong_root_element_or_namespace_is_invalid() {
    let wrong_root =
        "<objectClass xmlns=\"http://standards.ieee.org/IEEE1516-2025\"><name>X</name></objectClass>";
    let error = parse_module("bad.xml", wrong_root.as_bytes()).unwrap_err();
    assert_eq!(error.kind(), ExceptionKind::InvalidFOM);
    assert!(
        error.to_string().contains("'objectClass'") && error.to_string().contains("'objectModel'"),
        "{error}"
    );

    let wrong_namespace = "<objectModel xmlns=\"http://standards.ieee.org/IEEE1516-2000\"/>";
    let error = parse_module("bad.xml", wrong_namespace.as_bytes()).unwrap_err();
    assert_eq!(error.kind(), ExceptionKind::InvalidFOM);
    assert!(error.to_string().contains("IEEE1516-2000"), "{error}");

    let no_namespace = "<objectModel><objects/></objectModel>";
    let error = parse_module("bad.xml", no_namespace.as_bytes()).unwrap_err();
    assert_eq!(error.kind(), ExceptionKind::InvalidFOM);
    assert!(error.to_string().contains("no namespace"), "{error}");

    let html = "<html><body>404 Not Found</body></html>";
    assert_eq!(parse_module("bad.xml", html.as_bytes()).unwrap_err().kind(), ExceptionKind::InvalidFOM);
}

#[test]
fn an_empty_object_model_is_a_valid_module() {
    let module = parse_module("empty.xml", doc("").as_bytes()).unwrap();
    assert!(module.object_root().is_none() && module.interaction_root().is_none());
    let mut fdd = Fdd::with_standard_mim();
    let report = fdd.merge(&[module]).unwrap();
    assert!(!report.modules[0].contributed);
    assert_eq!(fdd.modules().len(), 2);
    assert!(fdd.contributing_module_designators().is_empty());
}

#[test]
fn missing_required_elements_are_invalid() {
    expect_invalid("<objects><objectClass><sharing>Neither</sharing></objectClass></objects>", &["'name'"]);
    expect_invalid(&objects("<objectClass><name> </name></objectClass>"), &["'name'", "HLAobjectRoot"]);
    expect_invalid(
        &objects(&object_class("A", "<attribute><name>X</name><order>Receive</order></attribute>")),
        &["attribute HLAobjectRoot.A.X", "'transportation'"],
    );
    expect_invalid(
        &objects(&object_class(
            "A",
            "<attribute><name>X</name><transportation>HLAreliable</transportation></attribute>",
        )),
        &["attribute HLAobjectRoot.A.X", "'order'"],
    );
    expect_invalid(
        &objects(&object_class("A", "<attribute><dataType>HLAboolean</dataType></attribute>")),
        &["objectClass HLAobjectRoot.A", "'name'"],
    );
    expect_invalid(
        &interactions(
            "<interactionClass><name>I</name><transportation>HLAreliable</transportation></interactionClass>",
        ),
        &["interactionClass HLAinteractionRoot.I", "'order'"],
    );
    expect_invalid(
        &interactions("<interactionClass><name>I</name><order>Receive</order></interactionClass>"),
        &["interactionClass HLAinteractionRoot.I", "'transportation'"],
    );
    expect_invalid(
        &interactions(&interaction_class(
            "I",
            "HLAreliable",
            "Receive",
            "<parameter><dataType>X</dataType></parameter>",
        )),
        &["'name'"],
    );
    expect_invalid(
        "<transportations><transportation><name>T</name></transportation></transportations>",
        &["transportation T", "'reliable'"],
    );
    expect_invalid(
        "<updateRates><updateRate><name>R</name></updateRate></updateRates>",
        &["updateRate R", "'rate'"],
    );
    expect_invalid("<dimensions><dimension><upperBound>3</upperBound></dimension></dimensions>", &["'name'"]);
    expect_invalid(
        "<dataTypes><referenceDataTypes><referenceDataType><name>Ref</name>\
         <representation>HLAunicodeString</representation></referenceDataType></referenceDataTypes></dataTypes>",
        &["dataType Ref", "'referenceClass'"],
    );
    expect_invalid(
        "<dataTypes><enumeratedDataTypes><enumeratedData><name>E</name><enumerator><value>1</value></enumerator>\
         </enumeratedData></enumeratedDataTypes></dataTypes>",
        &["dataType E", "'name'"],
    );
    expect_invalid(
        &objects(&object_class("A", "<directedInteraction><sharing>Publish</sharing></directedInteraction>")),
        &["'name'"],
    );
}

#[test]
fn illegal_values_are_invalid() {
    expect_invalid(
        &objects("<objectClass><name>A</name><sharing>Both</sharing></objectClass>"),
        &["objectClass HLAobjectRoot.A", "'sharing'", "'Both'", "PublishSubscribe"],
    );
    expect_invalid(
        &objects(&object_class("A", &attribute("X", "HLAreliable", "Sometimes"))),
        &["attribute HLAobjectRoot.A.X", "'order'", "'Sometimes'", "Receive, TimeStamp"],
    );
    expect_invalid(
        &objects(&object_class(
            "A",
            "<attribute><name>X</name><updateType>Often</updateType><transportation>HLAreliable</transportation>\
             <order>Receive</order></attribute>",
        )),
        &["'updateType'", "'Often'"],
    );
    expect_invalid(
        &objects(&object_class(
            "A",
            "<attribute><name>X</name><ownership>Mine</ownership><transportation>HLAreliable</transportation>\
             <order>Receive</order></attribute>",
        )),
        &["'ownership'", "'Mine'"],
    );
    expect_invalid(
        &objects(&object_class(
            "A",
            "<attribute><name>X</name><valueRequired>maybe</valueRequired>\
             <transportation>HLAreliable</transportation><order>Receive</order></attribute>",
        )),
        &["'valueRequired'", "'maybe'"],
    );
    expect_invalid(
        &interactions(&interaction_class("I", "HLAreliable", "receive", "")),
        &["interactionClass HLAinteractionRoot.I", "'receive'"],
    );
    expect_invalid(
        "<transportations><transportation><name>T</name><reliable>Maybe</reliable></transportation></transportations>",
        &["transportation T", "'Maybe'", "Yes, No"],
    );
    for rate in ["fast", "-1", "1e3", "NaN", "inf", "1.2.3", "."] {
        expect_invalid(
            &format!("<updateRates><updateRate><name>R</name><rate>{rate}</rate></updateRate></updateRates>"),
            &["updateRate R", "'rate'"],
        );
    }
    for bound in ["0", "-3", "abc", "1.5", "+4"] {
        expect_invalid(
            &format!("<dimensions>{}</dimensions>", dimension("D", bound, "Excluded")),
            &["dimension D", "'upperBound'"],
        );
    }
    for value in ["[5..2)", "[3..3)", "excluded", "[1..2]", "1..2", "[a)", "[)", "-1"] {
        expect_invalid(
            &format!("<dimensions>{}</dimensions>", dimension("D", "10", value)),
            &["dimension D", "'value'"],
        );
    }
    expect_invalid("<switches><autoProvide isEnabled=\"yes\"/></switches>", &["switch autoProvide", "'yes'"]);
    expect_invalid(
        "<switches><automaticResignAction resignAction=\"Explode\"/></switches>",
        &["switch automaticResignAction", "'Explode'", "CancelThenDeleteThenDivest"],
    );
    expect_invalid(
        "<dataTypes><basicDataRepresentations><basicData><name>B</name><size>big</size></basicData>\
         </basicDataRepresentations></dataTypes>",
        &["dataType B", "'size'"],
    );
    expect_invalid(
        "<dataTypes><basicDataRepresentations><basicData><name>B</name><endian>Middle</endian></basicData>\
         </basicDataRepresentations></dataTypes>",
        &["dataType B", "'endian'", "'Middle'"],
    );
}

#[test]
fn switch_attribute_defaults_follow_the_schema() {
    let module = module(
        "s.xml",
        "<switches><autoProvide/><automaticResignAction/><exceptionReporting isEnabled=\"1\"/>\
         <serviceReporting isEnabled=\"0\"/></switches>",
    );
    assert_eq!(module.switches().get(&Switch::AutoProvide), Some(&SwitchValue::Enabled(false)));
    assert_eq!(
        module.switches().get(&Switch::AutomaticResignAction),
        Some(&SwitchValue::ResignAction(ResignAction::NoAction))
    );
    assert_eq!(module.switches().get(&Switch::ExceptionReporting), Some(&SwitchValue::Enabled(true)));
    assert_eq!(module.switches().get(&Switch::ServiceReporting), Some(&SwitchValue::Enabled(false)));
    assert_eq!(module.switches().len(), 4);
}

#[test]
fn duplicate_names_are_invalid() {
    expect_invalid(
        &objects(&(object_class("A", "") + &object_class("A", ""))),
        &["objectClass HLAobjectRoot.A", "twice"],
    );
    expect_invalid(
        &objects(&object_class(
            "A",
            &(attribute("X", "HLAreliable", "Receive") + &attribute("X", "HLAreliable", "Receive")),
        )),
        &["attribute HLAobjectRoot.A.X", "twice"],
    );
    expect_invalid(
        &objects(&object_class(
            "A",
            &(attribute("X", "HLAreliable", "Receive")
                + &object_class("B", &object_class("C", &attribute("X", "HLAreliable", "Receive")))),
        )),
        &["attribute HLAobjectRoot.A.B.C.X", "superclass"],
    );
    expect_invalid(
        &interactions(
            &(interaction_class("I", "HLAreliable", "Receive", "")
                + &interaction_class("I", "HLAreliable", "Receive", "")),
        ),
        &["interactionClass HLAinteractionRoot.I", "twice"],
    );
    expect_invalid(
        &interactions(&interaction_class("I", "HLAreliable", "Receive", &(parameter("P") + &parameter("P")))),
        &["parameter HLAinteractionRoot.I.P", "twice"],
    );
    expect_invalid(
        &interactions(&interaction_class(
            "I",
            "HLAreliable",
            "Receive",
            &(parameter("P") + &interaction_class("J", "HLAreliable", "Receive", &parameter("P"))),
        )),
        &["parameter HLAinteractionRoot.I.J.P", "superclass"],
    );
    expect_invalid(
        &format!(
            "<dimensions>{}{}</dimensions>",
            dimension("D", "3", "Excluded"),
            dimension("D", "3", "Excluded")
        ),
        &["dimension D", "twice"],
    );
    let transportation = "<transportation><name>T</name><reliable>Yes</reliable></transportation>";
    expect_invalid(
        &format!("<transportations>{transportation}{transportation}</transportations>"),
        &["transportation T", "twice"],
    );
    let rate = "<updateRate><name>R</name><rate>1</rate></updateRate>";
    expect_invalid(&format!("<updateRates>{rate}{rate}</updateRates>"), &["updateRate R", "twice"]);
    expect_invalid(
        "<dataTypes><simpleDataTypes><simpleData><name>N</name></simpleData></simpleDataTypes>\
         <arrayDataTypes><arrayData><name>N</name></arrayData></arrayDataTypes></dataTypes>",
        &["dataType N", "twice", "simple data type", "array data type"],
    );
    expect_invalid(
        "<dataTypes><enumeratedDataTypes><enumeratedData><name>E</name>\
         <enumerator><name>A</name><value>1</value></enumerator><enumerator><name>A</name><value>2</value></enumerator>\
         </enumeratedData></enumeratedDataTypes></dataTypes>",
        &["dataType E", "enumerator 'A'", "twice"],
    );
    expect_invalid(
        "<dataTypes><fixedRecordDataTypes><fixedRecordData><name>F</name>\
         <field><name>A</name></field><field><name>A</name></field></fixedRecordData></fixedRecordDataTypes></dataTypes>",
        &["dataType F", "field 'A'", "twice"],
    );
    expect_invalid(
        &objects(&object_class(
            "A",
            "<directedInteraction><name>I</name></directedInteraction><directedInteraction><name>I</name></directedInteraction>",
        )),
        &["directedInteraction I", "twice"],
    );
    expect_invalid("<switches><autoProvide/><autoProvide/></switches>", &["switch autoProvide", "2 times"]);
    expect_invalid("<dimensions/><dimensions/>", &["'dimensions'", "2 times"]);
    expect_invalid(
        &objects(
            "<objectClass><name>A</name><sharing>Publish</sharing><sharing>Subscribe</sharing></objectClass>",
        ),
        &["objectClass HLAobjectRoot.A", "'sharing'", "2 times"],
    );
}

#[test]
fn class_tree_rules() {
    expect_invalid(
        "<objects><objectClass><name>MyRoot</name><sharing>Neither</sharing></objectClass></objects>",
        &["'MyRoot'", "'HLAobjectRoot'"],
    );
    expect_invalid(
        "<interactions><interactionClass><name>HLAobjectRoot</name></interactionClass></interactions>",
        &["'HLAobjectRoot'", "'HLAinteractionRoot'"],
    );
    expect_invalid(
        "<objects><objectClass><name>HLAobjectRoot</name></objectClass><objectClass><name>HLAobjectRoot</name>\
         </objectClass></objects>",
        &["'objectClass'", "2 times"],
    );
    expect_invalid(&objects(&object_class("A.B", "")), &["'A.B'", "period"]);
    expect_invalid(&objects(&object_class("A B", "")), &["'A B'", "white space"]);
    expect_invalid(
        &interactions(&interaction_class("A.B", "HLAreliable", "Receive", "")),
        &["'A.B'", "period"],
    );

    // Very deep nesting is refused instead of exhausting the stack.
    let depth = 5000;
    let mut deep = String::new();
    for level in 0..depth {
        deep.push_str(&format!("<objectClass><name>C{level}</name><sharing>Neither</sharing>"));
    }
    for _ in 0..depth {
        deep.push_str("</objectClass>");
    }
    expect_invalid(&objects(&deep), &["nested deeper than 128 levels"]);
    let mut deep = String::new();
    for level in 0..depth {
        deep.push_str(&format!("<interactionClass><name>C{level}</name>"));
    }
    for _ in 0..depth {
        deep.push_str("</interactionClass>");
    }
    expect_invalid(&interactions(&deep), &["nested deeper than 128 levels"]);

    // 100 levels are fine and merge.
    let mut nested = String::new();
    for level in 0..100 {
        nested.push_str(&format!("<objectClass><name>C{level}</name><sharing>Neither</sharing>"));
    }
    for _ in 0..100 {
        nested.push_str("</objectClass>");
    }
    let module = module("deep.xml", &objects(&nested));
    let mut fdd = Fdd::with_standard_mim();
    fdd.merge(&[module]).unwrap();
    let deepest = ObjectClassId(fdd.object_classes().len() as u32 - 1);
    assert!(fdd.is_object_subclass_of(deepest, fdd.object_root()));
    assert!(fdd.object_class_name(deepest).unwrap().ends_with(".C98.C99"));
    assert!(fdd.attribute_by_name(deepest, "HLAprivilegeToDeleteObject").is_some());
    assert!(parse_module("again.xml", fdd.to_xml().as_bytes()).is_ok());
}

#[test]
fn foreign_namespaces_and_unknown_elements_are_ignored() {
    let body = "<objects xmlns:x=\"urn:example\"><x:tool version=\"1\"/><objectClass><name>HLAobjectRoot</name>\
                <objectClass><name>A</name><sharing>Publish</sharing><x:objectClass><name>Hidden</name></x:objectClass>\
                <futureElement>ignored</futureElement><semantics>text <![CDATA[<b>&</b>]]> more</semantics>\
                </objectClass></objectClass></objects>";
    let module = module("ns.xml", body);
    let class = &module.object_root().unwrap().subclasses[0];
    assert!(class.subclasses.is_empty());
    assert_eq!(class.semantics.as_deref(), Some("text <b>&</b> more"));
}

// --- 2010 namespace ----------------------------------------------------------------------------------

const MODULE_2010: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<objectModel xmlns="http://standards.ieee.org/IEEE1516-2010">
  <modelIdentification notes="N1"><name>Evolved module</name><type>FOM</type><version>1.0</version></modelIdentification>
  <objects>
    <objectClass><name>HLAobjectRoot</name>
      <objectClass><name>Tank</name><sharing>PublishSubscribe</sharing><semantics>A tank</semantics>
        <attribute><name>Position</name><dataType>Coordinate</dataType><updateType>Periodic</updateType>
          <updateCondition>NA</updateCondition><ownership>NoTransfer</ownership><sharing>PublishSubscribe</sharing>
          <dimensions><dimension>Sector</dimension><dimension>Altitude</dimension></dimensions>
          <transportation>HLAbestEffort</transportation><order>Receive</order></attribute>
        <attribute><name>Fuel</name><dataType>HLAfloat32BE</dataType><updateType>Conditional</updateType>
          <updateCondition>On change</updateCondition><ownership>DivestAcquire</ownership><sharing>Publish</sharing>
          <dimensions><dimension>Sector</dimension></dimensions>
          <transportation>HLAreliable</transportation><order>TimeStamp</order></attribute>
        <attribute><name>Callsign</name><dataType>HLAunicodeString</dataType><updateType>Static</updateType>
          <updateCondition>NA</updateCondition><ownership>NoTransfer</ownership><sharing>PublishSubscribe</sharing>
          <dimensions><dimension>NA</dimension></dimensions>
          <transportation>HLAreliable</transportation><order>Receive</order></attribute>
      </objectClass>
    </objectClass>
  </objects>
  <interactions>
    <interactionClass><name>HLAinteractionRoot</name>
      <interactionClass><name>Fire</name><sharing>PublishSubscribe</sharing>
        <dimensions><dimension>Sector</dimension></dimensions>
        <transportation>HLAreliable</transportation><order>TimeStamp</order>
        <parameter><name>Target</name><dataType>HLAunicodeString</dataType></parameter>
      </interactionClass>
    </interactionClass>
  </interactions>
  <dimensions>
    <dimension><name>Sector</name><dataType>HLAinteger32BE</dataType><upperBound>16</upperBound>
      <normalization>linear</normalization><value>[0..16)</value></dimension>
    <dimension><name>Altitude</name><dataType>NA</dataType><upperBound>100</upperBound>
      <normalization>NA</normalization><value>Excluded</value></dimension>
  </dimensions>
  <time>
    <timeStamp><dataType>HLAfloat64Time</dataType><semantics>seconds</semantics></timeStamp>
    <lookahead><dataType>HLAfloat64Time</dataType><semantics>seconds</semantics></lookahead>
  </time>
  <switches>
    <autoProvide isEnabled="true"/>
    <conveyRegionDesignatorSets isEnabled="false"/>
    <conveyProducingFederate isEnabled="true"/>
    <attributeScopeAdvisory isEnabled="false"/>
    <attributeRelevanceAdvisory isEnabled="false"/>
    <objectClassRelevanceAdvisory isEnabled="true"/>
    <interactionRelevanceAdvisory isEnabled="false"/>
    <serviceReporting isEnabled="false"/>
    <exceptionReporting isEnabled="false"/>
    <delaySubscriptionEvaluation isEnabled="false"/>
    <automaticResignAction resignAction="CancelThenDeleteThenDivest"/>
  </switches>
  <dataTypes>
    <fixedRecordDataTypes>
      <fixedRecordData><name>Coordinate</name><encoding>HLAfixedRecord</encoding>
        <field><name>X</name><dataType>HLAfloat64BE</dataType></field>
        <field><name>Y</name><dataType>HLAfloat64BE</dataType></field>
      </fixedRecordData>
    </fixedRecordDataTypes>
  </dataTypes>
</objectModel>
"#;

#[test]
fn module_in_the_2010_namespace_is_mapped_to_the_2025_model() {
    let module = parse_module("evolved.xml", MODULE_2010.as_bytes()).expect("2010 documents are accepted");
    assert_eq!(module.version(), OmtVersion::Hla2010);
    assert_eq!(module.version().namespace(), NAMESPACE_2010);
    assert_eq!(module.identification().name.as_deref(), Some("Evolved module"));

    // Dimensions listed per attribute become the dimensions of the class.
    let tank = &module.object_root().unwrap().subclasses[0];
    assert_eq!(tank.dimensions, ["Sector", "Altitude"]);
    assert_eq!(tank.attributes.len(), 3);
    assert_eq!(tank.attributes[0].value_required, None);
    // The single dimension data type becomes the list of input data types.
    assert_eq!(module.dimensions()[0].input_data_types, ["HLAinteger32BE"]);
    assert_eq!(module.dimensions()[1].input_data_types, ["NA"]);
    // timeStamp / lookahead are logicalTime / logicalTimeInterval.
    assert_eq!(module.time().logical_time.as_deref(), Some("HLAfloat64Time"));
    assert_eq!(module.time().logical_time_interval.as_deref(), Some("HLAfloat64Time"));
    // The older switch set: conveyProducingFederate no longer exists and is dropped.
    assert_eq!(module.switches().len(), 10);
    assert_eq!(
        module.switches().get(&Switch::AutomaticResignAction),
        Some(&SwitchValue::ResignAction(ResignAction::CancelThenDeleteThenDivest))
    );
    assert!(!module.switches().contains_key(&Switch::NonRegulatedGrant));

    let mut fdd = Fdd::with_standard_mim();
    let report = fdd.merge(&[module]).expect("it merges on the 2025 MIM");
    assert!(report.modules[0].contributed);
    let tank = fdd.object_class_by_name("Tank").unwrap();
    let sector = fdd.dimension_by_name("Sector").unwrap();
    let altitude = fdd.dimension_by_name("Altitude").unwrap();
    assert_eq!(
        fdd.object_class_dimensions(tank).unwrap().iter().copied().collect::<Vec<_>>(),
        [sector, altitude]
    );
    let fire = fdd.interaction_class_by_name("Fire").unwrap();
    assert!(fdd.interaction_class_dimensions(fire).unwrap().contains(&sector));
    assert!(fdd.switches().auto_provide && fdd.switches().object_class_relevance_advisory);
    assert_eq!(fdd.switches().automatic_resign_action, ResignAction::CancelThenDeleteThenDivest);
    assert!(!fdd.switches().non_regulated_grant);
    assert_eq!(fdd.time().logical_time.as_deref(), Some("HLAfloat64Time"));

    // The current FDD is written in the 2025 form and reads back with the same tables.
    let xml = fdd.to_xml();
    assert!(xml.contains(NAMESPACE_2025) && !xml.contains(NAMESPACE_2010));
    let mut again = Fdd::with_standard_mim();
    again.merge(&[parse_module("current.xml", xml.as_bytes()).unwrap()]).unwrap();
    assert_same_tables(&fdd, &again);

    // Elements of the 2025 form are not looked for in a 2010 document and vice versa.
    let as_2025 = MODULE_2010.replace("IEEE1516-2010", "IEEE1516-2025");
    let module = parse_module("relabelled.xml", as_2025.as_bytes()).unwrap();
    assert!(module.object_root().unwrap().subclasses[0].dimensions.is_empty());
    assert_eq!(module.time(), &TimeTypes::default());
}

// --- MIM flavoured errors, files ---------------------------------------------------------------------

#[test]
fn mim_errors_map_to_mim_exceptions() {
    let error = parse_mim("HLAstandardMIM", STANDARD_MIM_XML).unwrap_err();
    assert_eq!(error, FomError::DesignatorIsHlaStandardMim);
    assert_eq!(error.kind(), ExceptionKind::DesignatorIsHLAstandardMIM);
    assert_eq!(error.designator(), "HLAstandardMIM");

    let error = parse_mim("mim.xml", b"garbage").unwrap_err();
    assert_eq!(error.kind(), ExceptionKind::ErrorReadingMIM);
    assert!(error.to_string().contains("MIM 'mim.xml'"), "{error}");
    let error = parse_mim("mim.xml", b"<objectModel/>").unwrap_err();
    assert_eq!(error.kind(), ExceptionKind::InvalidMIM);
    assert!(parse_mim("mim.xml", STANDARD_MIM_XML).is_ok());

    // into_mim relabels every FOM error; there is no "inconsistent MIM".
    let could_not_open = FomError::CouldNotOpen {
        role: ModuleRole::Fom,
        designator: "http://example.org/fom.xml".into(),
        reason: "404".into(),
    };
    assert_eq!(could_not_open.kind(), ExceptionKind::CouldNotOpenFOM);
    assert_eq!(could_not_open.clone().into_mim().kind(), ExceptionKind::CouldNotOpenMIM);
    let inconsistent =
        FomError::Inconsistent { designator: "m".into(), path: "p".into(), reason: "r".into() };
    assert_eq!(inconsistent.kind(), ExceptionKind::InconsistentFOM);
    assert_eq!(inconsistent.into_mim().kind(), ExceptionKind::InvalidMIM);

    let rti_error: microrti_core::RtiError = could_not_open.into();
    assert_eq!(rti_error.name(), "CouldNotOpenFOM");
}

#[test]
fn modules_can_be_read_from_files() {
    let path = format!("{}/../../fom/RestaurantFOMmodule-2025.xml", env!("CARGO_MANIFEST_DIR"));
    let module = read_module_file(&path).expect("the sample file is readable");
    assert_eq!(module.designator(), path);
    assert_eq!(module.content(), fom_file("RestaurantFOMmodule-2025.xml").as_slice());

    let missing = format!("{}/../../fom/NoSuchModule.xml", env!("CARGO_MANIFEST_DIR"));
    let error = read_module_file(&missing).unwrap_err();
    assert_eq!(error.kind(), ExceptionKind::CouldNotOpenFOM);
    assert!(error.to_string().contains("NoSuchModule.xml"));
    assert_eq!(error.clone().into_mim().kind(), ExceptionKind::CouldNotOpenMIM);

    // A schema file is XML but not an object model.
    let schema = format!("{}/../../fom/IEEE1516-DIF-2025.xsd", env!("CARGO_MANIFEST_DIR"));
    assert_eq!(read_module_file(&schema).unwrap_err().kind(), ExceptionKind::InvalidFOM);
}

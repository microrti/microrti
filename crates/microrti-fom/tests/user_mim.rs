//! User-supplied MIMs (4.5): designator rule, completeness against the standard MIM, MIM exceptions.

use crate::common;

use common::*;
use microrti_core::ExceptionKind;
use microrti_fom::*;

fn standard_mim_text() -> String {
    String::from_utf8(STANDARD_MIM_XML.to_vec()).expect("the standard MIM is UTF-8")
}

#[test]
fn designator_of_a_user_mim_must_not_be_the_standard_one() {
    let module =
        parse_module("HLAstandardMIM", STANDARD_MIM_XML).expect("parse_module does not judge designators");
    let error = Fdd::with_mim(module.clone()).unwrap_err();
    assert_eq!(error, FomError::DesignatorIsHlaStandardMim);
    assert_eq!(error.kind(), ExceptionKind::DesignatorIsHLAstandardMIM);
    let error = Fdd::create(Some(module), &[restaurant()]).unwrap_err();
    assert_eq!(error.kind(), ExceptionKind::DesignatorIsHLAstandardMIM);
}

#[test]
fn user_mim_with_additions_is_accepted() {
    // The standard MIM plus an extra MOM-like object class, interaction class, dimension and switch.
    let extended = standard_mim_text()
        .replacen(
            "<name>HLAmanager</name>",
            "<name>HLAmanager</name><objectClass><name>Site</name><sharing>Publish</sharing>\
             <attribute><name>SiteName</name><dataType>HLAunicodeString</dataType>\
             <transportation>HLAreliable</transportation><order>Receive</order></attribute></objectClass>",
            1,
        )
        .replacen(
            "<transportations>",
            "<switches><exceptionReporting isEnabled=\"true\"/></switches><transportations>",
            1,
        );
    // The first HLAmanager in the document is the object class.
    let module = parse_mim("SiteMIM.xml", extended.as_bytes()).expect("the extended MIM parses");
    let fdd = Fdd::with_mim(module.clone()).expect("the extended MIM is accepted");
    assert_eq!(fdd.mim_designator(), "SiteMIM.xml");
    let mim = fdd.mim().unwrap();
    assert!(mim.is_mim);
    assert_eq!(mim.content, extended.as_bytes());
    assert_eq!(fdd.modules().len(), 1);
    assert!(fdd.contributing_module_designators().is_empty(), "the MIM is not a FOM module");
    assert_eq!(fdd.object_classes().len(), 5);
    let site = fdd.object_class_by_name("HLAmanager.Site").expect("the added class");
    assert!(fdd.attribute_by_name(site, "SiteName").is_some());
    assert!(fdd.switches().exception_reporting);
    assert!(fdd.is_switch_specified(Switch::ExceptionReporting));
    assert!(!fdd.switches_final(), "the switches stay open until the Create modules are merged");

    // Document order still decides the ids: Site was inserted before HLAfederate.
    assert_eq!(fdd.object_class_name(ObjectClassId(2)), Some("HLAobjectRoot.HLAmanager.Site"));
    assert_eq!(fdd.object_class_name(ObjectClassId(3)), Some("HLAobjectRoot.HLAmanager.HLAfederate"));
    assert_eq!(Fdd::with_mim(module.clone()).unwrap(), fdd, "deterministic");

    // FOM modules merge on top; a module may not contradict a switch of the MIM.
    let (created, report) =
        Fdd::create(Some(module.clone()), &[restaurant()]).expect("create with a user MIM");
    assert!(report.modules[0].contributed);
    assert!(created.switches().exception_reporting && created.switches().auto_provide);
    assert_eq!(created.contributing_module_designators(), ["RestaurantFOMmodule-2025.xml"]);
    let contradicting =
        common::module("c.xml", "<switches><exceptionReporting isEnabled=\"false\"/></switches>");
    let error = Fdd::create(Some(module), &[contradicting]).unwrap_err();
    assert_eq!(error.kind(), ExceptionKind::InconsistentFOM);
}

#[test]
fn user_mim_that_lacks_standard_content_is_invalid() {
    // A syntactically fine module that defines only the two roots.
    let body = "<objects><objectClass><name>HLAobjectRoot</name><sharing>Neither</sharing></objectClass></objects>\
                <interactions><interactionClass><name>HLAinteractionRoot</name><sharing>Neither</sharing>\
                <transportation>HLAreliable</transportation><order>TimeStamp</order></interactionClass></interactions>\
                <transportations><transportation><name>HLAreliable</name><reliable>Yes</reliable></transportation>\
                </transportations>";
    let tiny = module("tiny-mim.xml", body);
    let error = Fdd::with_mim(tiny.clone()).unwrap_err();
    assert_eq!(error.kind(), ExceptionKind::InvalidMIM);
    assert!(matches!(error, FomError::Invalid { role: ModuleRole::Mim, .. }));
    let message = error.to_string();
    assert!(message.contains("tiny-mim.xml"), "{message}");
    assert!(message.contains("HLAbestEffort"), "the first missing definition is named: {message}");
    assert!(message.contains("standard MIM"), "{message}");
    assert_eq!(Fdd::create(Some(tiny), &[restaurant()]).unwrap_err().kind(), ExceptionKind::InvalidMIM);

    // One attribute removed from the standard MIM.
    let text = standard_mim_text();
    let start = text.find("<attribute>").expect("first attribute");
    let end =
        text[start..].find("</attribute>").expect("end of first attribute") + start + "</attribute>".len();
    let without_privilege = format!("{}{}", &text[..start], &text[end..]);
    let module = parse_module("no-privilege.xml", without_privilege.as_bytes()).unwrap();
    let error = Fdd::with_mim(module).unwrap_err();
    assert_eq!(error.kind(), ExceptionKind::InvalidMIM);
    assert!(error.to_string().contains("HLAobjectRoot.HLAprivilegeToDeleteObject"), "{error}");

    // One enumerator removed from a standard data type.
    let needle = "<name>HLAtrue</name>";
    let start = text[..text.find(needle).expect("HLAtrue")].rfind("<enumerator>").unwrap();
    let end = text[start..].find("</enumerator>").unwrap() + start + "</enumerator>".len();
    let without_true = format!("{}{}", &text[..start], &text[end..]);
    let module = parse_module("no-true.xml", without_true.as_bytes()).unwrap();
    let error = Fdd::with_mim(module).unwrap_err();
    assert_eq!(error.kind(), ExceptionKind::InvalidMIM);
    assert!(error.to_string().contains("HLAboolean"), "{error}");

    // An empty object model.
    let error = Fdd::with_mim(module_empty()).unwrap_err();
    assert_eq!(error.kind(), ExceptionKind::InvalidMIM);
}

fn module_empty() -> FomModule {
    module("empty-mim.xml", "")
}

#[test]
fn user_mim_that_contradicts_the_standard_mim_is_invalid() {
    let text = standard_mim_text();
    // HLAprivilegeToDeleteObject is the first attribute; give it another order type.
    let changed_order = text.replacen("<order>TimeStamp</order>", "<order>Receive</order>", 1);
    assert_ne!(changed_order, text);
    let error = Fdd::with_mim(parse_module("order.xml", changed_order.as_bytes()).unwrap()).unwrap_err();
    assert_eq!(error.kind(), ExceptionKind::InvalidMIM);
    let message = error.to_string();
    assert!(message.contains("order.xml") && message.contains("HLAprivilegeToDeleteObject"), "{message}");
    assert!(message.contains("'TimeStamp'") && message.contains("'Receive'"), "{message}");

    let changed_reliability = text.replacen("<reliable>No</reliable>", "<reliable>Yes</reliable>", 1);
    let error = Fdd::with_mim(parse_module("rel.xml", changed_reliability.as_bytes()).unwrap()).unwrap_err();
    assert_eq!(error.kind(), ExceptionKind::InvalidMIM);
    assert!(error.to_string().contains("transportation HLAbestEffort"), "{error}");

    let changed_bound = text.replacen("<upperBound>7</upperBound>", "<upperBound>8</upperBound>", 1);
    let error = Fdd::with_mim(parse_module("bound.xml", changed_bound.as_bytes()).unwrap()).unwrap_err();
    assert_eq!(error.kind(), ExceptionKind::InvalidMIM);
    assert!(error.to_string().contains("dimension HLAserviceGroup"), "{error}");
}

#[test]
fn user_mim_that_is_inconsistent_in_itself_is_invalid() {
    // A reference to a transportation type that the MIM does not define.
    let text = standard_mim_text().replacen(
        "<transportation>HLAreliable</transportation>",
        "<transportation>HLAmissing</transportation>",
        1,
    );
    let error = Fdd::with_mim(parse_module("dangling.xml", text.as_bytes()).unwrap()).unwrap_err();
    assert_eq!(error.kind(), ExceptionKind::InvalidMIM);
    assert!(error.to_string().contains("'HLAmissing'"), "{error}");
    assert!(error.to_string().contains("MIM 'dangling.xml'"), "{error}");
}

//! Against the real RPR FOM 2.0 modules, which are not in this repository: the directory named by the
//! environment variable `MICRORTI_RPR_FOM_DIR` holds them (RPR-Foundation_v2.0.xml, RPR-Base_v2.0.xml...).
//!
//! ```text
//! MICRORTI_RPR_FOM_DIR=/path/to/RPR-FOM-v2.0 \
//!     cargo test -p microrti-dis-gateway --test integration rpr_fom:: -- --ignored
//! ```
//!
//! The first test checks that the datatypes of the attributes and parameters the gateway writes have, in
//! the FOM, the layout its encoders produce. The second runs the gateway with the modules.

use std::collections::BTreeMap;
use std::path::PathBuf;

use microrti_dis_gateway::dis::mapping;
use microrti_dis_gateway::dis::pdu::Body;
use microrti_dis_gateway::dis::wire::EntityId;
use microrti_dis_gateway::rpr::{EntityAttributes, ObjectClass, attr};

use crate::common::{Harness, ground_vehicle};
use crate::entities::aircraft;

fn modules() -> Vec<PathBuf> {
    let directory =
        std::env::var_os("MICRORTI_RPR_FOM_DIR").expect("MICRORTI_RPR_FOM_DIR names the RPR FOM 2.0 modules");
    let mut files: Vec<PathBuf> = std::fs::read_dir(directory)
        .expect("read MICRORTI_RPR_FOM_DIR")
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.extension().is_some_and(|extension| extension == "xml"))
        .collect();
    files.sort();
    assert!(!files.is_empty(), "no XML module in MICRORTI_RPR_FOM_DIR");
    files
}

/// The datatypes of the modules, reduced to what decides their octets.
#[derive(Default)]
struct Datatypes {
    /// Simple and enumerated datatypes: their representation.
    representation: BTreeMap<String, String>,
    /// Fixed records: field datatypes in order.
    records: BTreeMap<String, Vec<String>>,
    /// Arrays: encoding, element datatype, cardinality.
    arrays: BTreeMap<String, (String, String, String)>,
    /// Variant records: discriminant datatype, alternatives by enumerator name.
    variants: BTreeMap<String, (String, BTreeMap<String, String>)>,
    /// Enumerators: value by enumerated datatype and enumerator name.
    enumerators: BTreeMap<(String, String), String>,
    /// Basic datatypes: size and endianness.
    basic: BTreeMap<String, (String, String)>,
    /// Attribute datatypes by class short name and attribute name.
    attributes: BTreeMap<(String, String), String>,
    /// Parameter datatypes by interaction class short name and parameter name.
    parameters: BTreeMap<(String, String), String>,
}

fn child<'a>(node: roxmltree::Node<'a, 'a>, name: &str) -> Option<String> {
    node.children()
        .find(|c| c.tag_name().name() == name)
        .and_then(|c| c.text())
        .map(|text| text.trim().to_owned())
}

fn load() -> Datatypes {
    let mut types = Datatypes::default();
    for path in modules() {
        let text = std::fs::read_to_string(&path).expect("read a module");
        let document = roxmltree::Document::parse(&text).expect("parse a module");
        for node in document.descendants() {
            let Some(name) = child(node, "name") else { continue };
            match node.tag_name().name() {
                "basicData" => {
                    types.basic.insert(
                        name,
                        (child(node, "size").unwrap_or_default(), child(node, "endian").unwrap_or_default()),
                    );
                }
                "simpleData" | "enumeratedData" => {
                    types
                        .representation
                        .insert(name.clone(), child(node, "representation").unwrap_or_default());
                    for enumerator in node.children().filter(|c| c.tag_name().name() == "enumerator") {
                        let key = (name.clone(), child(enumerator, "name").unwrap_or_default());
                        types.enumerators.insert(key, child(enumerator, "value").unwrap_or_default());
                    }
                }
                "arrayData" => {
                    let array = (
                        child(node, "encoding").unwrap_or_default(),
                        child(node, "dataType").unwrap_or_default(),
                        child(node, "cardinality").unwrap_or_default(),
                    );
                    types.arrays.insert(name, array);
                }
                "fixedRecordData" => {
                    let fields = node
                        .children()
                        .filter(|c| c.tag_name().name() == "field")
                        .map(|field| child(field, "dataType").unwrap_or_default())
                        .collect();
                    types.records.insert(name, fields);
                }
                "variantRecordData" => {
                    let alternatives = node
                        .children()
                        .filter(|c| c.tag_name().name() == "alternative")
                        .map(|a| {
                            (
                                child(a, "enumerator").unwrap_or_default(),
                                child(a, "dataType").unwrap_or_default(),
                            )
                        })
                        .collect();
                    types.variants.insert(name, (child(node, "dataType").unwrap_or_default(), alternatives));
                }
                "objectClass" => {
                    for attribute in node.children().filter(|c| c.tag_name().name() == "attribute") {
                        let key = (name.clone(), child(attribute, "name").unwrap_or_default());
                        types.attributes.insert(key, child(attribute, "dataType").unwrap_or_default());
                    }
                }
                "interactionClass" => {
                    for parameter in node.children().filter(|c| c.tag_name().name() == "parameter") {
                        let key = (name.clone(), child(parameter, "name").unwrap_or_default());
                        types.parameters.insert(key, child(parameter, "dataType").unwrap_or_default());
                    }
                }
                _ => {}
            }
        }
    }
    types
}

impl Datatypes {
    /// The octet layout of a datatype as a list of basic representations; arrays and variant records
    /// appear as `array(<encoding> of <element layout>)` and `variant(<name>)`.
    fn layout(&self, name: &str) -> Vec<String> {
        // The basic and simple datatypes of the standard MIM, which the RPR modules use without defining.
        const STANDARD: [&str; 9] = [
            "HLAoctet",
            "HLAoctetPairBE",
            "HLAinteger16BE",
            "HLAinteger32BE",
            "HLAinteger64BE",
            "HLAfloat32BE",
            "HLAfloat64BE",
            "HLAASCIIchar",
            "HLAunicodeChar",
        ];
        if self.basic.contains_key(name) || STANDARD.contains(&name) {
            return vec![name.to_owned()];
        }
        if let Some(representation) = self.representation.get(name) {
            return self.layout(representation);
        }
        if let Some(fields) = self.records.get(name) {
            return fields.iter().flat_map(|field| self.layout(field)).collect();
        }
        if let Some((encoding, element, cardinality)) = self.arrays.get(name) {
            if encoding == "HLAfixedArray" {
                let count: usize = cardinality.parse().unwrap_or(0);
                return (0..count).flat_map(|_| self.layout(element)).collect();
            }
            return vec![format!("array({encoding} of {})", self.layout(element).join(" "))];
        }
        if self.variants.contains_key(name) {
            return vec![format!("variant({name})")];
        }
        vec![format!("unknown({name})")]
    }

    fn attribute(&self, class: &str, attribute: &str) -> Vec<String> {
        let datatype = self.attributes.get(&(class.to_owned(), attribute.to_owned()));
        self.layout(datatype.unwrap_or_else(|| panic!("no attribute {class}.{attribute}")))
    }

    fn parameter(&self, class: &str, parameter: &str) -> Vec<String> {
        let datatype = self.parameters.get(&(class.to_owned(), parameter.to_owned()));
        self.layout(datatype.unwrap_or_else(|| panic!("no parameter {class}.{parameter}")))
    }

    /// The alternatives of a variant record by discriminant value, as layouts.
    fn alternatives(&self, name: &str) -> (Vec<String>, BTreeMap<u32, Vec<String>>) {
        let (discriminant, alternatives) =
            self.variants.get(name).unwrap_or_else(|| panic!("no variant {name}"));
        let by_value = alternatives
            .iter()
            .map(|(enumerator, datatype)| {
                let value =
                    self.enumerators.get(&(discriminant.clone(), enumerator.clone())).expect("enumerator");
                (value.parse().expect("a number"), self.layout(datatype))
            })
            .collect();
        (self.layout(discriminant), by_value)
    }
}

fn repeat(item: &str, count: usize) -> Vec<String> {
    vec![item.to_owned(); count]
}

fn list(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| (*item).to_owned()).collect()
}

const U8: &str = "HLAoctet";
const U16: &str = "RPRunsignedInteger16BE";
const U32: &str = "RPRunsignedInteger32BE";
const U64: &str = "RPRunsignedInteger64BE";
const F32: &str = "HLAfloat32BE";
const F64: &str = "HLAfloat64BE";
const NAME: &str = "array(RPRnullTerminatedArray of HLAASCIIchar)";

#[test]
#[ignore = "needs the RPR FOM 2.0 modules: set MICRORTI_RPR_FOM_DIR, run with --ignored"]
fn the_rpr_datatypes_have_the_layouts_the_gateway_encodes() {
    let types = load();
    for (name, size) in [("RPRunsignedInteger8BE", "8"), (U16, "16"), (U32, "32"), (U64, "64")] {
        let (actual, endian) = &types.basic[name];
        assert_eq!((actual.as_str(), endian.as_str()), (size, "Big"), "{name}");
    }
    let vector = repeat(F32, 3);
    let entity_type = list(&[U8, U8, U16, U8, U8, U8, U8]);
    let spatial_base = [repeat(F64, 3), list(&[U8]), vector.clone()].concat();

    // BaseEntity, PhysicalEntity, Platform, Lifeform.
    assert_eq!(types.attribute("BaseEntity", "EntityIdentifier"), repeat(U16, 3));
    assert_eq!(types.attribute("BaseEntity", "EntityType"), entity_type);
    assert_eq!(types.attribute("PhysicalEntity", "AlternateEntityType"), entity_type);
    assert_eq!(types.attribute("PhysicalEntity", "ForceIdentifier"), list(&[U8]));
    assert_eq!(types.attribute("PhysicalEntity", "Marking"), repeat(U8, 12));
    for attribute in ["DamageState", "CamouflageType", "TrailingEffectsCode"] {
        assert_eq!(types.attribute("PhysicalEntity", attribute), list(&[U32]), "{attribute}");
    }
    assert_eq!(types.attribute("Platform", "HatchState"), list(&[U32]));
    for attribute in ["StanceCode", "PrimaryWeaponState", "SecondaryWeaponState", "ComplianceState"] {
        assert_eq!(types.attribute("Lifeform", attribute), list(&[U32]), "{attribute}");
    }
    for flag in microrti_dis_gateway::rpr::Flag::ALL {
        let attribute = flag.attribute();
        assert_eq!(types.attribute(attribute.class.short_name(), attribute.name), list(&[U8]), "{attribute}");
    }
    assert_eq!(types.attribute("BaseEntity", "Spatial"), ["variant(SpatialVariantStruct)"]);
    let (discriminant, spatial) = types.alternatives("SpatialVariantStruct");
    assert_eq!(discriminant, [U8]);
    let shapes = [
        (1, vec![]),
        (2, vec![vector.clone()]),
        (3, vec![vector.clone(), vector.clone()]),
        (4, vec![vector.clone(), vector.clone(), vector.clone()]),
        (5, vec![vector.clone(), vector.clone()]),
    ];
    for (algorithm, extra) in shapes {
        let expected = [spatial_base.clone(), extra.concat()].concat();
        assert_eq!(spatial[&algorithm], expected, "dead reckoning algorithm {algorithm}");
    }
    for algorithm in 2..=5 {
        assert_eq!(spatial[&(algorithm + 4)], spatial[&algorithm], "the body-axis twin of {algorithm}");
    }
    assert!(!spatial.contains_key(&0), "no alternative for Other");
    let parts = types.attribute("PhysicalEntity", "ArticulatedParametersArray");
    assert_eq!(
        parts,
        ["array(RPRlengthlessArray of HLAoctet RPRunsignedInteger16BE variant(ParameterValueVariantStruct))"]
    );
    let (discriminant, values) = types.alternatives("ParameterValueVariantStruct");
    assert_eq!(discriminant, [U32]);
    assert_eq!(values[&0], list(&[U32, U32, F32]));
    assert_eq!(values[&1], [list(&[U32]), entity_type.clone()].concat());

    // Radios.
    assert_eq!(types.attribute("EmbeddedSystem", "EntityIdentifier"), repeat(U16, 3));
    assert_eq!(types.attribute("EmbeddedSystem", "HostObjectIdentifier"), [NAME]);
    assert_eq!(types.attribute("EmbeddedSystem", "RelativePosition"), vector);
    for (attribute, layout) in [
        ("CryptographicMode", list(&[U32])),
        ("CryptoSystem", list(&[U16])),
        ("EncryptionKeyIdentifier", list(&[U16])),
        ("Frequency", list(&[U64])),
        ("FrequencyBandwidth", list(&[F32])),
        ("RadioIndex", list(&[U16])),
        ("RadioInputSource", list(&[U8])),
        ("RadioSystemType", list(&[U8, U8, U16, U8, U8, U16])),
        ("RFModulationSystemType", list(&[U16])),
        ("StreamTag", list(&[U64])),
        ("TimeHopInUse", list(&[U8])),
        ("TransmittedPower", list(&[F32])),
        ("TransmitterOperationalStatus", list(&[U8])),
        ("WorldLocation", repeat(F64, 3)),
    ] {
        assert_eq!(types.attribute("RadioTransmitter", attribute), layout, "RadioTransmitter.{attribute}");
    }
    let (discriminant, modulation) = types.alternatives("RFModulationTypeVariantStruct");
    assert_eq!(discriminant, [U16]);
    assert_eq!(modulation.keys().copied().collect::<Vec<_>>(), [1, 2, 3, 4, 5, 6]);
    assert!(modulation.values().all(|layout| layout == &list(&[U16])));
    let (discriminant, spread) = types.alternatives("SpreadSpectrumVariantStruct");
    assert_eq!(discriminant, [U16]);
    assert_eq!(
        spread[&1],
        list(&["HLAinteger16BE", "HLAinteger16BE", "HLAinteger16BE", "HLAinteger16BE", "HLAinteger32BE"])
    );
    let (discriminant, patterns) = types.alternatives("AntennaPatternVariantStruct");
    assert_eq!(discriminant, [U32]);
    assert_eq!(patterns[&1], [vector.clone(), list(&[F32, F32, U8, F32, F32, F32])].concat());
    for (attribute, layout) in [
        ("RadioIndex", list(&[U16])),
        ("ReceivedPower", list(&[F32])),
        ("ReceivedTransmitterIdentifier", list(&[NAME])),
        ("ReceiverOperationalStatus", list(&[U16])),
    ] {
        assert_eq!(types.attribute("RadioReceiver", attribute), layout, "RadioReceiver.{attribute}");
    }

    // Interactions.
    let event = list(&[U16, NAME]);
    for (parameter, layout) in [
        ("EventIdentifier", event.clone()),
        ("FireControlSolutionRange", list(&[F32])),
        ("FireMissionIndex", list(&[U32])),
        ("FiringLocation", repeat(F64, 3)),
        ("FiringObjectIdentifier", list(&[NAME])),
        ("FuseType", list(&[U16])),
        ("InitialVelocityVector", vector.clone()),
        ("MunitionObjectIdentifier", list(&[NAME])),
        ("MunitionType", entity_type.clone()),
        ("QuantityFired", list(&[U16])),
        ("RateOfFire", list(&[U16])),
        ("TargetObjectIdentifier", list(&[NAME])),
        ("WarheadType", list(&[U16])),
    ] {
        assert_eq!(types.parameter("WeaponFire", parameter), layout, "WeaponFire.{parameter}");
    }
    assert_eq!(types.parameter("MunitionDetonation", "ArticulatedPartData"), parts);
    assert_eq!(types.parameter("MunitionDetonation", "DetonationResultCode"), list(&[U8]));
    assert_eq!(types.parameter("MunitionDetonation", "RelativeDetonationLocation"), vector);
    assert_eq!(types.parameter("MunitionDetonation", "FinalVelocityVector"), vector);
    assert_eq!(
        types.parameter("EncodedAudioRadioSignal", "AudioData"),
        list(&[U64, U32, U32, U16, U32, "array(RPRlengthlessArray of HLAoctet)"])
    );
    for class in ["RawBinaryRadioSignal", "ApplicationSpecificRadioSignal"] {
        assert_eq!(types.parameter(class, "HostRadioIndex"), [NAME]);
        assert_eq!(types.parameter(class, "DataRate"), list(&[U32]));
        assert_eq!(types.parameter(class, "SignalDataLength"), list(&[U16]));
        assert_eq!(types.parameter(class, "SignalData"), ["array(RPRlengthlessArray of HLAoctet)"]);
        assert_eq!(types.parameter(class, "TacticalDataLinkType"), list(&[U16]));
        assert_eq!(types.parameter(class, "TDLMessageCount"), list(&[U16]));
    }
    assert_eq!(types.parameter("ApplicationSpecificRadioSignal", "UserProtocolID"), list(&[U32]));
    for parameter in ["DatabaseIndex", "Duration", "StartOffset"] {
        assert_eq!(types.parameter("DatabaseIndexRadioSignal", parameter), list(&[U32]), "{parameter}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs the RPR FOM 2.0 modules: set MICRORTI_RPR_FOM_DIR, run with --ignored"]
async fn the_gateway_runs_on_the_rpr_fom_modules() {
    let files: Vec<String> = modules().iter().map(|path| path.display().to_string()).collect();
    let harness = Harness::start(|config| config.hla.fom_modules = files).await;
    // The test federate fails if any class, attribute or parameter the gateway uses is missing.
    let federate = harness.federate();
    let state = ground_vehicle(EntityId::new(10, 20, 30));
    harness.send(&Body::EntityState(state.clone()), 6).await;
    let (object, class) = federate.discovered("dis.10.20.30").expect("discovered");
    assert_eq!(class, ObjectClass::GroundVehicle);
    let values = federate.reflected_with(&object, class, attr::SPATIAL).expect("reflected");
    let (attributes, issues) = EntityAttributes::decode(&values);
    assert!(issues.is_empty());
    assert_eq!(mapping::entity_state(&attributes, false), Some(state));
    federate.register(ObjectClass::Aircraft, &aircraft(50.0).encode(ObjectClass::Aircraft));
    harness
        .receive(|pdu, _| matches!(&pdu.body, Body::EntityState(s) if s.entity_id == EntityId::new(5, 6, 7)))
        .await
        .expect("the federation entity reaches DIS");
    harness.stop().await;
}

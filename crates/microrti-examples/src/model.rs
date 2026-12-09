//! The FOM modules of a federation execution, used to decode and encode attribute and parameter values.
//!
//! The RTI treats values as opaque octets. A tool that wants to show or build them needs the data types
//! of the FOM: [`FomModel`] merges FOM module files with the standard MIM, or reads the current FDD the
//! RTI gives out (MOM attribute `HLAcurrentFDD`, 4.1.4.2), and looks the data type of an attribute or
//! parameter up by class name and attribute or parameter name. Names, not handles: the handles of the
//! RTI are opaque for a federate, the names are what the RTI and the FOM files share.
//!
//! # Text syntax of values
//!
//! On a command line a value is written as JSON, in the shapes the FOM codec reads
//! (`microrti_encoding::fom`), or as plain text:
//!
//! | Data type | Written as | Example |
//! | --- | --- | --- |
//! | integers, floats | a number | `NumberCups=3`, `PayRate=12.5` |
//! | `HLAboolean` | `true` or `false` | `TimelinessOk=true` |
//! | strings | plain text, or a JSON string | `Message=hello`, `Message="42"` |
//! | enumerated | the name or the number of the enumerator | `Flavor=Cola`, `Flavor=101` |
//! | arrays | a JSON array | `Ingredients=["salt","pepper"]` |
//! | fixed records | a JSON object, fields in any order | `TemperatureOk={"EntreeOk":true,"Veggy1Ok":false,"Veggy2Ok":true}` |
//! | variant records | `{"$variant":{"discriminant":{"name":"Trainee"},"value":true}}` | |
//! | opaque octets | `{"$bytes":"0a0b"}` | |
//!
//! Text that is not JSON is taken as a string, and so is JSON that does not fit the data type while the
//! plain text does (`Message=42` for a string parameter). A shell needs quotes around values with
//! spaces, braces or double quotes.

use std::fmt;
use std::path::PathBuf;

use anyhow::{Result, anyhow, bail};
use microrti_encoding::fom::{FomCodec, Value};
use microrti_fom::{Fdd, parse_module, read_module_file};

use microrti_cli::session::hex;

/// A value as a tool shows it: decoded by its FOM data type, or the octets when that is not possible.
#[derive(Clone, Debug, PartialEq)]
pub enum Decoded {
    /// The value, decoded by the data type the FOM gives the attribute or parameter.
    Value(Value),
    /// The octets as received, and why they are not decoded.
    Undecoded {
        /// The octets of the value.
        octets: Vec<u8>,
        /// Why there is no decoded value.
        reason: String,
    },
}

impl Decoded {
    /// The decoded value, if there is one.
    pub fn value(&self) -> Option<&Value> {
        match self {
            Decoded::Value(value) => Some(value),
            Decoded::Undecoded { .. } => None,
        }
    }

    /// The value as JSON, in the shapes of the FOM codec; `{"$raw": "<hex>", "$error": "<reason>"}` for
    /// octets that are not decoded.
    pub fn to_json(&self) -> serde_json::Value {
        match self {
            Decoded::Value(value) => {
                serde_json::to_value(value).unwrap_or_else(|_| serde_json::Value::String(value.to_string()))
            }
            Decoded::Undecoded { octets, reason } => {
                serde_json::json!({ "$raw": hex(octets), "$error": reason })
            }
        }
    }
}

impl fmt::Display for Decoded {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Decoded::Value(value) => write!(f, "{value}"),
            Decoded::Undecoded { octets, reason } => write!(f, "0x{} ({reason})", hex(octets)),
        }
    }
}

/// Reads a value written on a command line: JSON in the shapes of the FOM codec, or else a string.
pub fn parse_value_text(text: &str) -> Value {
    serde_json::from_str::<Value>(text).unwrap_or_else(|_| Value::String(text.to_owned()))
}

/// Splits a `name=value` command line argument at its first equals sign.
pub fn split_assignment(argument: &str) -> Result<(&str, &str)> {
    match argument.split_once('=') {
        Some((name, value)) if !name.trim().is_empty() => Ok((name.trim(), value)),
        _ => bail!("`{argument}` is not of the form NAME=VALUE"),
    }
}

/// Where the data types of a [`FomModel`] come from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    /// FOM modules given to the tool (files or texts), merged with the standard MIM.
    Modules,
    /// The current FDD of a federation execution, as the RTI gives it out (MOM attribute
    /// `HLAcurrentFDD`, 4.1.4.2).
    CurrentFdd,
}

impl Origin {
    /// What the model was made from, as the subject of a sentence.
    pub fn describe(self) -> &'static str {
        match self {
            Origin::Modules => "the FOM modules given",
            Origin::CurrentFdd => "the current FDD of the federation execution",
        }
    }

    /// The start of a sentence saying that something is missing from the model: `the FOM modules given
    /// define no` or `the current FDD of the federation execution defines no`.
    pub fn defines_no(self) -> String {
        match self {
            Origin::Modules => format!("{} define no", self.describe()),
            Origin::CurrentFdd => format!("{} defines no", self.describe()),
        }
    }
}

/// The merged FOM modules of a federation execution with a codec for their data types.
pub struct FomModel {
    fdd: Fdd,
    codec: FomCodec,
    origin: Origin,
}

impl fmt::Debug for FomModel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FomModel").field("modules", &self.fdd.modules().len()).finish()
    }
}

impl FomModel {
    /// Merges parsed FOM modules with the standard MIM. Without modules the model is the MIM alone.
    pub fn from_modules(modules: &[microrti_fom::FomModule]) -> Result<Self> {
        let fdd = if modules.is_empty() {
            Fdd::with_standard_mim()
        } else {
            Fdd::create(None, modules).map_err(|error| anyhow!("the FOM modules cannot be used: {error}"))?.0
        };
        let codec = FomCodec::new(&fdd)
            .map_err(|error| anyhow!("the data types of the FOM modules cannot be used: {error}"))?;
        Ok(FomModel { fdd, codec, origin: Origin::Modules })
    }

    /// Reads and merges FOM module files (OMT DIF XML).
    pub fn from_files(files: &[PathBuf]) -> Result<Self> {
        let mut modules = Vec::with_capacity(files.len());
        for file in files {
            let module = read_module_file(file)
                .map_err(|error| anyhow!("cannot read the FOM module {}: {error}", file.display()))?;
            modules.push(module);
        }
        Self::from_modules(&modules)
    }

    /// A model of one FOM module given as text, named `designator` in error messages.
    pub fn from_content(designator: &str, content: &[u8]) -> Result<Self> {
        let module = parse_module(designator, content)
            .map_err(|error| anyhow!("cannot read the FOM module {designator}: {error}"))?;
        Self::from_modules(&[module])
    }

    /// A model of the current FDD of a federation execution: the XML document the RTI gives as the value
    /// of the MOM attribute `HLAcurrentFDD` (4.1.4.2, Table 8 of 11.6). The document is read as one FOM
    /// module; it holds the MIM it was built with, so merging it with the standard MIM adds nothing.
    pub fn from_current_fdd(document: &str) -> Result<Self> {
        const DESIGNATOR: &str = "HLAcurrentFDD";
        let module = parse_module(DESIGNATOR, document.as_bytes())
            .map_err(|error| anyhow!("the current FDD the RTI gave cannot be read: {error}"))?;
        let mut model = Self::from_modules(&[module])
            .map_err(|error| anyhow!("the current FDD the RTI gave cannot be used: {error:#}"))?;
        model.origin = Origin::CurrentFdd;
        Ok(model)
    }

    /// Where the data types come from.
    pub fn origin(&self) -> Origin {
        self.origin
    }

    /// The merged FDD.
    pub fn fdd(&self) -> &Fdd {
        &self.fdd
    }

    /// The codec of the data types of the FDD.
    pub fn codec(&self) -> &FomCodec {
        &self.codec
    }

    /// Name of the data type of an attribute, by class name (the leading `HLAobjectRoot.` is optional)
    /// and attribute name. `None` when the modules do not define it.
    pub fn attribute_type(&self, class: &str, attribute: &str) -> Option<&str> {
        let class = self.fdd.object_class_by_name(class)?;
        let attribute = self.fdd.attribute_by_name(class, attribute)?;
        self.fdd.attribute(attribute)?.data_type.as_deref()
    }

    /// Name of the data type of a parameter, by interaction class name and parameter name.
    pub fn parameter_type(&self, class: &str, parameter: &str) -> Option<&str> {
        let class = self.fdd.interaction_class_by_name(class)?;
        let parameter = self.fdd.parameter_by_name(class, parameter)?;
        self.fdd.parameter(parameter)?.data_type.as_deref()
    }

    /// Names of the attributes available at an object class, inherited ones included.
    pub fn attribute_names(&self, class: &str) -> Vec<String> {
        let Some(class) = self.fdd.object_class_by_name(class) else { return Vec::new() };
        let attributes = self.fdd.attributes_of(class).iter();
        attributes.filter_map(|id| self.fdd.attribute_name(*id)).map(str::to_owned).collect()
    }

    /// Decodes the value of an attribute by the data type the modules give it.
    pub fn decode_attribute(&self, class: &str, attribute: &str, octets: &[u8]) -> Decoded {
        self.decode(self.attribute_type(class, attribute), octets)
    }

    /// Decodes the value of a parameter by the data type the modules give it.
    pub fn decode_parameter(&self, class: &str, parameter: &str, octets: &[u8]) -> Decoded {
        self.decode(self.parameter_type(class, parameter), octets)
    }

    fn decode(&self, data_type: Option<&str>, octets: &[u8]) -> Decoded {
        let Some(data_type) = data_type else {
            let reason = format!("{} data type for it", self.origin.defines_no());
            return Decoded::Undecoded { octets: octets.to_vec(), reason };
        };
        match self.codec.decode(data_type, octets) {
            Ok(value) => Decoded::Value(value),
            Err(error) => Decoded::Undecoded { octets: octets.to_vec(), reason: error.to_string() },
        }
    }

    /// Encodes a value written in the text syntax of this module as the given data type.
    pub fn encode_text(&self, data_type: &str, text: &str) -> Result<Vec<u8>> {
        let value = parse_value_text(text);
        match self.codec.encode(data_type, &value) {
            Ok(octets) => Ok(octets),
            Err(error) => {
                // `Message=42` for a string data type: the text itself is meant.
                if !matches!(value, Value::String(_))
                    && let Ok(octets) = self.codec.encode(data_type, &Value::String(text.to_owned()))
                {
                    return Ok(octets);
                }
                Err(anyhow!("`{text}` is not a value of data type {data_type}: {error}"))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn restaurant() -> FomModel {
        // The sample module of IEEE 1516.2-2025, kept at the root of the repository.
        const RESTAURANT_FOM: &[u8] =
            include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../fom/RestaurantFOMmodule-2025.xml"));
        FomModel::from_content("Restaurant.xml", RESTAURANT_FOM).unwrap()
    }

    #[test]
    fn data_types_are_found_by_class_and_member_names() {
        let model = restaurant();
        assert_eq!(model.attribute_type("HLAobjectRoot.Food.Drink.Soda", "Flavor"), Some("FlavorType"));
        assert_eq!(model.attribute_type("Food.Drink.Soda", "NumberCups"), Some("DrinkCount"));
        assert_eq!(model.attribute_type("Food.Drink", "Flavor"), None);
        let served = "HLAinteractionRoot.CustomerTransactions.FoodServed.MainCourseServed";
        assert_eq!(model.parameter_type(served, "TemperatureOk"), Some("ServiceStat"));
        assert_eq!(model.parameter_type(served, "Tip"), None);
        let names = model.attribute_names("Food.Drink.Soda");
        assert!(
            names.contains(&"NumberCups".to_owned()) && names.contains(&"Flavor".to_owned()),
            "{names:?}"
        );
    }

    #[test]
    fn the_text_syntax_covers_every_kind_of_data_type() {
        let model = restaurant();
        assert_eq!(model.encode_text("DrinkCount", "3").unwrap(), [0, 3]);
        assert_eq!(model.encode_text("FlavorType", "Cola").unwrap(), [0, 0, 0, 101]);
        assert_eq!(model.encode_text("FlavorType", "102").unwrap(), [0, 0, 0, 102]);
        assert_eq!(model.encode_text("HLAboolean", "true").unwrap(), [0, 0, 0, 1]);
        assert_eq!(model.encode_text("HLAunicodeString", "hi").unwrap(), [0, 0, 0, 2, 0, b'h', 0, b'i']);
        // Text that is JSON of another kind is still a string where a string is expected.
        assert_eq!(model.encode_text("HLAunicodeString", "42").unwrap(), [0, 0, 0, 2, 0, b'4', 0, b'2']);
        assert_eq!(model.encode_text("HLAunicodeString", "\"42\"").unwrap(), [0, 0, 0, 2, 0, b'4', 0, b'2']);
        let record = r#"{"Veggy2Ok":true,"EntreeOk":true,"Veggy1Ok":false}"#;
        assert_eq!(model.encode_text("ServiceStat", record).unwrap(), [0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 1]);
        let list = model.encode_text("Ingredients", r#"["a","b"]"#).unwrap();
        assert_eq!(list, [0, 0, 0, 2, 0, 0, 0, 1, 0, b'a', 0, 0, 0, 0, 0, 1, 0, b'b']);

        let error = model.encode_text("FlavorType", "Lemon").unwrap_err().to_string();
        assert!(error.contains("`Lemon` is not a value of data type FlavorType"), "{error}");
        assert!(model.encode_text("ServiceStat", "yes").is_err());
    }

    #[test]
    fn values_are_decoded_or_shown_as_octets_with_the_reason() {
        let model = restaurant();
        let flavor = model.decode_attribute("Food.Drink.Soda", "Flavor", &[0, 0, 0, 103]);
        assert_eq!(flavor.to_string(), "RootBeer(103)");
        assert_eq!(flavor.to_json(), serde_json::json!({"$enum": {"name": "RootBeer", "value": 103}}));

        let short = model.decode_attribute("Food.Drink.Soda", "Flavor", &[1, 2]);
        assert!(short.value().is_none());
        assert_eq!(short.to_json()["$raw"], "0102");
        assert!(short.to_string().starts_with("0x0102 ("), "{short}");

        let unknown = model.decode_parameter("HLAinteractionRoot.Nothing", "X", &[7]);
        let expected = "the FOM modules given define no data type for it";
        assert!(matches!(&unknown, Decoded::Undecoded { reason, .. } if reason == expected), "{unknown:?}");
    }

    #[test]
    fn assignments_are_split_at_the_first_equals_sign() {
        assert_eq!(split_assignment("Message=a=b").unwrap(), ("Message", "a=b"));
        assert_eq!(split_assignment("Empty=").unwrap(), ("Empty", ""));
        assert!(split_assignment("NoValue").is_err());
        assert!(split_assignment("=x").is_err());
    }

    #[test]
    fn the_current_fdd_of_a_federation_execution_is_a_model_of_its_own() {
        // The document the RTI gives as HLAcurrentFDD is what `Fdd::to_xml` writes.
        let document = restaurant().fdd().to_xml();
        let model = FomModel::from_current_fdd(&document).unwrap();
        assert_eq!(model.origin(), Origin::CurrentFdd);
        assert_eq!(restaurant().origin(), Origin::Modules);
        assert_eq!(model.attribute_type("Food.Drink.Soda", "Flavor"), Some("FlavorType"));
        let served = "CustomerTransactions.FoodServed.MainCourseServed";
        assert_eq!(model.parameter_type(served, "TemperatureOk"), Some("ServiceStat"));
        assert_eq!(model.encode_text("FlavorType", "Cola").unwrap(), [0, 0, 0, 101]);
        // The MIM is part of the document, and merging it again with the standard MIM changes nothing.
        let (ours, theirs) = (restaurant(), &model);
        assert_eq!(theirs.fdd().object_classes().len(), ours.fdd().object_classes().len());
        assert_eq!(theirs.fdd().interaction_classes().len(), ours.fdd().interaction_classes().len());
        let unknown = model.decode_attribute("Food.Drink", "Flavor", &[0, 0, 0, 101]);
        let expected = "the current FDD of the federation execution defines no data type for it";
        assert!(matches!(&unknown, Decoded::Undecoded { reason, .. } if reason == expected), "{unknown:?}");

        let error = FomModel::from_current_fdd("<objectModel").unwrap_err().to_string();
        assert!(error.starts_with("the current FDD the RTI gave cannot be read: "), "{error}");
        assert!(FomModel::from_current_fdd("").is_err());
    }

    #[test]
    fn unusable_fom_modules_are_reported_with_their_name() {
        let error = FomModel::from_content("broken.xml", b"<objectModel").unwrap_err().to_string();
        assert!(error.contains("broken.xml"), "{error}");
        let missing = FomModel::from_files(&[PathBuf::from("/nonexistent/fom.xml")]).unwrap_err().to_string();
        assert!(missing.contains("/nonexistent/fom.xml"), "{missing}");
        assert!(FomModel::from_files(&[]).is_ok(), "the MIM alone");
    }
}

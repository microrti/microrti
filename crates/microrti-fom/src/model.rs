//! Data model of one parsed FOM module, plus the value types it shares with the merged FDD
//! (enumerations, switches, data type tables).

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};

/// XML namespace of IEEE 1516.2-2025 object model documents.
pub const NAMESPACE_2025: &str = "http://standards.ieee.org/IEEE1516-2025";
/// XML namespace of IEEE 1516.2-2010 object model documents (accepted on input).
pub const NAMESPACE_2010: &str = "http://standards.ieee.org/IEEE1516-2010";
/// Designator of the MIM the RTI supplies automatically (4.1.4.2).
pub const STANDARD_MIM_DESIGNATOR: &str = "HLAstandardMIM";
/// Name of the root object class.
pub const OBJECT_ROOT: &str = "HLAobjectRoot";
/// Name of the root interaction class.
pub const INTERACTION_ROOT: &str = "HLAinteractionRoot";
/// Variant record encoding whose alternatives may be extended by other modules.
pub const EXTENDABLE_VARIANT_RECORD: &str = "HLAextendableVariantRecord";

/// Enumerations that are spelled out as text in OMT XML documents.
pub(crate) trait XmlEnum: Sized + Copy + 'static {
    /// All values in schema order.
    fn all() -> &'static [Self];
    /// Spelling in XML.
    fn xml_name(self) -> &'static str;
    /// Reverse of [`XmlEnum::xml_name`].
    fn from_xml_name(name: &str) -> Option<Self>;
}

macro_rules! xml_enum {
    ($(#[$meta:meta])* $name:ident { $($(#[$vmeta:meta])* $variant:ident => $text:literal),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        pub enum $name {
            $($(#[$vmeta])* $variant),+
        }

        impl $name {
            /// All values, in the order of the OMT schema.
            pub const ALL: &'static [$name] = &[$($name::$variant),+];

            /// The spelling used in OMT XML documents.
            pub fn name(self) -> &'static str {
                match self {
                    $($name::$variant => $text),+
                }
            }

            /// Parses the spelling used in OMT XML documents (case sensitive).
            pub fn from_name(name: &str) -> Option<Self> {
                match name {
                    $($text => Some($name::$variant),)+
                    _ => None,
                }
            }
        }

        impl XmlEnum for $name {
            fn all() -> &'static [Self] {
                Self::ALL
            }
            fn xml_name(self) -> &'static str {
                self.name()
            }
            fn from_xml_name(name: &str) -> Option<Self> {
                Self::from_name(name)
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(self.name())
            }
        }
    };
}

xml_enum! {
    /// Publication and subscription capability (`sharing`).
    Sharing {
        /// May be published.
        Publish => "Publish",
        /// May be subscribed.
        Subscribe => "Subscribe",
        /// May be published and subscribed.
        PublishSubscribe => "PublishSubscribe",
        /// Neither published nor subscribed.
        Neither => "Neither",
    }
}

xml_enum! {
    /// Delivery order of attribute updates and interactions (`order`); also the names of 10.17 and 10.18.
    OrderType {
        /// Receive order.
        Receive => "Receive",
        /// Timestamp order.
        TimeStamp => "TimeStamp",
    }
}

xml_enum! {
    /// Update policy of an attribute (`updateType`).
    UpdateType {
        /// The value never changes after the first update.
        Static => "Static",
        /// Updated at regular intervals.
        Periodic => "Periodic",
        /// Updated when a condition holds.
        Conditional => "Conditional",
        /// Not applicable.
        NotApplicable => "NA",
    }
}

xml_enum! {
    /// Ownership transfer capability of an attribute (`ownership`).
    Ownership {
        /// Ownership can be divested.
        Divest => "Divest",
        /// Ownership can be acquired.
        Acquire => "Acquire",
        /// Ownership can be divested and acquired.
        DivestAcquire => "DivestAcquire",
        /// Ownership is never transferred.
        NoTransfer => "NoTransfer",
    }
}

xml_enum! {
    /// Byte order of a basic data representation (`endian`).
    Endian {
        /// Most significant byte first.
        Big => "Big",
        /// Least significant byte first.
        Little => "Little",
    }
}

xml_enum! {
    /// Automatic resign directive (`automaticResignAction/@resignAction`).
    ResignAction {
        /// Unconditionally divest all owned attributes.
        UnconditionallyDivestAttributes => "UnconditionallyDivestAttributes",
        /// Delete all object instances for which the federate holds the delete privilege.
        DeleteObjects => "DeleteObjects",
        /// Cancel all pending ownership acquisitions.
        CancelPendingOwnershipAcquisitions => "CancelPendingOwnershipAcquisitions",
        /// Delete objects, then divest the remaining attributes.
        DeleteObjectsThenDivest => "DeleteObjectsThenDivest",
        /// Cancel pending acquisitions, delete objects, then divest.
        CancelThenDeleteThenDivest => "CancelThenDeleteThenDivest",
        /// Do nothing.
        NoAction => "NoAction",
    }
}

xml_enum! {
    /// The fourteen switches of the 2025 switches table; the name is the XML element name.
    Switch {
        /// Auto-Provide Switch.
        AutoProvide => "autoProvide",
        /// Convey Region Designator Sets Switch.
        ConveyRegionDesignatorSets => "conveyRegionDesignatorSets",
        /// Attribute Scope Advisory Switch.
        AttributeScopeAdvisory => "attributeScopeAdvisory",
        /// Attribute Relevance Advisory Switch.
        AttributeRelevanceAdvisory => "attributeRelevanceAdvisory",
        /// Object Class Relevance Advisory Switch.
        ObjectClassRelevanceAdvisory => "objectClassRelevanceAdvisory",
        /// Interaction Relevance Advisory Switch.
        InteractionRelevanceAdvisory => "interactionRelevanceAdvisory",
        /// Service Reporting Switch.
        ServiceReporting => "serviceReporting",
        /// Exception Reporting Switch.
        ExceptionReporting => "exceptionReporting",
        /// Delay Subscription Evaluation Switch.
        DelaySubscriptionEvaluation => "delaySubscriptionEvaluation",
        /// Non-Regulated Grant Switch.
        NonRegulatedGrant => "nonRegulatedGrant",
        /// Automatic Resign Directive (carries a [`ResignAction`], not a boolean).
        AutomaticResignAction => "automaticResignAction",
        /// Allow Relaxed DDM Switch.
        AllowRelaxedDdm => "allowRelaxedDDM",
        /// Advisories Use Known Class Switch.
        AdvisoriesUseKnownClass => "advisoriesUseKnownClass",
        /// Send Service Reports To File Switch.
        SendServiceReportsToFile => "sendServiceReportsToFile",
    }
}

/// Value of one switch.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SwitchValue {
    /// Value of an on/off switch.
    Enabled(bool),
    /// Value of [`Switch::AutomaticResignAction`].
    ResignAction(ResignAction),
}

impl fmt::Display for SwitchValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SwitchValue::Enabled(true) => f.write_str("enabled"),
            SwitchValue::Enabled(false) => f.write_str("disabled"),
            SwitchValue::ResignAction(action) => f.write_str(action.name()),
        }
    }
}

/// The complete switches table of a federation execution (initial values, see 10.1.2).
///
/// `Switches::default()` gives the values of switches that no module specifies (IEEE 1516.2-2025 4.13.3,
/// applied by IEEE 1516.1-2025 4.1.4.1): every on/off switch disabled and the automatic resign action
/// `CancelThenDeleteThenDivest`. (An `automaticResignAction` element that is present without its
/// `resignAction` attribute is a different case: the schema default `NoAction` applies to it.)
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Switches {
    /// Auto-Provide Switch.
    pub auto_provide: bool,
    /// Convey Region Designator Sets Switch.
    pub convey_region_designator_sets: bool,
    /// Attribute Scope Advisory Switch.
    pub attribute_scope_advisory: bool,
    /// Attribute Relevance Advisory Switch.
    pub attribute_relevance_advisory: bool,
    /// Object Class Relevance Advisory Switch.
    pub object_class_relevance_advisory: bool,
    /// Interaction Relevance Advisory Switch.
    pub interaction_relevance_advisory: bool,
    /// Service Reporting Switch.
    pub service_reporting: bool,
    /// Exception Reporting Switch.
    pub exception_reporting: bool,
    /// Delay Subscription Evaluation Switch.
    pub delay_subscription_evaluation: bool,
    /// Non-Regulated Grant Switch.
    pub non_regulated_grant: bool,
    /// Automatic Resign Directive.
    pub automatic_resign_action: ResignAction,
    /// Allow Relaxed DDM Switch.
    pub allow_relaxed_ddm: bool,
    /// Advisories Use Known Class Switch.
    pub advisories_use_known_class: bool,
    /// Send Service Reports To File Switch.
    pub send_service_reports_to_file: bool,
}

impl Default for Switches {
    fn default() -> Self {
        Switches {
            auto_provide: false,
            convey_region_designator_sets: false,
            attribute_scope_advisory: false,
            attribute_relevance_advisory: false,
            object_class_relevance_advisory: false,
            interaction_relevance_advisory: false,
            service_reporting: false,
            exception_reporting: false,
            delay_subscription_evaluation: false,
            non_regulated_grant: false,
            automatic_resign_action: ResignAction::CancelThenDeleteThenDivest,
            allow_relaxed_ddm: false,
            advisories_use_known_class: false,
            send_service_reports_to_file: false,
        }
    }
}

impl Switches {
    /// Value of one switch.
    pub fn get(&self, switch: Switch) -> SwitchValue {
        match switch {
            Switch::AutoProvide => SwitchValue::Enabled(self.auto_provide),
            Switch::ConveyRegionDesignatorSets => SwitchValue::Enabled(self.convey_region_designator_sets),
            Switch::AttributeScopeAdvisory => SwitchValue::Enabled(self.attribute_scope_advisory),
            Switch::AttributeRelevanceAdvisory => SwitchValue::Enabled(self.attribute_relevance_advisory),
            Switch::ObjectClassRelevanceAdvisory => {
                SwitchValue::Enabled(self.object_class_relevance_advisory)
            }
            Switch::InteractionRelevanceAdvisory => SwitchValue::Enabled(self.interaction_relevance_advisory),
            Switch::ServiceReporting => SwitchValue::Enabled(self.service_reporting),
            Switch::ExceptionReporting => SwitchValue::Enabled(self.exception_reporting),
            Switch::DelaySubscriptionEvaluation => SwitchValue::Enabled(self.delay_subscription_evaluation),
            Switch::NonRegulatedGrant => SwitchValue::Enabled(self.non_regulated_grant),
            Switch::AutomaticResignAction => SwitchValue::ResignAction(self.automatic_resign_action),
            Switch::AllowRelaxedDdm => SwitchValue::Enabled(self.allow_relaxed_ddm),
            Switch::AdvisoriesUseKnownClass => SwitchValue::Enabled(self.advisories_use_known_class),
            Switch::SendServiceReportsToFile => SwitchValue::Enabled(self.send_service_reports_to_file),
        }
    }

    /// Sets one switch. Returns `false` (and changes nothing) when the kind of value does not fit the
    /// switch, for example a boolean for [`Switch::AutomaticResignAction`].
    pub fn set(&mut self, switch: Switch, value: SwitchValue) -> bool {
        match (switch, value) {
            (Switch::AutomaticResignAction, SwitchValue::ResignAction(action)) => {
                self.automatic_resign_action = action;
                true
            }
            (Switch::AutomaticResignAction, SwitchValue::Enabled(_)) => false,
            (_, SwitchValue::ResignAction(_)) => false,
            (switch, SwitchValue::Enabled(enabled)) => {
                let slot = match switch {
                    Switch::AutoProvide => &mut self.auto_provide,
                    Switch::ConveyRegionDesignatorSets => &mut self.convey_region_designator_sets,
                    Switch::AttributeScopeAdvisory => &mut self.attribute_scope_advisory,
                    Switch::AttributeRelevanceAdvisory => &mut self.attribute_relevance_advisory,
                    Switch::ObjectClassRelevanceAdvisory => &mut self.object_class_relevance_advisory,
                    Switch::InteractionRelevanceAdvisory => &mut self.interaction_relevance_advisory,
                    Switch::ServiceReporting => &mut self.service_reporting,
                    Switch::ExceptionReporting => &mut self.exception_reporting,
                    Switch::DelaySubscriptionEvaluation => &mut self.delay_subscription_evaluation,
                    Switch::NonRegulatedGrant => &mut self.non_regulated_grant,
                    Switch::AllowRelaxedDdm => &mut self.allow_relaxed_ddm,
                    Switch::AdvisoriesUseKnownClass => &mut self.advisories_use_known_class,
                    Switch::SendServiceReportsToFile => &mut self.send_service_reports_to_file,
                    Switch::AutomaticResignAction => return false,
                };
                *slot = enabled;
                true
            }
        }
    }
}

/// Version of the OMT document format a module was written in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum OmtVersion {
    /// IEEE 1516.2-2010 (HLA Evolved).
    Hla2010,
    /// IEEE 1516.2-2025 (HLA 4).
    Hla2025,
}

impl OmtVersion {
    /// The XML namespace of this version.
    pub fn namespace(self) -> &'static str {
        match self {
            OmtVersion::Hla2010 => NAMESPACE_2010,
            OmtVersion::Hla2025 => NAMESPACE_2025,
        }
    }
}

/// Range a region uses for a dimension it leaves unspecified (dimension table, column "value when
/// unspecified", see 9.1.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DimensionDefault {
    /// The dimension is excluded from regions that do not specify it.
    Excluded,
    /// A single value `n`, written `n` or `[n)`: the range `[n, n+1)`.
    Value(u64),
    /// The half-open range `[lower, upper)`, written `[lower..upper)`.
    Range {
        /// Inclusive lower bound.
        lower: u64,
        /// Exclusive upper bound.
        upper: u64,
    },
}

impl DimensionDefault {
    /// Parses the XML spelling: `Excluded`, `n`, `[n)` or `[a..b)`.
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        if text == "Excluded" {
            return Some(DimensionDefault::Excluded);
        }
        if let Some(value) = parse_digits(text) {
            return Some(DimensionDefault::Value(value));
        }
        let inner = text.strip_prefix('[')?.strip_suffix(')')?;
        match inner.split_once("..") {
            Some((lower, upper)) => {
                let lower = parse_digits(lower.trim())?;
                let upper = parse_digits(upper.trim())?;
                (lower < upper).then_some(DimensionDefault::Range { lower, upper })
            }
            None => parse_digits(inner.trim()).map(DimensionDefault::Value),
        }
    }

    /// The default range as `(inclusive lower, exclusive upper)`; `None` for `Excluded`.
    pub fn range(self) -> Option<(u64, u64)> {
        match self {
            DimensionDefault::Excluded => None,
            DimensionDefault::Value(value) => Some((value, value.saturating_add(1))),
            DimensionDefault::Range { lower, upper } => Some((lower, upper)),
        }
    }
}

impl fmt::Display for DimensionDefault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DimensionDefault::Excluded => f.write_str("Excluded"),
            DimensionDefault::Value(value) => write!(f, "[{value})"),
            DimensionDefault::Range { lower, upper } => write!(f, "[{lower}..{upper})"),
        }
    }
}

fn parse_digits(text: &str) -> Option<u64> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

/// Logical time data types named by the time representation table.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimeTypes {
    /// Data type of logical time (`logicalTime/dataType`; `timeStamp` in 2010 documents).
    pub logical_time: Option<String>,
    /// Data type of logical time intervals (`logicalTimeInterval/dataType`; `lookahead` in 2010 documents).
    pub logical_time_interval: Option<String>,
}

// ---------------------------------------------------------------------------------------------------
// Data types
// ---------------------------------------------------------------------------------------------------

/// The seven data type tables.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum DataTypeKind {
    /// Basic data representation.
    Basic,
    /// Simple data type.
    Simple,
    /// Reference data type.
    Reference,
    /// Enumerated data type.
    Enumerated,
    /// Array data type.
    Array,
    /// Fixed record data type.
    FixedRecord,
    /// Variant record data type.
    VariantRecord,
}

impl DataTypeKind {
    /// All kinds in the order of the `dataTypes` element.
    pub const ALL: &'static [DataTypeKind] = &[
        DataTypeKind::Basic,
        DataTypeKind::Simple,
        DataTypeKind::Reference,
        DataTypeKind::Enumerated,
        DataTypeKind::Array,
        DataTypeKind::FixedRecord,
        DataTypeKind::VariantRecord,
    ];

    /// Name of the table element inside `dataTypes`.
    pub fn table_element(self) -> &'static str {
        match self {
            DataTypeKind::Basic => "basicDataRepresentations",
            DataTypeKind::Simple => "simpleDataTypes",
            DataTypeKind::Reference => "referenceDataTypes",
            DataTypeKind::Enumerated => "enumeratedDataTypes",
            DataTypeKind::Array => "arrayDataTypes",
            DataTypeKind::FixedRecord => "fixedRecordDataTypes",
            DataTypeKind::VariantRecord => "variantRecordDataTypes",
        }
    }

    /// Name of one entry element of the table.
    pub fn entry_element(self) -> &'static str {
        match self {
            DataTypeKind::Basic => "basicData",
            DataTypeKind::Simple => "simpleData",
            DataTypeKind::Reference => "referenceDataType",
            DataTypeKind::Enumerated => "enumeratedData",
            DataTypeKind::Array => "arrayData",
            DataTypeKind::FixedRecord => "fixedRecordData",
            DataTypeKind::VariantRecord => "variantRecordData",
        }
    }
}

impl fmt::Display for DataTypeKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            DataTypeKind::Basic => "basic data representation",
            DataTypeKind::Simple => "simple data type",
            DataTypeKind::Reference => "reference data type",
            DataTypeKind::Enumerated => "enumerated data type",
            DataTypeKind::Array => "array data type",
            DataTypeKind::FixedRecord => "fixed record data type",
            DataTypeKind::VariantRecord => "variant record data type",
        })
    }
}

/// One entry of the data type tables.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DataType {
    /// Basic data representation.
    Basic(BasicData),
    /// Simple data type.
    Simple(SimpleData),
    /// Reference data type.
    Reference(ReferenceData),
    /// Enumerated data type.
    Enumerated(EnumeratedData),
    /// Array data type.
    Array(ArrayData),
    /// Fixed record data type.
    FixedRecord(FixedRecordData),
    /// Variant record data type.
    VariantRecord(VariantRecordData),
}

impl DataType {
    /// Name of the data type (unique over all seven tables).
    pub fn name(&self) -> &str {
        match self {
            DataType::Basic(d) => &d.name,
            DataType::Simple(d) => &d.name,
            DataType::Reference(d) => &d.name,
            DataType::Enumerated(d) => &d.name,
            DataType::Array(d) => &d.name,
            DataType::FixedRecord(d) => &d.name,
            DataType::VariantRecord(d) => &d.name,
        }
    }

    /// The table this entry belongs to.
    pub fn kind(&self) -> DataTypeKind {
        match self {
            DataType::Basic(_) => DataTypeKind::Basic,
            DataType::Simple(_) => DataTypeKind::Simple,
            DataType::Reference(_) => DataTypeKind::Reference,
            DataType::Enumerated(_) => DataTypeKind::Enumerated,
            DataType::Array(_) => DataTypeKind::Array,
            DataType::FixedRecord(_) => DataTypeKind::FixedRecord,
            DataType::VariantRecord(_) => DataTypeKind::VariantRecord,
        }
    }
}

/// Basic data representation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BasicData {
    /// Name.
    pub name: String,
    /// Size in bits.
    pub size: Option<u32>,
    /// How the bits are interpreted (prose).
    pub interpretation: Option<String>,
    /// Byte order.
    pub endian: Option<Endian>,
    /// Bit-level encoding (prose).
    pub encoding: Option<String>,
}

/// Simple data type.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SimpleData {
    /// Name.
    pub name: String,
    /// Basic data representation used.
    pub representation: Option<String>,
    /// Units of measure.
    pub units: Option<String>,
    /// Resolution.
    pub resolution: Option<String>,
    /// Accuracy.
    pub accuracy: Option<String>,
    /// Meaning (prose).
    pub semantics: Option<String>,
}

/// One enumerator of an enumerated data type.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Enumerator {
    /// Name.
    pub name: String,
    /// Value or values, as written.
    pub values: Vec<String>,
}

/// Enumerated data type. A definition without `representation` is an extension of a type that another
/// module defines (2025 extended merging).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnumeratedData {
    /// Name.
    pub name: String,
    /// Basic data representation of the values.
    pub representation: Option<String>,
    /// Meaning (prose).
    pub semantics: Option<String>,
    /// Enumerators in order of appearance.
    pub enumerators: Vec<Enumerator>,
}

/// Array data type.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArrayData {
    /// Name.
    pub name: String,
    /// Element data type.
    pub data_type: Option<String>,
    /// Cardinality: `Dynamic`, a number or `[a..b]`, comma separated per array dimension.
    pub cardinality: Option<String>,
    /// Encoding, for example `HLAfixedArray` or `HLAvariableArray`.
    pub encoding: Option<String>,
    /// Meaning (prose).
    pub semantics: Option<String>,
}

/// One field of a fixed record.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordField {
    /// Name.
    pub name: String,
    /// Data type.
    pub data_type: Option<String>,
    /// Meaning (prose).
    pub semantics: Option<String>,
}

/// Fixed record data type.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FixedRecordData {
    /// Name.
    pub name: String,
    /// Encoding, normally `HLAfixedRecord`.
    pub encoding: Option<String>,
    /// Meaning (prose).
    pub semantics: Option<String>,
    /// Fields in order.
    pub fields: Vec<RecordField>,
}

/// One alternative of a variant record.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Alternative {
    /// Enumerator (or enumerators) of the discriminant that select this alternative.
    pub enumerator: Option<String>,
    /// Name of the alternative; absent when the alternative carries no data.
    pub name: Option<String>,
    /// Data type of the alternative.
    pub data_type: Option<String>,
    /// Meaning (prose).
    pub semantics: Option<String>,
}

/// Variant record data type. A definition without `encoding` is an extension of a type that another
/// module defines (2025 extended merging; only for the `HLAextendableVariantRecord` encoding).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VariantRecordData {
    /// Name.
    pub name: String,
    /// Name of the discriminant.
    pub discriminant: Option<String>,
    /// Data type of the discriminant.
    pub data_type: Option<String>,
    /// Alternatives in order of appearance.
    pub alternatives: Vec<Alternative>,
    /// Encoding: `HLAvariantRecord`, `HLAextendableVariantRecord` or a user-defined name.
    pub encoding: Option<String>,
    /// Meaning (prose).
    pub semantics: Option<String>,
}

impl VariantRecordData {
    /// Whether other modules may add alternatives (encoding `HLAextendableVariantRecord`).
    pub fn is_extendable(&self) -> bool {
        self.encoding.as_deref() == Some(EXTENDABLE_VARIANT_RECORD)
    }
}

/// Reference data type (new in 2025): a value that identifies an object instance.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReferenceData {
    /// Name.
    pub name: String,
    /// Data type used to encode the reference.
    pub representation: String,
    /// Object class of the referenced instances, for example `HLAobjectRoot.Employee`.
    pub reference_class: String,
    /// Attribute (or handle kind) whose value identifies the instance.
    pub referenced_attribute: String,
    /// Meaning (prose).
    pub semantics: Option<String>,
}

// ---------------------------------------------------------------------------------------------------
// Module model
// ---------------------------------------------------------------------------------------------------

/// The fields of the model identification table this crate keeps.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModelIdentification {
    /// Name of the object model.
    pub name: Option<String>,
    /// `FOM` or `SOM`.
    pub model_type: Option<String>,
    /// Version of the object model.
    pub version: Option<String>,
    /// Modification date as written.
    pub modification_date: Option<String>,
    /// Summary of the content.
    pub description: Option<String>,
}

/// An attribute as written in a module.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AttributeDef {
    /// Name.
    pub name: String,
    /// Data type name.
    pub data_type: Option<String>,
    /// Update policy.
    pub update_type: Option<UpdateType>,
    /// Update condition (prose).
    pub update_condition: Option<String>,
    /// Whether an instance must carry a value (new in 2025).
    pub value_required: Option<bool>,
    /// Ownership transfer capability.
    pub ownership: Option<Ownership>,
    /// Publish/subscribe capability.
    pub sharing: Option<Sharing>,
    /// Name of the transportation type (mandatory).
    pub transportation: String,
    /// Delivery order (mandatory).
    pub order: OrderType,
    /// Meaning (prose).
    pub semantics: Option<String>,
}

/// A directed interaction declared for an object class in a module.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirectedInteractionDef {
    /// Name of the interaction class as written (normally fully qualified).
    pub name: String,
    /// Publish/subscribe capability; `Neither` when absent.
    pub sharing: Option<Sharing>,
}

/// An object class as written in a module.
///
/// A class without `sharing` is not a full definition: it is scaffolding for its subclasses or an
/// extension that adds attributes, dimensions or directed interactions to a class defined elsewhere.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObjectClassDef {
    /// Simple (unqualified) name.
    pub name: String,
    /// Publish/subscribe capability; its presence makes this a full definition.
    pub sharing: Option<Sharing>,
    /// Meaning (prose).
    pub semantics: Option<String>,
    /// Attributes declared here.
    pub attributes: Vec<AttributeDef>,
    /// Directed interactions declared here.
    pub directed_interactions: Vec<DirectedInteractionDef>,
    /// Names of the dimensions associated with this class. For 2010 documents this is the union of the
    /// dimensions listed by the attributes declared in this class.
    pub dimensions: Vec<String>,
    /// Subclasses.
    pub subclasses: Vec<ObjectClassDef>,
}

impl ObjectClassDef {
    /// Whether this is a full definition (has `sharing`).
    pub fn is_full_definition(&self) -> bool {
        self.sharing.is_some()
    }
}

/// A parameter as written in a module.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParameterDef {
    /// Name.
    pub name: String,
    /// Data type name.
    pub data_type: Option<String>,
    /// Meaning (prose).
    pub semantics: Option<String>,
}

/// An interaction class as written in a module.
///
/// A class without `transportation` and `order` is not a full definition (scaffolding or extension).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InteractionClassDef {
    /// Simple (unqualified) name.
    pub name: String,
    /// Publish/subscribe capability.
    pub sharing: Option<Sharing>,
    /// Name of the transportation type; present together with `order` in a full definition.
    pub transportation: Option<String>,
    /// Delivery order; present together with `transportation` in a full definition.
    pub order: Option<OrderType>,
    /// Meaning (prose).
    pub semantics: Option<String>,
    /// Parameters declared here.
    pub parameters: Vec<ParameterDef>,
    /// Names of the dimensions associated with this class.
    pub dimensions: Vec<String>,
    /// Subclasses.
    pub subclasses: Vec<InteractionClassDef>,
}

impl InteractionClassDef {
    /// Whether this is a full definition (has `transportation` and `order`).
    pub fn is_full_definition(&self) -> bool {
        self.transportation.is_some() && self.order.is_some()
    }
}

/// A row of the dimension table as written in a module.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DimensionDef {
    /// Name.
    pub name: String,
    /// Input data types (a single `dataType` in 2010 documents).
    pub input_data_types: Vec<String>,
    /// Description of the input data (prose).
    pub input_data_description: Option<String>,
    /// Upper bound of the normalized range `[0, upper bound)`.
    pub upper_bound: Option<u64>,
    /// Normalization function (prose).
    pub normalization: Option<String>,
    /// Meaning of the normalized value (prose).
    pub output_data_semantics: Option<String>,
    /// Value when unspecified.
    pub value: Option<DimensionDefault>,
}

/// A row of the transportation type table as written in a module.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TransportationDef {
    /// Name.
    pub name: String,
    /// Whether delivery is reliable.
    pub reliable: bool,
    /// Description (prose).
    pub semantics: Option<String>,
}

/// A row of the update rate table as written in a module.
#[derive(Clone, Debug, PartialEq)]
pub struct UpdateRateDef {
    /// Name.
    pub name: String,
    /// Maximum update rate in updates per second.
    pub rate: f64,
    /// Meaning (prose).
    pub semantics: Option<String>,
}

/// One parsed and validated FOM module (or MIM). Created by [`parse_module`](crate::parse_module).
#[derive(Clone, Debug, PartialEq)]
pub struct FomModule {
    pub(crate) designator: String,
    pub(crate) content: Vec<u8>,
    pub(crate) version: OmtVersion,
    pub(crate) identification: ModelIdentification,
    pub(crate) object_root: Option<ObjectClassDef>,
    pub(crate) interaction_root: Option<InteractionClassDef>,
    pub(crate) dimensions: Vec<DimensionDef>,
    pub(crate) time: TimeTypes,
    pub(crate) transportations: Vec<TransportationDef>,
    pub(crate) switches: BTreeMap<Switch, SwitchValue>,
    pub(crate) update_rates: Vec<UpdateRateDef>,
    pub(crate) data_types: Vec<DataType>,
}

impl FomModule {
    /// The designator the module was supplied with (file name or URL, see 4.1.4.2).
    pub fn designator(&self) -> &str {
        &self.designator
    }

    /// The raw document bytes exactly as supplied.
    pub fn content(&self) -> &[u8] {
        &self.content
    }

    /// The OMT version of the document (from its XML namespace).
    pub fn version(&self) -> OmtVersion {
        self.version
    }

    /// Model identification table.
    pub fn identification(&self) -> &ModelIdentification {
        &self.identification
    }

    /// The `HLAobjectRoot` element with the object class tree, if the module has one.
    pub fn object_root(&self) -> Option<&ObjectClassDef> {
        self.object_root.as_ref()
    }

    /// The `HLAinteractionRoot` element with the interaction class tree, if the module has one.
    pub fn interaction_root(&self) -> Option<&InteractionClassDef> {
        self.interaction_root.as_ref()
    }

    /// Dimension table.
    pub fn dimensions(&self) -> &[DimensionDef] {
        &self.dimensions
    }

    /// Time representation table.
    pub fn time(&self) -> &TimeTypes {
        &self.time
    }

    /// Transportation type table.
    pub fn transportations(&self) -> &[TransportationDef] {
        &self.transportations
    }

    /// The switches this module specifies (a module may give any subset).
    pub fn switches(&self) -> &BTreeMap<Switch, SwitchValue> {
        &self.switches
    }

    /// Update rate table.
    pub fn update_rates(&self) -> &[UpdateRateDef] {
        &self.update_rates
    }

    /// All data type tables in document order.
    pub fn data_types(&self) -> &[DataType] {
        &self.data_types
    }
}

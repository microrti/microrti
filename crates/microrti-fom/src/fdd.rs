//! The merged FDD: the "current FOM" of a federation execution (4.1.4), with the lookups the RTI needs.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};

use crate::error::{FomError, ModuleRole};
use crate::ids::*;
use crate::merge::MergeReport;
use crate::model::*;

/// The standard MIM of IEEE 1516.1-2025 (Annex G), embedded in the crate.
pub const STANDARD_MIM_XML: &[u8] = include_bytes!("../mim/HLAstandardMIM-2025.xml");

/// A directed interaction an object class can receive (declared or inherited, see 5.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirectedInteraction {
    /// The interaction class named by the declaration.
    pub interaction_class: InteractionClassId,
    /// Publish/subscribe capability of the object class for this directed interaction.
    pub sharing: Sharing,
    /// The object class that declares it.
    pub declared_in: ObjectClassId,
}

/// One object class of the FDD.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ObjectClass {
    /// Handle of the class.
    pub id: ObjectClassId,
    /// Simple name, for example `Drink`.
    pub name: String,
    /// Fully qualified name, for example `HLAobjectRoot.Food.Drink`.
    pub qualified_name: String,
    /// Superclass; `None` for `HLAobjectRoot`.
    pub parent: Option<ObjectClassId>,
    /// Direct subclasses in handle order.
    pub children: Vec<ObjectClassId>,
    /// Publish/subscribe capability.
    pub sharing: Sharing,
    /// Meaning (prose).
    pub semantics: Option<String>,
    /// Attributes declared by this class, in order of declaration.
    pub declared_attributes: Vec<AttributeId>,
    /// Available attributes: inherited ones (root first) followed by the declared ones.
    pub attributes: Vec<AttributeId>,
    /// Available attributes by name.
    pub attribute_by_name: BTreeMap<String, AttributeId>,
    /// Dimensions associated with this class itself.
    pub declared_dimensions: Vec<DimensionId>,
    /// Available dimensions: the declared ones in union with the inherited ones (clause 3, 9.1.2).
    pub dimensions: BTreeSet<DimensionId>,
    /// Directed interactions declared by this class.
    pub declared_directed_interactions: Vec<DirectedInteraction>,
    /// Available directed interactions (declared and inherited), sorted by interaction class handle.
    /// When a class and one of its superclasses declare the same interaction class, the entry of the
    /// nearest class is kept.
    pub directed_interactions: Vec<DirectedInteraction>,
    pub(crate) defined: bool,
    pub(crate) subtree_first: u32,
    pub(crate) subtree_last: u32,
}

/// One class attribute of the FDD.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Attribute {
    /// Handle of the attribute.
    pub id: AttributeId,
    /// Name.
    pub name: String,
    /// The class that declares the attribute.
    pub declaring_class: ObjectClassId,
    /// Data type name.
    pub data_type: Option<String>,
    /// Update policy.
    pub update_type: Option<UpdateType>,
    /// Update condition (prose).
    pub update_condition: Option<String>,
    /// Whether an instance must carry a value.
    pub value_required: Option<bool>,
    /// Ownership transfer capability.
    pub ownership: Option<Ownership>,
    /// Publish/subscribe capability.
    pub sharing: Option<Sharing>,
    /// Transportation type from the FDD.
    pub transportation: TransportationId,
    /// Order type from the FDD.
    pub order: OrderType,
    /// Meaning (prose).
    pub semantics: Option<String>,
}

/// One interaction class of the FDD.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct InteractionClass {
    /// Handle of the class.
    pub id: InteractionClassId,
    /// Simple name.
    pub name: String,
    /// Fully qualified name, for example `HLAinteractionRoot.HLAmanager.HLAfederate`.
    pub qualified_name: String,
    /// Superclass; `None` for `HLAinteractionRoot`.
    pub parent: Option<InteractionClassId>,
    /// Direct subclasses in handle order.
    pub children: Vec<InteractionClassId>,
    /// Publish/subscribe capability.
    pub sharing: Sharing,
    /// Transportation type from the FDD.
    pub transportation: TransportationId,
    /// Order type from the FDD.
    pub order: OrderType,
    /// Meaning (prose).
    pub semantics: Option<String>,
    /// Parameters declared by this class, in order of declaration.
    pub declared_parameters: Vec<ParameterId>,
    /// Available parameters: inherited ones (root first) followed by the declared ones.
    pub parameters: Vec<ParameterId>,
    /// Available parameters by name.
    pub parameter_by_name: BTreeMap<String, ParameterId>,
    /// Dimensions associated with this class itself.
    pub declared_dimensions: Vec<DimensionId>,
    /// Available dimensions: the declared ones in union with the inherited ones (clause 3, 9.1.2).
    pub dimensions: BTreeSet<DimensionId>,
    pub(crate) defined: bool,
    pub(crate) subtree_first: u32,
    pub(crate) subtree_last: u32,
}

/// One parameter of the FDD.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Parameter {
    /// Handle of the parameter.
    pub id: ParameterId,
    /// Name.
    pub name: String,
    /// The class that declares the parameter.
    pub declaring_class: InteractionClassId,
    /// Data type name.
    pub data_type: Option<String>,
    /// Meaning (prose).
    pub semantics: Option<String>,
}

/// One dimension of the FDD.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Dimension {
    /// Handle of the dimension.
    pub id: DimensionId,
    /// Name.
    pub name: String,
    /// Input data types.
    pub input_data_types: Vec<String>,
    /// Description of the input data (prose).
    pub input_data_description: Option<String>,
    /// Upper bound of the normalized range `[0, upper bound)`. `None` when the FDD gives none, as for
    /// the MOM dimensions whose bound is up to the RTI.
    pub upper_bound: Option<u64>,
    /// Normalization function (prose).
    pub normalization: Option<String>,
    /// Meaning of the normalized value (prose).
    pub output_data_semantics: Option<String>,
    /// Value when unspecified.
    pub value: Option<DimensionDefault>,
}

/// One transportation type of the FDD.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Transportation {
    /// Handle of the transportation type.
    pub id: TransportationId,
    /// Name, for example `HLAreliable`.
    pub name: String,
    /// Whether delivery is reliable.
    pub reliable: bool,
    /// Description (prose).
    pub semantics: Option<String>,
}

/// One update rate designator of the FDD.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UpdateRate {
    /// Index of the update rate.
    pub id: UpdateRateId,
    /// Update rate designator.
    pub name: String,
    /// Maximum update rate in updates per second.
    pub rate: f64,
    /// Meaning (prose).
    pub semantics: Option<String>,
}

/// A module that was loaded into the FDD.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoadedModule {
    /// Designator as supplied (4.1.4.2).
    pub designator: String,
    /// Raw document bytes as supplied.
    pub content: Vec<u8>,
    /// Whether this is the MIM.
    pub is_mim: bool,
    /// Whether the module added or modified classes, directed interactions, dimensions, transportation
    /// types, update rates or switches: only such FOM modules are listed in the MOM attribute
    /// `HLAFOMmoduleDesignatorList` of the federation (4.1.4.2).
    pub contributed: bool,
}

impl LoadedModule {
    /// Original XML document as Unicode text, using the same character decoding as module loading.
    /// The returned text preserves the XML declaration and does not include an encoding marker (BOM).
    ///
    /// Returns a reading error if `content` has been replaced with invalid or unsupported bytes.
    pub fn xml_text(&self) -> Result<String, FomError> {
        crate::xml::decode(&self.designator, &self.content)
            .map_err(|err| if self.is_mim { err.into_mim() } else { err })
    }
}

/// A sharing (P/S) that no definition has given yet: its `Neither` in the FDD is a placeholder that a later
/// definition completes (1516.2 Table 56, C.2: a column left out is not a difference).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub(crate) enum SharingSlot {
    /// The sharing of an interaction class.
    Interaction(InteractionClassId),
    /// The sharing of a directed interaction declared by an object class.
    Directed(ObjectClassId, InteractionClassId),
}

/// A declared attribute or parameter name collides with an inherited one.
pub(crate) enum NameCollision {
    Attribute { class: ObjectClassId, declared: AttributeId, inherited: AttributeId },
    Parameter { class: InteractionClassId, declared: ParameterId, inherited: ParameterId },
}

/// The merged FOM Document Data of one federation execution.
///
/// * Every `...Id` is the index into the matching table and is used unchanged as the RTI handle.
/// * Ids are append-only: [`Fdd::merge`] never changes or removes an existing id, and the same modules
///   merged in the same order always produce the same ids (document order). An existing row keeps every
///   value it has; a later module may only fill in what no module gave yet (a column, a sharing, the
///   values and alternatives of an enumerated type or extendable variant record).
/// * The first module is always the MIM ([`Fdd::with_standard_mim`], [`Fdd::with_mim`]).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Fdd {
    pub(crate) object_classes: Vec<ObjectClass>,
    pub(crate) attributes: Vec<Attribute>,
    pub(crate) interaction_classes: Vec<InteractionClass>,
    pub(crate) parameters: Vec<Parameter>,
    pub(crate) dimensions: Vec<Dimension>,
    pub(crate) transportations: Vec<Transportation>,
    pub(crate) update_rates: Vec<UpdateRate>,
    pub(crate) data_types: Vec<DataType>,
    pub(crate) switches: Switches,
    pub(crate) specified_switches: BTreeSet<Switch>,
    pub(crate) switches_final: bool,
    pub(crate) time: TimeTypes,
    /// Sharing that no definition gave yet (see [`SharingSlot`]).
    pub(crate) unspecified_sharing: BTreeSet<SharingSlot>,
    pub(crate) modules: Vec<LoadedModule>,
    pub(crate) object_class_index: BTreeMap<String, ObjectClassId>,
    pub(crate) interaction_class_index: BTreeMap<String, InteractionClassId>,
    pub(crate) dimension_index: BTreeMap<String, DimensionId>,
    pub(crate) transportation_index: BTreeMap<String, TransportationId>,
    pub(crate) update_rate_index: BTreeMap<String, UpdateRateId>,
    pub(crate) data_type_index: BTreeMap<String, u32>,
}

fn standard_mim() -> &'static (FomModule, Fdd) {
    static STANDARD: OnceLock<(FomModule, Fdd)> = OnceLock::new();
    STANDARD.get_or_init(|| {
        // The embedded document is a compile-time constant; its validity is covered by the tests.
        let module = crate::parse_module(STANDARD_MIM_DESIGNATOR, STANDARD_MIM_XML)
            .unwrap_or_else(|error| panic!("the embedded standard MIM does not parse: {error}"));
        let mut fdd = Fdd::empty();
        if let Err(error) = fdd.merge_modules(std::slice::from_ref(&module), true) {
            panic!("the embedded standard MIM does not load: {error}");
        }
        (module, fdd)
    })
}

impl Fdd {
    pub(crate) fn empty() -> Fdd {
        Fdd {
            object_classes: Vec::new(),
            attributes: Vec::new(),
            interaction_classes: Vec::new(),
            parameters: Vec::new(),
            dimensions: Vec::new(),
            transportations: Vec::new(),
            update_rates: Vec::new(),
            data_types: Vec::new(),
            switches: Switches::default(),
            specified_switches: BTreeSet::new(),
            switches_final: false,
            time: TimeTypes::default(),
            unspecified_sharing: BTreeSet::new(),
            modules: Vec::new(),
            object_class_index: BTreeMap::new(),
            interaction_class_index: BTreeMap::new(),
            dimension_index: BTreeMap::new(),
            transportation_index: BTreeMap::new(),
            update_rate_index: BTreeMap::new(),
            data_type_index: BTreeMap::new(),
        }
    }

    /// An FDD that holds the standard MIM (designator `"HLAstandardMIM"`), ready for the FOM modules of
    /// Create Federation Execution.
    pub fn with_standard_mim() -> Fdd {
        standard_mim().1.clone()
    }

    /// The parsed standard MIM module.
    pub fn standard_mim_module() -> &'static FomModule {
        &standard_mim().0
    }

    /// An FDD that starts from a user-supplied MIM (4.5).
    ///
    /// The MIM must define everything the standard MIM defines (it may add to it); otherwise the error
    /// maps to `InvalidMIM`. A designator equal to `"HLAstandardMIM"` gives `DesignatorIsHLAstandardMIM`.
    pub fn with_mim(module: FomModule) -> Result<Fdd, FomError> {
        if module.designator() == STANDARD_MIM_DESIGNATOR {
            return Err(FomError::DesignatorIsHlaStandardMim);
        }
        let mut fdd = Fdd::empty();
        fdd.merge_modules(std::slice::from_ref(&module), true).map_err(FomError::into_mim)?;

        // The standard MIM must be contained: merging it on top may neither conflict nor add anything.
        let invalid = |path: String, reason: String| FomError::Invalid {
            role: ModuleRole::Mim,
            designator: module.designator().to_owned(),
            path,
            reason,
        };
        let mut probe = fdd.clone();
        probe.modules.clear();
        match probe.merge_modules(std::slice::from_ref(Fdd::standard_mim_module()), true) {
            Err(FomError::Inconsistent { path, reason, .. }) => Err(invalid(
                path,
                format!(
                    "the MIM contradicts the standard MIM; in the standard MIM {}",
                    reason.replace("the current FDD", "this MIM")
                ),
            )),
            Err(other) => Err(other.into_mim()),
            Ok(report) => {
                let missing: Vec<&crate::merge::FddChange> =
                    report.modules.iter().flat_map(|module| module.changes.iter()).collect();
                match missing.first() {
                    None => Ok(fdd),
                    Some(first) => Err(invalid(
                        format!("{} {}", first.category, first.item),
                        format!(
                            "the MIM does not contain this definition of the standard MIM \
                             ({} definitions of the standard MIM are missing in total)",
                            missing.len()
                        ),
                    )),
                }
            }
        }
    }

    /// Builds the FDD of a new federation execution in one step: the MIM (the standard one when `mim` is
    /// `None`) followed by the FOM modules of Create Federation Execution.
    pub fn create(mim: Option<FomModule>, modules: &[FomModule]) -> Result<(Fdd, MergeReport), FomError> {
        let mut fdd = match mim {
            Some(module) => Fdd::with_mim(module)?,
            None => Fdd::with_standard_mim(),
        };
        let report = fdd.merge(modules)?;
        Ok((fdd, report))
    }

    // -----------------------------------------------------------------------------------------------
    // Object classes and attributes
    // -----------------------------------------------------------------------------------------------

    /// All object classes; the index is the [`ObjectClassId`].
    pub fn object_classes(&self) -> &[ObjectClass] {
        &self.object_classes
    }

    /// The object class with this handle.
    pub fn object_class(&self, id: ObjectClassId) -> Option<&ObjectClass> {
        self.object_classes.get(id.index())
    }

    /// Handle of `HLAobjectRoot` (always the first object class).
    pub fn object_root(&self) -> ObjectClassId {
        ObjectClassId(0)
    }

    /// Looks an object class up by name as Get Object Class Handle does (10.4, 10.1.1): the name lists
    /// all superclasses separated by periods, the leading `HLAobjectRoot.` is optional. Case sensitive.
    pub fn object_class_by_name(&self, name: &str) -> Option<ObjectClassId> {
        if let Some(id) = self.object_class_index.get(name) {
            return Some(*id);
        }
        let mut qualified = String::with_capacity(OBJECT_ROOT.len() + 1 + name.len());
        qualified.push_str(OBJECT_ROOT);
        qualified.push('.');
        qualified.push_str(name);
        self.object_class_index.get(&qualified).copied()
    }

    /// Fully qualified name of an object class (10.5).
    pub fn object_class_name(&self, id: ObjectClassId) -> Option<&str> {
        self.object_class(id).map(|class| class.qualified_name.as_str())
    }

    /// Superclass of an object class; `None` for the root and for unknown handles.
    pub fn object_class_parent(&self, id: ObjectClassId) -> Option<ObjectClassId> {
        self.object_class(id).and_then(|class| class.parent)
    }

    /// Direct subclasses of an object class (empty for unknown handles).
    pub fn object_class_children(&self, id: ObjectClassId) -> &[ObjectClassId] {
        self.object_class(id).map(|class| class.children.as_slice()).unwrap_or(&[])
    }

    /// Whether `class` is `ancestor` itself or one of its direct or indirect subclasses. O(1).
    pub fn is_object_class_or_subclass(&self, class: ObjectClassId, ancestor: ObjectClassId) -> bool {
        match (self.object_class(class), self.object_class(ancestor)) {
            (Some(class), Some(ancestor)) => {
                ancestor.subtree_first <= class.subtree_first && class.subtree_first <= ancestor.subtree_last
            }
            _ => false,
        }
    }

    /// Whether `class` is a direct or indirect subclass of `ancestor` (not the class itself). O(1).
    pub fn is_object_subclass_of(&self, class: ObjectClassId, ancestor: ObjectClassId) -> bool {
        class != ancestor && self.is_object_class_or_subclass(class, ancestor)
    }

    /// All attributes; the index is the [`AttributeId`].
    pub fn attributes(&self) -> &[Attribute] {
        &self.attributes
    }

    /// The attribute with this handle.
    pub fn attribute(&self, id: AttributeId) -> Option<&Attribute> {
        self.attributes.get(id.index())
    }

    /// Name of an attribute (10.10).
    pub fn attribute_name(&self, id: AttributeId) -> Option<&str> {
        self.attribute(id).map(|attribute| attribute.name.as_str())
    }

    /// Available attributes of a class: inherited and declared (empty for unknown handles).
    pub fn attributes_of(&self, class: ObjectClassId) -> &[AttributeId] {
        self.object_class(class).map(|class| class.attributes.as_slice()).unwrap_or(&[])
    }

    /// Looks up an available attribute of a class by name, including inherited ones (10.9).
    pub fn attribute_by_name(&self, class: ObjectClassId, name: &str) -> Option<AttributeId> {
        self.object_class(class)?.attribute_by_name.get(name).copied()
    }

    /// Whether the attribute is an available attribute of the class. O(1).
    pub fn class_has_attribute(&self, class: ObjectClassId, attribute: AttributeId) -> bool {
        match self.attribute(attribute) {
            Some(attribute) => self.is_object_class_or_subclass(class, attribute.declaring_class),
            None => false,
        }
    }

    /// Available dimensions of an object class (10.21), `None` for unknown handles.
    pub fn object_class_dimensions(&self, class: ObjectClassId) -> Option<&BTreeSet<DimensionId>> {
        self.object_class(class).map(|class| &class.dimensions)
    }

    /// Available directed interactions of an object class: declared and inherited (5.1), sorted by
    /// interaction class handle (empty for unknown handles).
    pub fn directed_interactions_of(&self, class: ObjectClassId) -> &[DirectedInteraction] {
        self.object_class(class).map(|class| class.directed_interactions.as_slice()).unwrap_or(&[])
    }

    /// The available directed interaction of `class` that names exactly `interaction`. O(log n).
    pub fn directed_interaction(
        &self,
        class: ObjectClassId,
        interaction: InteractionClassId,
    ) -> Option<&DirectedInteraction> {
        let list = &self.object_class(class)?.directed_interactions;
        list.binary_search_by_key(&interaction, |entry| entry.interaction_class)
            .ok()
            .map(|index| &list[index])
    }

    // -----------------------------------------------------------------------------------------------
    // Interaction classes and parameters
    // -----------------------------------------------------------------------------------------------

    /// All interaction classes; the index is the [`InteractionClassId`].
    pub fn interaction_classes(&self) -> &[InteractionClass] {
        &self.interaction_classes
    }

    /// The interaction class with this handle.
    pub fn interaction_class(&self, id: InteractionClassId) -> Option<&InteractionClass> {
        self.interaction_classes.get(id.index())
    }

    /// Handle of `HLAinteractionRoot` (always the first interaction class).
    pub fn interaction_root(&self) -> InteractionClassId {
        InteractionClassId(0)
    }

    /// Looks an interaction class up by name as Get Interaction Class Handle does (10.13, 10.1.1): the
    /// name lists all superclasses, the leading `HLAinteractionRoot.` is optional. Case sensitive.
    pub fn interaction_class_by_name(&self, name: &str) -> Option<InteractionClassId> {
        if let Some(id) = self.interaction_class_index.get(name) {
            return Some(*id);
        }
        let mut qualified = String::with_capacity(INTERACTION_ROOT.len() + 1 + name.len());
        qualified.push_str(INTERACTION_ROOT);
        qualified.push('.');
        qualified.push_str(name);
        self.interaction_class_index.get(&qualified).copied()
    }

    /// Fully qualified name of an interaction class (10.14).
    pub fn interaction_class_name(&self, id: InteractionClassId) -> Option<&str> {
        self.interaction_class(id).map(|class| class.qualified_name.as_str())
    }

    /// Superclass of an interaction class; `None` for the root and for unknown handles.
    pub fn interaction_class_parent(&self, id: InteractionClassId) -> Option<InteractionClassId> {
        self.interaction_class(id).and_then(|class| class.parent)
    }

    /// Direct subclasses of an interaction class (empty for unknown handles).
    pub fn interaction_class_children(&self, id: InteractionClassId) -> &[InteractionClassId] {
        self.interaction_class(id).map(|class| class.children.as_slice()).unwrap_or(&[])
    }

    /// Whether `class` is `ancestor` itself or one of its direct or indirect subclasses. O(1).
    pub fn is_interaction_class_or_subclass(
        &self,
        class: InteractionClassId,
        ancestor: InteractionClassId,
    ) -> bool {
        match (self.interaction_class(class), self.interaction_class(ancestor)) {
            (Some(class), Some(ancestor)) => {
                ancestor.subtree_first <= class.subtree_first && class.subtree_first <= ancestor.subtree_last
            }
            _ => false,
        }
    }

    /// Whether `class` is a direct or indirect subclass of `ancestor` (not the class itself). O(1).
    pub fn is_interaction_subclass_of(
        &self,
        class: InteractionClassId,
        ancestor: InteractionClassId,
    ) -> bool {
        class != ancestor && self.is_interaction_class_or_subclass(class, ancestor)
    }

    /// All parameters; the index is the [`ParameterId`].
    pub fn parameters(&self) -> &[Parameter] {
        &self.parameters
    }

    /// The parameter with this handle.
    pub fn parameter(&self, id: ParameterId) -> Option<&Parameter> {
        self.parameters.get(id.index())
    }

    /// Name of a parameter (10.16).
    pub fn parameter_name(&self, id: ParameterId) -> Option<&str> {
        self.parameter(id).map(|parameter| parameter.name.as_str())
    }

    /// Available parameters of a class: inherited and declared (empty for unknown handles).
    pub fn parameters_of(&self, class: InteractionClassId) -> &[ParameterId] {
        self.interaction_class(class).map(|class| class.parameters.as_slice()).unwrap_or(&[])
    }

    /// Looks up an available parameter of a class by name, including inherited ones (10.15).
    pub fn parameter_by_name(&self, class: InteractionClassId, name: &str) -> Option<ParameterId> {
        self.interaction_class(class)?.parameter_by_name.get(name).copied()
    }

    /// Whether the parameter is an available parameter of the class. O(1).
    pub fn class_has_parameter(&self, class: InteractionClassId, parameter: ParameterId) -> bool {
        match self.parameter(parameter) {
            Some(parameter) => self.is_interaction_class_or_subclass(class, parameter.declaring_class),
            None => false,
        }
    }

    /// Available dimensions of an interaction class (10.22), `None` for unknown handles.
    pub fn interaction_class_dimensions(&self, class: InteractionClassId) -> Option<&BTreeSet<DimensionId>> {
        self.interaction_class(class).map(|class| &class.dimensions)
    }

    // -----------------------------------------------------------------------------------------------
    // Dimensions, transportation types, update rates, switches, time, data types
    // -----------------------------------------------------------------------------------------------

    /// All dimensions; the index is the [`DimensionId`].
    pub fn dimensions(&self) -> &[Dimension] {
        &self.dimensions
    }

    /// The dimension with this handle.
    pub fn dimension(&self, id: DimensionId) -> Option<&Dimension> {
        self.dimensions.get(id.index())
    }

    /// Looks a dimension up by name (10.23).
    pub fn dimension_by_name(&self, name: &str) -> Option<DimensionId> {
        self.dimension_index.get(name).copied()
    }

    /// Name of a dimension (10.24).
    pub fn dimension_name(&self, id: DimensionId) -> Option<&str> {
        self.dimension(id).map(|dimension| dimension.name.as_str())
    }

    /// Upper bound of a dimension as given by the FDD (10.25). `None` for unknown handles and for
    /// dimensions without an upper bound in the FDD.
    pub fn dimension_upper_bound(&self, id: DimensionId) -> Option<u64> {
        self.dimension(id).and_then(|dimension| dimension.upper_bound)
    }

    /// All transportation types; the index is the [`TransportationId`].
    pub fn transportations(&self) -> &[Transportation] {
        &self.transportations
    }

    /// The transportation type with this handle.
    pub fn transportation(&self, id: TransportationId) -> Option<&Transportation> {
        self.transportations.get(id.index())
    }

    /// Looks a transportation type up by name (10.19).
    pub fn transportation_by_name(&self, name: &str) -> Option<TransportationId> {
        self.transportation_index.get(name).copied()
    }

    /// Name of a transportation type (10.20).
    pub fn transportation_name(&self, id: TransportationId) -> Option<&str> {
        self.transportation(id).map(|transportation| transportation.name.as_str())
    }

    /// All update rates; the index is the [`UpdateRateId`].
    pub fn update_rates(&self) -> &[UpdateRate] {
        &self.update_rates
    }

    /// The update rate with this index.
    pub fn update_rate(&self, id: UpdateRateId) -> Option<&UpdateRate> {
        self.update_rates.get(id.index())
    }

    /// Looks an update rate designator up.
    pub fn update_rate_by_name(&self, name: &str) -> Option<UpdateRateId> {
        self.update_rate_index.get(name).copied()
    }

    /// Maximum update rate of an update rate designator (10.11).
    pub fn update_rate_value(&self, name: &str) -> Option<f64> {
        self.update_rate_by_name(name).and_then(|id| self.update_rate(id)).map(|rate| rate.rate)
    }

    /// The switches table: the values the modules specify, defaults for all other switches.
    pub fn switches(&self) -> &Switches {
        &self.switches
    }

    /// Whether a module specified this switch (otherwise [`Fdd::switches`] holds the default).
    pub fn is_switch_specified(&self, switch: Switch) -> bool {
        self.specified_switches.contains(&switch)
    }

    /// Whether the switches table is final. It becomes final with the first successful [`Fdd::merge`]
    /// (the modules of Create Federation Execution): from then on a module may only repeat the current
    /// value of a switch (4.1.4.1).
    pub fn switches_final(&self) -> bool {
        self.switches_final
    }

    /// Logical time data types named by the modules (first definition found).
    pub fn time(&self) -> &TimeTypes {
        &self.time
    }

    /// All data types in order of first appearance.
    pub fn data_types(&self) -> &[DataType] {
        &self.data_types
    }

    /// Looks a data type up by name.
    pub fn data_type(&self, name: &str) -> Option<&DataType> {
        self.data_type_index.get(name).and_then(|index| self.data_types.get(*index as usize))
    }

    // -----------------------------------------------------------------------------------------------
    // Modules
    // -----------------------------------------------------------------------------------------------

    /// All loaded modules in load order; the first one is the MIM.
    pub fn modules(&self) -> &[LoadedModule] {
        &self.modules
    }

    /// The first loaded module with this designator.
    pub fn module(&self, designator: &str) -> Option<&LoadedModule> {
        self.modules.iter().find(|module| module.designator == designator)
    }

    /// The MIM module.
    pub fn mim(&self) -> Option<&LoadedModule> {
        self.modules.iter().find(|module| module.is_mim)
    }

    /// Designator of the MIM (MOM attribute `HLAMIMdesignator`).
    pub fn mim_designator(&self) -> &str {
        self.mim().map(|module| module.designator.as_str()).unwrap_or(STANDARD_MIM_DESIGNATOR)
    }

    /// Designators of the FOM modules that added or modified something, in load order, without the MIM:
    /// the content of the MOM attribute `HLAFOMmoduleDesignatorList` of the federation (4.1.4.2).
    pub fn contributing_module_designators(&self) -> Vec<&str> {
        self.modules
            .iter()
            .filter(|module| !module.is_mim && module.contributed)
            .map(|module| module.designator.as_str())
            .collect()
    }

    // -----------------------------------------------------------------------------------------------
    // Derived tables
    // -----------------------------------------------------------------------------------------------

    /// Recomputes everything that follows from inheritance: available attributes, parameters, dimensions
    /// and directed interactions, and the subtree intervals used by the subclass tests.
    ///
    /// Relies on a superclass always having a smaller id than its subclasses.
    pub(crate) fn rebuild_derived(&mut self) -> Result<(), NameCollision> {
        for index in 0..self.object_classes.len() {
            let inherited = match self.object_classes[index].parent {
                Some(parent) if parent.index() < index => {
                    let parent = &self.object_classes[parent.index()];
                    (
                        parent.attributes.clone(),
                        parent.attribute_by_name.clone(),
                        parent.dimensions.clone(),
                        parent.directed_interactions.clone(),
                    )
                }
                _ => (Vec::new(), BTreeMap::new(), BTreeSet::new(), Vec::new()),
            };
            let (mut attributes, mut by_name, mut dimensions, mut directed) = inherited;
            let class = &mut self.object_classes[index];
            for &declared in &class.declared_attributes {
                let name = &self.attributes[declared.index()].name;
                if let Some(&inherited) = by_name.get(name) {
                    return Err(NameCollision::Attribute { class: class.id, declared, inherited });
                }
                by_name.insert(name.clone(), declared);
                attributes.push(declared);
            }
            dimensions.extend(class.declared_dimensions.iter().copied());
            for &declared in &class.declared_directed_interactions {
                match directed
                    .binary_search_by_key(&declared.interaction_class, |entry| entry.interaction_class)
                {
                    Ok(position) => directed[position] = declared,
                    Err(position) => directed.insert(position, declared),
                }
            }
            class.attributes = attributes;
            class.attribute_by_name = by_name;
            class.dimensions = dimensions;
            class.directed_interactions = directed;
        }

        for index in 0..self.interaction_classes.len() {
            let inherited = match self.interaction_classes[index].parent {
                Some(parent) if parent.index() < index => {
                    let parent = &self.interaction_classes[parent.index()];
                    (parent.parameters.clone(), parent.parameter_by_name.clone(), parent.dimensions.clone())
                }
                _ => (Vec::new(), BTreeMap::new(), BTreeSet::new()),
            };
            let (mut parameters, mut by_name, mut dimensions) = inherited;
            let class = &mut self.interaction_classes[index];
            for &declared in &class.declared_parameters {
                let name = &self.parameters[declared.index()].name;
                if let Some(&inherited) = by_name.get(name) {
                    return Err(NameCollision::Parameter { class: class.id, declared, inherited });
                }
                by_name.insert(name.clone(), declared);
                parameters.push(declared);
            }
            dimensions.extend(class.declared_dimensions.iter().copied());
            class.parameters = parameters;
            class.parameter_by_name = by_name;
            class.dimensions = dimensions;
        }

        let children: Vec<Vec<usize>> = self
            .object_classes
            .iter()
            .map(|class| class.children.iter().map(|child| child.index()).collect())
            .collect();
        let roots: Vec<usize> = self
            .object_classes
            .iter()
            .filter(|class| class.parent.is_none())
            .map(|class| class.id.index())
            .collect();
        for (class, (first, last)) in self.object_classes.iter_mut().zip(subtree_intervals(&children, &roots))
        {
            class.subtree_first = first;
            class.subtree_last = last;
        }

        let children: Vec<Vec<usize>> = self
            .interaction_classes
            .iter()
            .map(|class| class.children.iter().map(|child| child.index()).collect())
            .collect();
        let roots: Vec<usize> = self
            .interaction_classes
            .iter()
            .filter(|class| class.parent.is_none())
            .map(|class| class.id.index())
            .collect();
        for (class, (first, last)) in
            self.interaction_classes.iter_mut().zip(subtree_intervals(&children, &roots))
        {
            class.subtree_first = first;
            class.subtree_last = last;
        }
        Ok(())
    }
}

/// Pre-order number of every node and the largest pre-order number in its subtree.
fn subtree_intervals(children: &[Vec<usize>], roots: &[usize]) -> Vec<(u32, u32)> {
    let mut intervals = vec![(0u32, 0u32); children.len()];
    let mut counter = 0u32;
    let mut stack: Vec<(usize, usize)> = Vec::new();
    for &root in roots {
        if root >= children.len() {
            continue;
        }
        intervals[root].0 = counter;
        counter += 1;
        stack.push((root, 0));
        while let Some(top) = stack.last_mut() {
            let (node, next) = *top;
            match children[node].get(next) {
                Some(&child) if child < children.len() => {
                    top.1 += 1;
                    intervals[child].0 = counter;
                    counter += 1;
                    stack.push((child, 0));
                }
                Some(_) => top.1 += 1,
                None => {
                    intervals[node].1 = counter - 1;
                    stack.pop();
                }
            }
        }
    }
    intervals
}

#[cfg(test)]
mod tests {
    use super::subtree_intervals;

    #[test]
    fn intervals_cover_exactly_the_subtree() {
        // 0 -> {1, 4}, 1 -> {2, 3}, 4 -> {5}; node 6 is a second root.
        let children = vec![vec![1, 4], vec![2, 3], vec![], vec![], vec![5], vec![], vec![]];
        let intervals = subtree_intervals(&children, &[0, 6]);
        assert_eq!(intervals, [(0, 5), (1, 3), (2, 2), (3, 3), (4, 5), (5, 5), (6, 6)]);
    }

    #[test]
    fn intervals_do_not_depend_on_ids_being_in_tree_order() {
        // Node 3 was appended later under node 1, which comes after node 2 in its parent's list.
        let children = vec![vec![2, 1], vec![3], vec![], vec![]];
        let intervals = subtree_intervals(&children, &[0]);
        assert_eq!(intervals, [(0, 3), (2, 3), (1, 1), (3, 3)]);
        let inside = |node: usize, ancestor: usize| {
            intervals[ancestor].0 <= intervals[node].0 && intervals[node].0 <= intervals[ancestor].1
        };
        assert!(inside(3, 1) && inside(3, 0) && !inside(3, 2) && !inside(2, 1) && !inside(1, 3));
    }

    #[test]
    fn broken_child_lists_are_skipped() {
        let children = vec![vec![7, 1], vec![]];
        assert_eq!(subtree_intervals(&children, &[0, 9]), [(0, 1), (1, 1)]);
        assert!(subtree_intervals(&[], &[0]).is_empty());
    }
}

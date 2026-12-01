//! Combining modules into the FDD: the rejection rules of 4.1.4.1 and the module merging rules of
//! IEEE 1516.2 (scaffolding classes, repeated definitions, 2025 extended merging).
//!
//! A merge works on a copy of the FDD and replaces the original only when every module of the call was
//! accepted, so a failed call leaves no trace (4.1.4.1).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use crate::error::FomError;
use crate::fdd::*;
use crate::ids::*;
use crate::model::*;

/// What kind of FDD content a module added.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ChangeCategory {
    /// A new object class (full definition).
    ObjectClass,
    /// A new attribute of a new or existing object class.
    Attribute,
    /// A new interaction class (full definition).
    InteractionClass,
    /// A new parameter of a new or existing interaction class.
    Parameter,
    /// A new directed interaction of an object class.
    DirectedInteraction,
    /// A dimension newly associated with an object class or interaction class.
    ClassDimension,
    /// A new row of the dimension table.
    Dimension,
    /// A new transportation type.
    Transportation,
    /// A new update rate.
    UpdateRate,
    /// A switch that no earlier module specified.
    Switch,
    /// A new data type, or enumerators / alternatives added to an existing one.
    DataType,
    /// A logical time data type name.
    Time,
}

impl ChangeCategory {
    /// Whether a change of this category makes a module appear in the MOM designator list (4.1.4.2
    /// names classes, directed interactions, dimensions, transportations, update rates and switches).
    pub fn counts_as_contribution(self) -> bool {
        !matches!(self, ChangeCategory::DataType | ChangeCategory::Time)
    }
}

impl fmt::Display for ChangeCategory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            ChangeCategory::ObjectClass => "object class",
            ChangeCategory::Attribute => "attribute",
            ChangeCategory::InteractionClass => "interaction class",
            ChangeCategory::Parameter => "parameter",
            ChangeCategory::DirectedInteraction => "directed interaction",
            ChangeCategory::ClassDimension => "class dimension",
            ChangeCategory::Dimension => "dimension",
            ChangeCategory::Transportation => "transportation type",
            ChangeCategory::UpdateRate => "update rate",
            ChangeCategory::Switch => "switch",
            ChangeCategory::DataType => "data type",
            ChangeCategory::Time => "time representation",
        })
    }
}

/// One addition a module made to the FDD.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FddChange {
    /// Kind of content.
    pub category: ChangeCategory,
    /// The item, for example `HLAobjectRoot.Food.Drink.Soda.Organic`.
    pub item: String,
}

/// Outcome of a merge for one module.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModuleMergeReport {
    /// Designator of the module.
    pub designator: String,
    /// Whether the module added or modified classes, directed interactions, dimensions, transportation
    /// types, update rates or switches (4.1.4.2). `false` for modules that only repeat known definitions
    /// or only add data types.
    pub contributed: bool,
    /// A module with this designator and identical content was loaded before; it is not stored again.
    pub already_loaded: bool,
    /// Everything the module added, in the order it was added.
    pub changes: Vec<FddChange>,
}

/// Outcome of [`Fdd::merge`]: one entry per supplied module, in the order supplied.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MergeReport {
    /// Per-module results.
    pub modules: Vec<ModuleMergeReport>,
}

impl MergeReport {
    /// The first entry for a designator.
    pub fn module(&self, designator: &str) -> Option<&ModuleMergeReport> {
        self.modules.iter().find(|module| module.designator == designator)
    }

    /// Designators of the modules that contributed to the FDD (see [`ModuleMergeReport::contributed`]).
    pub fn contributing_designators(&self) -> Vec<&str> {
        self.modules
            .iter()
            .filter(|module| module.contributed)
            .map(|module| module.designator.as_str())
            .collect()
    }
}

impl Fdd {
    /// Merges the FOM modules of one Create Federation Execution or Join Federation Execution call.
    ///
    /// The call is atomic: on any error the FDD is unchanged. Existing ids never change; new items get
    /// the next ids in the order of the modules and of their documents. Modules of one call may depend on
    /// each other in any order (an extension may precede the module it extends).
    ///
    /// Rejected with an `Inconsistent` error (4.1.4.1):
    /// * an attribute whose transportation or order differs from the same attribute of the same class;
    /// * an interaction class whose transportation or order differs from the same class;
    /// * a dimension whose upper bound or value when unspecified differs;
    /// * a transportation type whose reliability differs;
    /// * an update rate whose rate differs;
    /// * a switch whose value differs from the value another module specified, or, once the switches
    ///   table is final, from the current value;
    /// * a data type that is not equivalent to the existing data type of that name (enumerated types
    ///   and extendable variant records may gain enumerators and alternatives);
    /// * a class that ends up without a full definition, and any reference that does not resolve
    ///   (transportation type, dimension, data type, directed interaction, referenced class).
    ///
    /// The first successful call (the Create Federation Execution modules) makes the switches table
    /// final: unspecified switches keep their defaults from then on.
    pub fn merge(&mut self, modules: &[FomModule]) -> Result<MergeReport, FomError> {
        let report = self.merge_modules(modules, false)?;
        self.switches_final = true;
        Ok(report)
    }

    pub(crate) fn merge_modules(
        &mut self,
        modules: &[FomModule],
        is_mim: bool,
    ) -> Result<MergeReport, FomError> {
        // Work on a copy; the (large) module contents are not part of the copy.
        let loaded = std::mem::take(&mut self.modules);
        let mut work = self.clone();
        self.modules = loaded;

        let mut merger = Merger::new(&mut work, modules);
        merger.run()?;
        let Merger { changes, .. } = merger;

        let mut stored = std::mem::take(&mut self.modules);
        let mut report = MergeReport { modules: Vec::with_capacity(modules.len()) };
        for (module, changes) in modules.iter().zip(changes) {
            let contributed = changes.iter().any(|change| change.category.counts_as_contribution());
            let already_loaded = stored
                .iter()
                .any(|known| known.designator == module.designator && known.content == module.content);
            if !already_loaded {
                stored.push(LoadedModule {
                    designator: module.designator.clone(),
                    content: module.content.clone(),
                    is_mim,
                    contributed,
                });
            }
            report.modules.push(ModuleMergeReport {
                designator: module.designator.clone(),
                contributed,
                already_loaded,
                changes,
            });
        }
        work.modules = stored;
        *self = work;
        Ok(report)
    }
}

fn inconsistent(module: &FomModule, path: &str, reason: impl Into<String>) -> FomError {
    FomError::Inconsistent {
        designator: module.designator().to_owned(),
        path: path.to_owned(),
        reason: reason.into(),
    }
}

fn show<T: fmt::Display>(value: &Option<T>) -> String {
    match value {
        Some(value) => format!("'{value}'"),
        None => "unspecified".to_owned(),
    }
}

fn yes_no(value: bool) -> &'static str {
    if value { "Yes" } else { "No" }
}

/// A reference by name that must resolve once all modules of the call are merged.
struct PendingReference {
    module: usize,
    path: String,
    name: String,
}

struct Merger<'a> {
    fdd: &'a mut Fdd,
    modules: &'a [FomModule],
    /// Additions per module.
    changes: Vec<Vec<FddChange>>,
    attribute_index: BTreeMap<(ObjectClassId, String), AttributeId>,
    parameter_index: BTreeMap<(InteractionClassId, String), ParameterId>,
    /// Attributes and parameters added by this call, with the module that added them.
    new_attributes: BTreeMap<AttributeId, usize>,
    new_parameters: BTreeMap<ParameterId, usize>,
    /// Classes created by this call that have no full definition yet, with the module that named them first.
    undefined_objects: BTreeMap<ObjectClassId, usize>,
    undefined_interactions: BTreeMap<InteractionClassId, usize>,
    /// Data types created by this call from an extension-only definition.
    partial_types: BTreeMap<String, usize>,
    /// Variant records that received alternatives from more than one definition.
    extended_variants: BTreeMap<String, usize>,
    data_type_references: Vec<PendingReference>,
    object_class_references: Vec<PendingReference>,
}

impl<'a> Merger<'a> {
    fn new(fdd: &'a mut Fdd, modules: &'a [FomModule]) -> Self {
        let attribute_index = fdd
            .attributes
            .iter()
            .map(|attribute| ((attribute.declaring_class, attribute.name.clone()), attribute.id))
            .collect();
        let parameter_index = fdd
            .parameters
            .iter()
            .map(|parameter| ((parameter.declaring_class, parameter.name.clone()), parameter.id))
            .collect();
        Merger {
            fdd,
            modules,
            changes: vec![Vec::new(); modules.len()],
            attribute_index,
            parameter_index,
            new_attributes: BTreeMap::new(),
            new_parameters: BTreeMap::new(),
            undefined_objects: BTreeMap::new(),
            undefined_interactions: BTreeMap::new(),
            partial_types: BTreeMap::new(),
            extended_variants: BTreeMap::new(),
            data_type_references: Vec::new(),
            object_class_references: Vec::new(),
        }
    }

    fn module(&self, index: usize) -> &'a FomModule {
        let modules: &'a [FomModule] = self.modules;
        &modules[index]
    }

    fn change(&mut self, module: usize, category: ChangeCategory, item: impl Into<String>) {
        self.changes[module].push(FddChange { category, item: item.into() });
    }

    fn data_type_reference(&mut self, module: usize, path: &str, name: Option<&str>) {
        if let Some(name) = name {
            // "NA" stands for "no data type".
            if name != "NA" {
                self.data_type_references.push(PendingReference {
                    module,
                    path: path.to_owned(),
                    name: name.to_owned(),
                });
            }
        }
    }

    fn run(&mut self) -> Result<(), FomError> {
        // The tables are merged first so that classes of any module can refer to transportation types
        // and dimensions of any other module of the same call; then interaction classes (directed
        // interactions refer to them), then object classes.
        for index in 0..self.modules.len() {
            self.tables(index)?;
        }
        for index in 0..self.modules.len() {
            if let Some(root) = self.module(index).interaction_root() {
                self.interaction_class(index, root, None)?;
            }
        }
        for index in 0..self.modules.len() {
            if let Some(root) = self.module(index).object_root() {
                self.object_class(index, root, None)?;
            }
        }
        self.validate()
    }

    fn tables(&mut self, m: usize) -> Result<(), FomError> {
        let module = self.module(m);

        for def in module.transportations() {
            let path = format!("transportation {}", def.name);
            match self.fdd.transportation_index.get(&def.name) {
                Some(&id) => {
                    let existing = &self.fdd.transportations[id.index()];
                    if existing.reliable != def.reliable {
                        return Err(inconsistent(
                            module,
                            &path,
                            format!(
                                "reliable is '{}' but the current FDD defines '{}'",
                                yes_no(def.reliable),
                                yes_no(existing.reliable)
                            ),
                        ));
                    }
                }
                None => {
                    let id = TransportationId::next(self.fdd.transportations.len());
                    self.fdd.transportations.push(Transportation {
                        id,
                        name: def.name.clone(),
                        reliable: def.reliable,
                        semantics: def.semantics.clone(),
                    });
                    self.fdd.transportation_index.insert(def.name.clone(), id);
                    self.change(m, ChangeCategory::Transportation, def.name.clone());
                }
            }
        }

        for def in module.dimensions() {
            let path = format!("dimension {}", def.name);
            match self.fdd.dimension_index.get(&def.name) {
                Some(&id) => {
                    let existing = &self.fdd.dimensions[id.index()];
                    if existing.upper_bound != def.upper_bound {
                        return Err(inconsistent(
                            module,
                            &path,
                            format!(
                                "upperBound is {} but the current FDD defines {}",
                                show(&def.upper_bound),
                                show(&existing.upper_bound)
                            ),
                        ));
                    }
                    if existing.value != def.value {
                        return Err(inconsistent(
                            module,
                            &path,
                            format!(
                                "the value when unspecified is {} but the current FDD defines {}",
                                show(&def.value),
                                show(&existing.value)
                            ),
                        ));
                    }
                }
                None => {
                    let id = DimensionId::next(self.fdd.dimensions.len());
                    self.fdd.dimensions.push(Dimension {
                        id,
                        name: def.name.clone(),
                        input_data_types: def.input_data_types.clone(),
                        input_data_description: def.input_data_description.clone(),
                        upper_bound: def.upper_bound,
                        normalization: def.normalization.clone(),
                        output_data_semantics: def.output_data_semantics.clone(),
                        value: def.value,
                    });
                    self.fdd.dimension_index.insert(def.name.clone(), id);
                    self.change(m, ChangeCategory::Dimension, def.name.clone());
                    for data_type in &def.input_data_types {
                        self.data_type_reference(m, &path, Some(data_type));
                    }
                }
            }
        }

        for def in module.update_rates() {
            let path = format!("updateRate {}", def.name);
            match self.fdd.update_rate_index.get(&def.name) {
                Some(&id) => {
                    let existing = &self.fdd.update_rates[id.index()];
                    if existing.rate != def.rate {
                        return Err(inconsistent(
                            module,
                            &path,
                            format!("rate is '{}' but the current FDD defines '{}'", def.rate, existing.rate),
                        ));
                    }
                }
                None => {
                    let id = UpdateRateId::next(self.fdd.update_rates.len());
                    self.fdd.update_rates.push(UpdateRate {
                        id,
                        name: def.name.clone(),
                        rate: def.rate,
                        semantics: def.semantics.clone(),
                    });
                    self.fdd.update_rate_index.insert(def.name.clone(), id);
                    self.change(m, ChangeCategory::UpdateRate, def.name.clone());
                }
            }
        }

        for (&switch, &value) in module.switches() {
            let current = self.fdd.switches.get(switch);
            if self.fdd.switches_final || self.fdd.specified_switches.contains(&switch) {
                if current != value {
                    return Err(inconsistent(
                        module,
                        &format!("switch {}", switch.name()),
                        format!("the value is '{value}' but the current FDD defines '{current}'"),
                    ));
                }
            } else {
                self.fdd.switches.set(switch, value);
                self.fdd.specified_switches.insert(switch);
                self.change(m, ChangeCategory::Switch, switch.name());
            }
        }

        let time = module.time();
        if self.fdd.time.logical_time.is_none()
            && let Some(name) = &time.logical_time
        {
            self.fdd.time.logical_time = Some(name.clone());
            self.change(m, ChangeCategory::Time, format!("logicalTime {name}"));
            self.data_type_reference(m, "time/logicalTime", Some(name));
        }
        if self.fdd.time.logical_time_interval.is_none()
            && let Some(name) = &time.logical_time_interval
        {
            self.fdd.time.logical_time_interval = Some(name.clone());
            self.change(m, ChangeCategory::Time, format!("logicalTimeInterval {name}"));
            self.data_type_reference(m, "time/logicalTimeInterval", Some(name));
        }

        for data_type in module.data_types() {
            let name = data_type.name();
            let path = format!("dataType {name}");
            match self.fdd.data_type_index.get(name).copied() {
                None => {
                    let index = u32::try_from(self.fdd.data_types.len()).unwrap_or(u32::MAX);
                    self.fdd.data_types.push(data_type.clone());
                    self.fdd.data_type_index.insert(name.to_owned(), index);
                    if is_extension_only(data_type) {
                        self.partial_types.insert(name.to_owned(), m);
                    }
                    self.change(m, ChangeCategory::DataType, name);
                }
                Some(index) => {
                    let existing = &mut self.fdd.data_types[index as usize];
                    let outcome = merge_data_type(existing, data_type)
                        .map_err(|reason| inconsistent(module, &path, reason))?;
                    if outcome.extended_variant {
                        self.extended_variants.entry(name.to_owned()).or_insert(m);
                    }
                    if outcome.changed {
                        self.change(m, ChangeCategory::DataType, format!("{name} (extended)"));
                    }
                }
            }
            self.data_type_internal_references(m, &path, data_type);
        }
        Ok(())
    }

    fn data_type_internal_references(&mut self, m: usize, path: &str, data_type: &DataType) {
        match data_type {
            DataType::Basic(_) => {}
            DataType::Simple(simple) => self.data_type_reference(m, path, simple.representation.as_deref()),
            DataType::Enumerated(enumerated) => {
                self.data_type_reference(m, path, enumerated.representation.as_deref());
            }
            DataType::Array(array) => self.data_type_reference(m, path, array.data_type.as_deref()),
            DataType::FixedRecord(record) => {
                for field in &record.fields {
                    self.data_type_reference(m, path, field.data_type.as_deref());
                }
            }
            DataType::VariantRecord(variant) => {
                self.data_type_reference(m, path, variant.data_type.as_deref());
                for alternative in &variant.alternatives {
                    self.data_type_reference(m, path, alternative.data_type.as_deref());
                }
            }
            DataType::Reference(reference) => {
                self.data_type_reference(m, path, Some(&reference.representation));
                self.object_class_references.push(PendingReference {
                    module: m,
                    path: path.to_owned(),
                    name: reference.reference_class.clone(),
                });
            }
        }
    }

    fn transportation(
        &self,
        module: &FomModule,
        path: &str,
        name: &str,
    ) -> Result<TransportationId, FomError> {
        self.fdd.transportation_index.get(name).copied().ok_or_else(|| {
            inconsistent(
                module,
                path,
                format!(
                    "the transportation type '{name}' is not defined in the current FDD or in the supplied modules"
                ),
            )
        })
    }

    fn dimension(&self, module: &FomModule, path: &str, name: &str) -> Result<DimensionId, FomError> {
        self.fdd.dimension_index.get(name).copied().ok_or_else(|| {
            inconsistent(
                module,
                path,
                format!(
                    "the dimension '{name}' is not defined in the current FDD or in the supplied modules"
                ),
            )
        })
    }

    fn interaction_class(
        &mut self,
        m: usize,
        def: &InteractionClassDef,
        parent: Option<InteractionClassId>,
    ) -> Result<(), FomError> {
        let module = self.module(m);
        let qualified = match parent {
            Some(parent) => {
                format!("{}.{}", self.fdd.interaction_classes[parent.index()].qualified_name, def.name)
            }
            None => def.name.clone(),
        };
        let path = format!("interactionClass {qualified}");

        let id = match self.fdd.interaction_class_index.get(&qualified) {
            Some(&id) => id,
            None => {
                let id = InteractionClassId::next(self.fdd.interaction_classes.len());
                self.fdd.interaction_classes.push(InteractionClass {
                    id,
                    name: def.name.clone(),
                    qualified_name: qualified.clone(),
                    parent,
                    children: Vec::new(),
                    sharing: Sharing::Neither,
                    transportation: TransportationId(0),
                    order: OrderType::Receive,
                    semantics: None,
                    declared_parameters: Vec::new(),
                    parameters: Vec::new(),
                    parameter_by_name: BTreeMap::new(),
                    declared_dimensions: Vec::new(),
                    dimensions: BTreeSet::new(),
                    defined: false,
                    subtree_first: 0,
                    subtree_last: 0,
                });
                if let Some(parent) = parent {
                    self.fdd.interaction_classes[parent.index()].children.push(id);
                }
                self.fdd.interaction_class_index.insert(qualified.clone(), id);
                self.undefined_interactions.insert(id, m);
                id
            }
        };

        if let (Some(transportation), Some(order)) = (&def.transportation, def.order) {
            let transportation_id = self.transportation(module, &path, transportation)?;
            let existing = &self.fdd.interaction_classes[id.index()];
            if existing.defined {
                if existing.transportation != transportation_id {
                    let current = &self.fdd.transportations[existing.transportation.index()].name;
                    return Err(inconsistent(
                        module,
                        &path,
                        format!(
                            "transportation is '{transportation}' but the current FDD defines '{current}'"
                        ),
                    ));
                }
                if existing.order != order {
                    return Err(inconsistent(
                        module,
                        &path,
                        format!("order is '{order}' but the current FDD defines '{}'", existing.order),
                    ));
                }
                if existing.semantics.is_none() && def.semantics.is_some() {
                    self.fdd.interaction_classes[id.index()].semantics = def.semantics.clone();
                }
            } else {
                let class = &mut self.fdd.interaction_classes[id.index()];
                class.defined = true;
                class.sharing = def.sharing.unwrap_or(Sharing::Neither);
                class.transportation = transportation_id;
                class.order = order;
                class.semantics = def.semantics.clone();
                self.undefined_interactions.remove(&id);
                self.change(m, ChangeCategory::InteractionClass, qualified.clone());
            }
        }

        for name in &def.dimensions {
            let dimension = self.dimension(module, &path, name)?;
            let class = &mut self.fdd.interaction_classes[id.index()];
            if !class.declared_dimensions.contains(&dimension) {
                class.declared_dimensions.push(dimension);
                self.change(m, ChangeCategory::ClassDimension, format!("{qualified}: {name}"));
            }
        }

        for parameter in &def.parameters {
            let key = (id, parameter.name.clone());
            if let Some(&existing) = self.parameter_index.get(&key) {
                // The parameter table of the FDD has no column of its own to compare (4.1.4): a repeated
                // parameter is accepted, the first definition stays.
                let existing = &mut self.fdd.parameters[existing.index()];
                if existing.semantics.is_none() && parameter.semantics.is_some() {
                    existing.semantics = parameter.semantics.clone();
                }
                continue;
            }
            let parameter_id = ParameterId::next(self.fdd.parameters.len());
            let parameter_path = format!("parameter {qualified}.{}", parameter.name);
            self.fdd.parameters.push(Parameter {
                id: parameter_id,
                name: parameter.name.clone(),
                declaring_class: id,
                data_type: parameter.data_type.clone(),
                semantics: parameter.semantics.clone(),
            });
            self.fdd.interaction_classes[id.index()].declared_parameters.push(parameter_id);
            self.parameter_index.insert(key, parameter_id);
            self.new_parameters.insert(parameter_id, m);
            self.data_type_reference(m, &parameter_path, parameter.data_type.as_deref());
            self.change(m, ChangeCategory::Parameter, format!("{qualified}.{}", parameter.name));
        }

        for subclass in &def.subclasses {
            self.interaction_class(m, subclass, Some(id))?;
        }
        Ok(())
    }

    fn object_class(
        &mut self,
        m: usize,
        def: &ObjectClassDef,
        parent: Option<ObjectClassId>,
    ) -> Result<(), FomError> {
        let module = self.module(m);
        let qualified = match parent {
            Some(parent) => {
                format!("{}.{}", self.fdd.object_classes[parent.index()].qualified_name, def.name)
            }
            None => def.name.clone(),
        };
        let path = format!("objectClass {qualified}");

        let id = match self.fdd.object_class_index.get(&qualified) {
            Some(&id) => id,
            None => {
                let id = ObjectClassId::next(self.fdd.object_classes.len());
                self.fdd.object_classes.push(ObjectClass {
                    id,
                    name: def.name.clone(),
                    qualified_name: qualified.clone(),
                    parent,
                    children: Vec::new(),
                    sharing: Sharing::Neither,
                    semantics: None,
                    declared_attributes: Vec::new(),
                    attributes: Vec::new(),
                    attribute_by_name: BTreeMap::new(),
                    declared_dimensions: Vec::new(),
                    dimensions: BTreeSet::new(),
                    declared_directed_interactions: Vec::new(),
                    directed_interactions: Vec::new(),
                    defined: false,
                    subtree_first: 0,
                    subtree_last: 0,
                });
                if let Some(parent) = parent {
                    self.fdd.object_classes[parent.index()].children.push(id);
                }
                self.fdd.object_class_index.insert(qualified.clone(), id);
                self.undefined_objects.insert(id, m);
                id
            }
        };

        if let Some(sharing) = def.sharing {
            let class = &mut self.fdd.object_classes[id.index()];
            if class.defined {
                // Sharing is not among the rejection rules of 4.1.4.1: the first definition stays.
                if class.semantics.is_none() && def.semantics.is_some() {
                    class.semantics = def.semantics.clone();
                }
            } else {
                class.defined = true;
                class.sharing = sharing;
                class.semantics = def.semantics.clone();
                self.undefined_objects.remove(&id);
                self.change(m, ChangeCategory::ObjectClass, qualified.clone());
            }
        }

        for name in &def.dimensions {
            let dimension = self.dimension(module, &path, name)?;
            let class = &mut self.fdd.object_classes[id.index()];
            if !class.declared_dimensions.contains(&dimension) {
                class.declared_dimensions.push(dimension);
                self.change(m, ChangeCategory::ClassDimension, format!("{qualified}: {name}"));
            }
        }

        for attribute in &def.attributes {
            let attribute_path = format!("attribute {qualified}.{}", attribute.name);
            let transportation_id =
                self.transportation(module, &attribute_path, &attribute.transportation)?;
            let key = (id, attribute.name.clone());
            if let Some(&existing) = self.attribute_index.get(&key) {
                let existing = &mut self.fdd.attributes[existing.index()];
                if existing.transportation != transportation_id {
                    let current = &self.fdd.transportations[existing.transportation.index()].name;
                    return Err(inconsistent(
                        module,
                        &attribute_path,
                        format!(
                            "transportation is '{}' but the current FDD defines '{current}'",
                            attribute.transportation
                        ),
                    ));
                }
                if existing.order != attribute.order {
                    return Err(inconsistent(
                        module,
                        &attribute_path,
                        format!(
                            "order is '{}' but the current FDD defines '{}'",
                            attribute.order, existing.order
                        ),
                    ));
                }
                if existing.semantics.is_none() && attribute.semantics.is_some() {
                    existing.semantics = attribute.semantics.clone();
                }
                continue;
            }
            let attribute_id = AttributeId::next(self.fdd.attributes.len());
            self.fdd.attributes.push(Attribute {
                id: attribute_id,
                name: attribute.name.clone(),
                declaring_class: id,
                data_type: attribute.data_type.clone(),
                update_type: attribute.update_type,
                update_condition: attribute.update_condition.clone(),
                value_required: attribute.value_required,
                ownership: attribute.ownership,
                sharing: attribute.sharing,
                transportation: transportation_id,
                order: attribute.order,
                semantics: attribute.semantics.clone(),
            });
            self.fdd.object_classes[id.index()].declared_attributes.push(attribute_id);
            self.attribute_index.insert(key, attribute_id);
            self.new_attributes.insert(attribute_id, m);
            self.data_type_reference(m, &attribute_path, attribute.data_type.as_deref());
            self.change(m, ChangeCategory::Attribute, format!("{qualified}.{}", attribute.name));
        }

        for directed in &def.directed_interactions {
            let Some(target) = self.fdd.interaction_class_by_name(&directed.name) else {
                return Err(inconsistent(
                    module,
                    &path,
                    format!(
                        "the directed interaction '{}' does not name an interaction class of the current FDD \
                         or of the supplied modules",
                        directed.name
                    ),
                ));
            };
            let class = &mut self.fdd.object_classes[id.index()];
            if !class.declared_directed_interactions.iter().any(|known| known.interaction_class == target) {
                class.declared_directed_interactions.push(DirectedInteraction {
                    interaction_class: target,
                    sharing: directed.sharing.unwrap_or(Sharing::Neither),
                    declared_in: id,
                });
                let target_name = self.fdd.interaction_classes[target.index()].qualified_name.clone();
                self.change(m, ChangeCategory::DirectedInteraction, format!("{qualified} -> {target_name}"));
            }
        }

        for subclass in &def.subclasses {
            self.object_class(m, subclass, Some(id))?;
        }
        Ok(())
    }

    /// Checks that hold only for the union of the current FDD and all modules of the call.
    fn validate(&mut self) -> Result<(), FomError> {
        const NO_DEFINITION: &str = "the class has no full definition in the current FDD or in the supplied \
                                     modules (it only appears as scaffolding or as an extension)";
        if let Some((&id, &m)) = self.undefined_objects.iter().next() {
            let path = format!("objectClass {}", self.fdd.object_classes[id.index()].qualified_name);
            return Err(inconsistent(self.module(m), &path, NO_DEFINITION));
        }
        if let Some((&id, &m)) = self.undefined_interactions.iter().next() {
            let path =
                format!("interactionClass {}", self.fdd.interaction_classes[id.index()].qualified_name);
            return Err(inconsistent(self.module(m), &path, NO_DEFINITION));
        }

        for (name, &m) in &self.partial_types {
            let path = format!("dataType {name}");
            match self.fdd.data_type(name) {
                Some(DataType::Enumerated(enumerated)) if enumerated.representation.is_none() => {
                    return Err(inconsistent(
                        self.module(m),
                        &path,
                        "the enumerated data type has no full definition (with a representation) in the \
                         current FDD or in the supplied modules",
                    ));
                }
                Some(DataType::VariantRecord(variant)) if variant.encoding.is_none() => {
                    return Err(inconsistent(
                        self.module(m),
                        &path,
                        "the variant record data type has no full definition (with an encoding) in the \
                         current FDD or in the supplied modules",
                    ));
                }
                _ => {}
            }
        }
        for (name, &m) in &self.extended_variants {
            if let Some(DataType::VariantRecord(variant)) = self.fdd.data_type(name)
                && !variant.is_extendable()
            {
                return Err(inconsistent(
                    self.module(m),
                    &format!("dataType {name}"),
                    format!(
                        "the definitions of the variant record list different alternatives, but its \
                         encoding is {}: only '{EXTENDABLE_VARIANT_RECORD}' can be extended",
                        show(&variant.encoding)
                    ),
                ));
            }
        }

        for reference in &self.data_type_references {
            if !self.fdd.data_type_index.contains_key(&reference.name) {
                return Err(inconsistent(
                    self.module(reference.module),
                    &reference.path,
                    format!(
                        "the data type '{}' is not defined in the current FDD or in the supplied modules",
                        reference.name
                    ),
                ));
            }
        }
        for reference in &self.object_class_references {
            if self.fdd.object_class_by_name(&reference.name).is_none() {
                return Err(inconsistent(
                    self.module(reference.module),
                    &reference.path,
                    format!(
                        "the referenced object class '{}' is not defined in the current FDD or in the \
                         supplied modules",
                        reference.name
                    ),
                ));
            }
        }

        match self.fdd.rebuild_derived() {
            // The rules of the OMT tables that need the merged FDD (omt-fom-tables, see `check::merged`).
            Ok(()) => crate::check::merged(self.fdd, self.modules)
                .map_err(|(m, path, reason)| inconsistent(self.module(m), &path, reason)),
            Err(NameCollision::Attribute { class, declared, inherited }) => {
                // The newer of the two attributes was added by this call; blame its module.
                let newer = declared.max(inherited);
                let m = self.new_attributes.get(&newer).copied().unwrap_or(0);
                let attribute = &self.fdd.attributes[declared.index()];
                let ancestor = &self.fdd.attributes[inherited.index()];
                let path = format!(
                    "attribute {}.{}",
                    self.fdd.object_classes[attribute.declaring_class.index()].qualified_name,
                    attribute.name
                );
                let reason = format!(
                    "class {} would inherit an attribute of the same name from {}",
                    self.fdd.object_classes[class.index()].qualified_name,
                    self.fdd.object_classes[ancestor.declaring_class.index()].qualified_name
                );
                Err(self.collision_error(m, &path, reason))
            }
            Err(NameCollision::Parameter { class, declared, inherited }) => {
                let newer = declared.max(inherited);
                let m = self.new_parameters.get(&newer).copied().unwrap_or(0);
                let parameter = &self.fdd.parameters[declared.index()];
                let ancestor = &self.fdd.parameters[inherited.index()];
                let path = format!(
                    "parameter {}.{}",
                    self.fdd.interaction_classes[parameter.declaring_class.index()].qualified_name,
                    parameter.name
                );
                let reason = format!(
                    "class {} would inherit a parameter of the same name from {}",
                    self.fdd.interaction_classes[class.index()].qualified_name,
                    self.fdd.interaction_classes[ancestor.declaring_class.index()].qualified_name
                );
                Err(self.collision_error(m, &path, reason))
            }
        }
    }

    fn collision_error(&self, m: usize, path: &str, reason: String) -> FomError {
        match self.modules.get(m) {
            Some(module) => inconsistent(module, path, reason),
            None => FomError::Inconsistent { designator: String::new(), path: path.to_owned(), reason },
        }
    }
}

/// Whether a data type definition only extends a type that must be defined elsewhere.
fn is_extension_only(data_type: &DataType) -> bool {
    match data_type {
        DataType::Enumerated(enumerated) => enumerated.representation.is_none(),
        DataType::VariantRecord(variant) => variant.encoding.is_none(),
        _ => false,
    }
}

#[derive(Default)]
struct DataTypeMerge {
    /// The existing definition gained something.
    changed: bool,
    /// Alternatives were added to an existing variant record.
    extended_variant: bool,
}

fn same<T: PartialEq + fmt::Display>(field: &str, new: &Option<T>, old: &Option<T>) -> Result<(), String> {
    if new == old {
        Ok(())
    } else {
        Err(format!("{field} is {} but the current FDD defines {}", show(new), show(old)))
    }
}

/// Header fields of extendable types: an extension leaves them out, two definitions must agree.
fn unify(
    field: &str,
    old: &mut Option<String>,
    new: &Option<String>,
    changed: &mut bool,
) -> Result<(), String> {
    match (old.as_ref(), new) {
        (Some(current), Some(value)) if current != value => {
            Err(format!("{field} is '{value}' but the current FDD defines '{current}'"))
        }
        (None, Some(value)) => {
            *old = Some(value.clone());
            *changed = true;
            Ok(())
        }
        _ => Ok(()),
    }
}

/// Merges a repeated data type definition into the existing one. Prose fields are not compared.
fn merge_data_type(existing: &mut DataType, new: &DataType) -> Result<DataTypeMerge, String> {
    let mut outcome = DataTypeMerge::default();
    match (existing, new) {
        (DataType::Basic(old), DataType::Basic(new)) => {
            same("size", &new.size, &old.size)?;
            same("endian", &new.endian, &old.endian)?;
        }
        (DataType::Simple(old), DataType::Simple(new)) => {
            same("representation", &new.representation, &old.representation)?;
        }
        (DataType::Reference(old), DataType::Reference(new)) => {
            if new.representation != old.representation {
                return Err(format!(
                    "representation is '{}' but the current FDD defines '{}'",
                    new.representation, old.representation
                ));
            }
            if new.reference_class != old.reference_class {
                return Err(format!(
                    "referenceClass is '{}' but the current FDD defines '{}'",
                    new.reference_class, old.reference_class
                ));
            }
            if new.referenced_attribute != old.referenced_attribute {
                return Err(format!(
                    "referencedAttribute is '{}' but the current FDD defines '{}'",
                    new.referenced_attribute, old.referenced_attribute
                ));
            }
        }
        (DataType::Enumerated(old), DataType::Enumerated(new)) => {
            unify("representation", &mut old.representation, &new.representation, &mut outcome.changed)?;
            if old.semantics.is_none() && new.semantics.is_some() {
                old.semantics = new.semantics.clone();
            }
            let known: BTreeMap<String, usize> = old
                .enumerators
                .iter()
                .enumerate()
                .map(|(index, enumerator)| (enumerator.name.clone(), index))
                .collect();
            for enumerator in &new.enumerators {
                match known.get(&enumerator.name) {
                    Some(&index) => {
                        let current = &old.enumerators[index].values;
                        if *current != enumerator.values {
                            return Err(format!(
                                "enumerator '{}' has the value '{}' but the current FDD defines '{}'",
                                enumerator.name,
                                enumerator.values.join(", "),
                                current.join(", ")
                            ));
                        }
                    }
                    None => {
                        old.enumerators.push(enumerator.clone());
                        outcome.changed = true;
                    }
                }
            }
        }
        (DataType::Array(old), DataType::Array(new)) => {
            same("dataType", &new.data_type, &old.data_type)?;
            same("cardinality", &new.cardinality, &old.cardinality)?;
            same("encoding", &new.encoding, &old.encoding)?;
        }
        (DataType::FixedRecord(old), DataType::FixedRecord(new)) => {
            same("encoding", &new.encoding, &old.encoding)?;
            let fields = |record: &FixedRecordData| -> Vec<String> {
                record
                    .fields
                    .iter()
                    .map(|field| format!("{}: {}", field.name, show(&field.data_type)))
                    .collect()
            };
            let (new_fields, old_fields) = (fields(new), fields(old));
            if new_fields != old_fields {
                return Err(format!(
                    "the fields are [{}] but the current FDD defines [{}]",
                    new_fields.join(", "),
                    old_fields.join(", ")
                ));
            }
        }
        (DataType::VariantRecord(old), DataType::VariantRecord(new)) => {
            unify("discriminant", &mut old.discriminant, &new.discriminant, &mut outcome.changed)?;
            unify("dataType", &mut old.data_type, &new.data_type, &mut outcome.changed)?;
            unify("encoding", &mut old.encoding, &new.encoding, &mut outcome.changed)?;
            if old.semantics.is_none() && new.semantics.is_some() {
                old.semantics = new.semantics.clone();
            }
            let known: BTreeMap<Option<String>, usize> = old
                .alternatives
                .iter()
                .enumerate()
                .map(|(index, alternative)| (alternative.enumerator.clone(), index))
                .collect();
            for alternative in &new.alternatives {
                match known.get(&alternative.enumerator) {
                    Some(&index) => {
                        let current = &old.alternatives[index];
                        if current.name != alternative.name || current.data_type != alternative.data_type {
                            return Err(format!(
                                "the alternative for enumerator {} is {} of data type {} but the current FDD \
                                 defines {} of data type {}",
                                show(&alternative.enumerator),
                                show(&alternative.name),
                                show(&alternative.data_type),
                                show(&current.name),
                                show(&current.data_type)
                            ));
                        }
                    }
                    None => {
                        old.alternatives.push(alternative.clone());
                        outcome.changed = true;
                        outcome.extended_variant = true;
                    }
                }
            }
            // A definition that leaves out known alternatives differs just as much as one that adds
            // some: the outcome must not depend on the order of the definitions.
            let repeated = new
                .alternatives
                .iter()
                .filter(|alternative| known.contains_key(&alternative.enumerator))
                .count();
            if repeated < known.len() {
                outcome.extended_variant = true;
            }
        }
        (existing, new) => {
            return Err(format!(
                "the name is defined as a {} but the current FDD defines a {} of that name",
                new.kind(),
                existing.kind()
            ));
        }
    }
    Ok(outcome)
}

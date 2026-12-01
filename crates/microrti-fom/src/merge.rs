//! Combining modules into the FDD: the rejection rules of 1516.1 4.1.4.1 and the merging rules of
//! IEEE 1516.2 (clause 7, Table 56, Annex C) for the tables the FDD keeps: scaffolding classes, repeated
//! definitions, union of classes, enumerators and extendable variant records.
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
    /// Rejected with an `Inconsistent` error (1516.1 4.1.4.1 on the FDD of 4.1.4, by the rules of 1516.2
    /// Table 56 and Annex C):
    /// * an attribute whose transportation or order differs from the same attribute of the same class;
    /// * an object class or interaction class whose sharing differs, an interaction class whose
    ///   transportation or order differs, a directed interaction whose sharing differs;
    /// * a dimension whose upper bound, value when unspecified, set of input data types or normalization
    ///   function (white space aside) differs;
    /// * a transportation type whose reliability differs;
    /// * an update rate whose rate differs;
    /// * a switch whose value differs from the value another module specified, or, once the switches
    ///   table is final, from the current value;
    /// * a data type whose structural columns differ from the existing data type of that name;
    ///   enumerated types gain enumerators and values, but a value may name one enumerator only;
    ///   extendable variant records gain alternatives and enumerators, but an enumerator selects one
    ///   alternative only and `HLAother` is not allowed; other variant records must repeat the same
    ///   alternatives; a definition lists an alternative once;
    /// * a class that ends up without a full definition, and any reference that does not resolve
    ///   (transportation type, dimension, data type, directed interaction, referenced class,
    ///   enumerator of an extendable variant record) or that names several classes.
    ///
    /// The other columns of attributes and parameters, the time representation table and prose are not
    /// compared: the first definition stays. A column that a definition leaves out is taken from a later
    /// one, including the sharing of an interaction class or directed interaction.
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

impl Fdd {
    /// An object class named the way OMT tables name classes: in full, without the root, or by the last
    /// components that identify it (1516.2 4.4.2, 4.5.2). `Err` lists the classes when several match.
    pub(crate) fn object_class_by_partial_name(
        &self,
        name: &str,
    ) -> Result<Option<ObjectClassId>, Vec<String>> {
        resolve_class_name(&self.object_class_index, OBJECT_ROOT, name)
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
    /// Variant records whose definitions list different alternatives or enumerator sets.
    extended_variants: BTreeMap<String, usize>,
    /// Data types defined or repeated by this call, with the last module that did so (the one a conflict
    /// found in the united definition is blamed on).
    touched_types: BTreeMap<String, usize>,
    /// Sharing given for an interaction class that has no full definition yet (1516.2 C.2 2)).
    pending_sharing: BTreeMap<InteractionClassId, Sharing>,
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
            touched_types: BTreeMap::new(),
            pending_sharing: BTreeMap::new(),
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
                    let existing = &mut self.fdd.dimensions[id.index()];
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
                    // `n` and `[n..n+1)` are the same range (1516.2 4.7.2): compare the ranges.
                    if existing.value.map(DimensionDefault::range) != def.value.map(DimensionDefault::range) {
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
                    // The dimension table is complete in the FDD (1516.1 4.1.4): the input data types are
                    // compared as a set and the normalization function without white space (1516.2 Table
                    // 56, C.4 4)); a definition that leaves one out leaves it unspecified. The two
                    // descriptions are prose and are not compared.
                    let mut completed = false;
                    if !def.input_data_types.is_empty() {
                        let given: BTreeSet<&String> = def.input_data_types.iter().collect();
                        let current: BTreeSet<&String> = existing.input_data_types.iter().collect();
                        if current.is_empty() {
                            existing.input_data_types = def.input_data_types.clone();
                            completed = true;
                        } else if given != current {
                            return Err(inconsistent(
                                module,
                                &path,
                                format!(
                                    "the input data types are [{}] but the current FDD defines [{}]",
                                    def.input_data_types.join(", "),
                                    existing.input_data_types.join(", ")
                                ),
                            ));
                        }
                    }
                    match (&existing.normalization, &def.normalization) {
                        (Some(current), Some(given))
                            if without_white_space(current) != without_white_space(given) =>
                        {
                            return Err(inconsistent(
                                module,
                                &path,
                                format!(
                                    "the normalization is '{given}' but the current FDD defines '{current}'"
                                ),
                            ));
                        }
                        (None, Some(_)) => {
                            existing.normalization.clone_from(&def.normalization);
                            completed = true;
                        }
                        _ => {}
                    }
                    complete(&mut existing.input_data_description, &def.input_data_description);
                    complete(&mut existing.output_data_semantics, &def.output_data_semantics);
                    if completed {
                        self.change(m, ChangeCategory::Dimension, format!("{} (completed)", def.name));
                        for data_type in &def.input_data_types {
                            self.data_type_reference(m, &path, Some(data_type));
                        }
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

        // The time representation table is not part of the FDD of 1516.1 4.1.4: it is not compared
        // (1516.2 Table 56 wants identical tables), the first row given stays.
        let time = module.time();
        for (row, given) in
            [("logicalTime", &time.logical_time), ("logicalTimeInterval", &time.logical_time_interval)]
        {
            let Some(name) = given else { continue };
            let current = match row {
                "logicalTime" => &mut self.fdd.time.logical_time,
                _ => &mut self.fdd.time.logical_time_interval,
            };
            if current.is_none() {
                *current = Some(name.clone());
                self.change(m, ChangeCategory::Time, format!("{row} {name}"));
                self.data_type_reference(m, &format!("time/{row}"), Some(name));
            }
        }

        for data_type in module.data_types() {
            let name = data_type.name();
            let path = format!("dataType {name}");
            self.touched_types.insert(name.to_owned(), m);
            // A definition names each alternative once (1516.2 Table 56: one type per named alternative).
            if let DataType::VariantRecord(variant) = data_type
                && let Some(repeated) = repeated_alternative(variant)
            {
                return Err(inconsistent(
                    module,
                    &path,
                    format!("the alternative '{repeated}' is listed twice in one definition"),
                ));
            }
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

        // Sharing is part of the class structure table of the FDD (1516.1 4.1.4) and must agree between
        // all definitions that give it (1516.2 Table 56, C.2 2)), also before the class has its full
        // definition. A definition that leaves it out leaves it unspecified: a later one completes it.
        if let Some(sharing) = def.sharing {
            let class = &self.fdd.interaction_classes[id.index()];
            let slot = SharingSlot::Interaction(id);
            let known = if !class.defined {
                self.pending_sharing.get(&id).copied()
            } else if self.fdd.unspecified_sharing.contains(&slot) {
                None
            } else {
                Some(class.sharing)
            };
            match known {
                Some(current) if current != sharing => {
                    return Err(inconsistent(
                        module,
                        &path,
                        format!("sharing is '{sharing}' but the current FDD defines '{current}'"),
                    ));
                }
                Some(_) => {}
                None if class.defined => {
                    self.fdd.unspecified_sharing.remove(&slot);
                    self.fdd.interaction_classes[id.index()].sharing = sharing;
                    self.change(m, ChangeCategory::InteractionClass, format!("{qualified} (completed)"));
                }
                None => {
                    self.pending_sharing.insert(id, sharing);
                }
            }
        }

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
                complete(&mut self.fdd.interaction_classes[id.index()].semantics, &def.semantics);
            } else {
                let sharing = def.sharing.or_else(|| self.pending_sharing.get(&id).copied());
                if sharing.is_none() {
                    self.fdd.unspecified_sharing.insert(SharingSlot::Interaction(id));
                }
                let class = &mut self.fdd.interaction_classes[id.index()];
                class.defined = true;
                class.sharing = sharing.unwrap_or(Sharing::Neither);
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
                // The parameter table of the FDD has no column of its own (1516.1 4.1.4: transportation and
                // order belong to the class): the data type and semantics are not compared (1516.2 Table
                // 56 asks for more), the first definition stays and a column it left out is completed.
                let parameter_path = format!("parameter {qualified}.{}", parameter.name);
                let existing = &mut self.fdd.parameters[existing.index()];
                let typed = complete(&mut existing.data_type, &parameter.data_type);
                complete(&mut existing.semantics, &parameter.semantics);
                if typed {
                    self.data_type_reference(m, &parameter_path, parameter.data_type.as_deref());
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
                // Regular definitions must agree on sharing (1516.2 table 56, C.2 1)); semantics is prose.
                if class.sharing != sharing {
                    return Err(inconsistent(
                        module,
                        &path,
                        format!("sharing is '{sharing}' but the current FDD defines '{}'", class.sharing),
                    ));
                }
                complete(&mut class.semantics, &def.semantics);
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
                // The attribute table of the FDD keeps only transportation and order (1516.1 4.1.4): the
                // other columns are not compared (1516.2 Table 56 asks for more), the first definition
                // stays and a column it left out is completed.
                let typed = complete(&mut existing.data_type, &attribute.data_type);
                complete(&mut existing.update_type, &attribute.update_type);
                complete(&mut existing.update_condition, &attribute.update_condition);
                complete(&mut existing.value_required, &attribute.value_required);
                complete(&mut existing.ownership, &attribute.ownership);
                complete(&mut existing.sharing, &attribute.sharing);
                complete(&mut existing.semantics, &attribute.semantics);
                if typed {
                    self.data_type_reference(m, &attribute_path, attribute.data_type.as_deref());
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
            let target = match resolve_class_name(
                &self.fdd.interaction_class_index,
                INTERACTION_ROOT,
                &directed.name,
            ) {
                Ok(Some(target)) => target,
                Ok(None) => {
                    return Err(inconsistent(
                        module,
                        &path,
                        format!(
                            "the directed interaction '{}' does not name an interaction class of the current \
                             FDD or of the supplied modules",
                            directed.name
                        ),
                    ));
                }
                Err(candidates) => {
                    return Err(inconsistent(
                        module,
                        &path,
                        format!(
                            "the directed interaction '{}' names several interaction classes: {}",
                            directed.name,
                            candidates.join(", ")
                        ),
                    ));
                }
            };
            let target_name = self.fdd.interaction_classes[target.index()].qualified_name.clone();
            let slot = SharingSlot::Directed(id, target);
            let class = &mut self.fdd.object_classes[id.index()];
            match class
                .declared_directed_interactions
                .iter_mut()
                .find(|known| known.interaction_class == target)
            {
                // A repeated directed interaction must have the same P/S (the directed interaction table is
                // complete in the FDD, 1516.1 4.1.4; 1516.2 Table 56, C.2); a definition that left it out
                // left it unspecified and a later one completes it.
                Some(known) => {
                    let Some(sharing) = directed.sharing else { continue };
                    if self.fdd.unspecified_sharing.remove(&slot) {
                        known.sharing = sharing;
                        self.change(
                            m,
                            ChangeCategory::DirectedInteraction,
                            format!("{qualified} -> {target_name} (completed)"),
                        );
                    } else if sharing != known.sharing {
                        return Err(inconsistent(
                            module,
                            &format!("directedInteraction {qualified} -> {target_name}"),
                            format!("sharing is '{sharing}' but the current FDD defines '{}'", known.sharing),
                        ));
                    }
                }
                None => {
                    class.declared_directed_interactions.push(DirectedInteraction {
                        interaction_class: target,
                        sharing: directed.sharing.unwrap_or(Sharing::Neither),
                        declared_in: id,
                    });
                    if directed.sharing.is_none() {
                        self.fdd.unspecified_sharing.insert(slot);
                    }
                    self.change(
                        m,
                        ChangeCategory::DirectedInteraction,
                        format!("{qualified} -> {target_name}"),
                    );
                }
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
            let reason = match self.fdd.object_class_by_partial_name(&reference.name) {
                Ok(Some(_)) => continue,
                Ok(None) => format!(
                    "the referenced object class '{}' is not defined in the current FDD or in the supplied \
                     modules",
                    reference.name
                ),
                Err(candidates) => format!(
                    "the referenced object class '{}' names several object classes: {}",
                    reference.name,
                    candidates.join(", ")
                ),
            };
            return Err(inconsistent(self.module(reference.module), &reference.path, reason));
        }

        // Rules that hold for the united definition of a data type (1516.2 table 56, C.3).
        for (name, &m) in &self.touched_types {
            let outcome = match self.fdd.data_type(name) {
                Some(DataType::Enumerated(enumerated)) => check_enumerated(enumerated),
                Some(DataType::VariantRecord(variant)) if variant.is_extendable() => {
                    check_extendable_variant(self.fdd, variant)
                }
                _ => Ok(()),
            };
            if let Err(reason) = outcome {
                return Err(inconsistent(self.module(m), &format!("dataType {name}"), reason));
            }
        }

        match self.fdd.rebuild_derived() {
            Ok(()) => Ok(()),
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

/// Resolves a class name written to the depth needed to identify the class (1516.2 4.4.2, 4.5.2, 4.6.2):
/// the full name, the name without the root, or failing these the classes whose name ends with it, as
/// whole components. `Ok(None)` when no class matches, `Err` with the candidates when several do.
fn resolve_class_name<T: Copy>(
    index: &BTreeMap<String, T>,
    root: &str,
    name: &str,
) -> Result<Option<T>, Vec<String>> {
    if let Some(&id) = index.get(name) {
        return Ok(Some(id));
    }
    if let Some(&id) = index.get(&format!("{root}.{name}")) {
        return Ok(Some(id));
    }
    let suffix = format!(".{name}");
    let matches: Vec<(&String, &T)> =
        index.iter().filter(|(qualified, _)| qualified.ends_with(&suffix)).collect();
    match matches.as_slice() {
        [] => Ok(None),
        [(_, id)] => Ok(Some(**id)),
        several => Err(several.iter().map(|(qualified, _)| (*qualified).clone()).collect()),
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
    /// The definitions of a variant record list different alternatives or discriminant enumerators.
    extended_variant: bool,
}

/// A column that a repeated definition may leave out (1516.2 does not say whether an omitted column
/// differs, and Annex D allows incomplete documents): two given values must be equal, a value given only
/// by the new definition completes the existing one.
fn unify<T: PartialEq + Clone + fmt::Display>(
    field: &str,
    old: &mut Option<T>,
    new: &Option<T>,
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

/// A column that is not compared (prose, which 1516.1 4.1.4.1 excludes from the reasons to reject, or a
/// column outside the FDD of 1516.1 4.1.4): the first value given stays, a later definition only fills
/// in what was left out. Returns whether it did.
fn complete<T: Clone>(old: &mut Option<T>, new: &Option<T>) -> bool {
    if old.is_none() && new.is_some() {
        old.clone_from(new);
        true
    } else {
        false
    }
}

/// A text without its white space, so that `linear(x, 0, 9)` and `linear(x,0,9)` compare equal.
fn without_white_space(text: &str) -> String {
    text.chars().filter(|c| !c.is_whitespace()).collect()
}

/// An enumerator value in a form that does not depend on its spelling (`1`, `+1` and `01` are one value).
fn canonical_value(value: &str) -> String {
    let value = value.trim();
    match value.parse::<i128>() {
        Ok(number) => number.to_string(),
        Err(_) => value.to_owned(),
    }
}

/// The items of a discriminant enumerator set (1516.2 4.14.8): enumerators and ranges `[first..last]`
/// separated by commas, without the white space around names, duplicates removed.
fn enumerator_items(set: Option<&str>) -> Vec<String> {
    let mut items: Vec<String> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for item in set.unwrap_or("").split(',') {
        let item = item.trim();
        if item.is_empty() {
            continue;
        }
        let range = item.strip_prefix('[').and_then(|rest| rest.strip_suffix(']'));
        let normalized = match range.and_then(|range| range.split_once("..")) {
            Some((first, last)) => format!("[{}..{}]", first.trim(), last.trim()),
            None => item.to_owned(),
        };
        if seen.insert(normalized.clone()) {
            items.push(normalized);
        }
    }
    items
}

/// The first alternative name that a variant record definition lists twice.
fn repeated_alternative(variant: &VariantRecordData) -> Option<&str> {
    let mut names = BTreeSet::new();
    variant
        .alternatives
        .iter()
        .filter_map(|alternative| alternative.name.as_deref().filter(|name| *name != "NA"))
        .find(|name| !names.insert(*name))
}

/// What identifies an alternative across definitions: its name (1516.2 table 56 unites named
/// alternatives), or the enumerator set of an alternative without a name.
fn alternative_key(alternative: &Alternative) -> String {
    match alternative.name.as_deref() {
        Some(name) if name != "NA" => name.to_owned(),
        _ => format!("[{}]", enumerator_items(alternative.enumerator.as_deref()).join(", ")),
    }
}

/// A cardinality without white space, so that `[1..10]` and `[1 .. 10]` compare equal.
fn canonical_cardinality(cardinality: &Option<String>) -> Option<String> {
    cardinality.as_ref().map(|text| text.chars().filter(|c| !c.is_whitespace()).collect())
}

/// Merges a repeated data type definition into the existing one (1516.2 table 56, C.3): the structural
/// columns must agree, prose is not compared, enumerated types and variant records are united.
fn merge_data_type(existing: &mut DataType, new: &DataType) -> Result<DataTypeMerge, String> {
    let mut outcome = DataTypeMerge::default();
    match (existing, new) {
        (DataType::Basic(old), DataType::Basic(new)) => {
            // Interpretation and encoding are prose.
            unify("size", &mut old.size, &new.size, &mut outcome.changed)?;
            unify("endian", &mut old.endian, &new.endian, &mut outcome.changed)?;
            complete(&mut old.interpretation, &new.interpretation);
            complete(&mut old.encoding, &new.encoding);
        }
        (DataType::Simple(old), DataType::Simple(new)) => {
            // Units, resolution and accuracy are free text, like semantics.
            unify("representation", &mut old.representation, &new.representation, &mut outcome.changed)?;
            complete(&mut old.units, &new.units);
            complete(&mut old.resolution, &new.resolution);
            complete(&mut old.accuracy, &new.accuracy);
            complete(&mut old.semantics, &new.semantics);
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
            complete(&mut old.semantics, &new.semantics);
        }
        (DataType::Enumerated(old), DataType::Enumerated(new)) => {
            unify("representation", &mut old.representation, &new.representation, &mut outcome.changed)?;
            complete(&mut old.semantics, &new.semantics);
            // Enumerators of the same name are united with the union of their values (1516.2 table 56,
            // C.3); that no value ends up with two enumerators is checked once the call is merged.
            let mut known: BTreeMap<String, usize> = old
                .enumerators
                .iter()
                .enumerate()
                .map(|(index, enumerator)| (enumerator.name.clone(), index))
                .collect();
            for enumerator in &new.enumerators {
                match known.get(&enumerator.name) {
                    Some(&index) => {
                        let current = &mut old.enumerators[index].values;
                        let mut values: BTreeSet<String> =
                            current.iter().map(|value| canonical_value(value)).collect();
                        for value in &enumerator.values {
                            if values.insert(canonical_value(value)) {
                                current.push(value.clone());
                                outcome.changed = true;
                            }
                        }
                    }
                    None => {
                        // Enumerators a later definition adds come after the known ones, in the order of
                        // the definitions (1516.2 is silent; ranges of variant records depend on it).
                        known.insert(enumerator.name.clone(), old.enumerators.len());
                        old.enumerators.push(enumerator.clone());
                        outcome.changed = true;
                    }
                }
            }
        }
        (DataType::Array(old), DataType::Array(new)) => {
            unify("dataType", &mut old.data_type, &new.data_type, &mut outcome.changed)?;
            match (canonical_cardinality(&old.cardinality), canonical_cardinality(&new.cardinality)) {
                (Some(current), Some(given)) if current != given => {
                    return Err(format!(
                        "cardinality is {} but the current FDD defines {}",
                        show(&new.cardinality),
                        show(&old.cardinality)
                    ));
                }
                (None, Some(_)) => {
                    old.cardinality.clone_from(&new.cardinality);
                    outcome.changed = true;
                }
                _ => {}
            }
            unify("encoding", &mut old.encoding, &new.encoding, &mut outcome.changed)?;
            complete(&mut old.semantics, &new.semantics);
        }
        (DataType::FixedRecord(old), DataType::FixedRecord(new)) => {
            unify("encoding", &mut old.encoding, &new.encoding, &mut outcome.changed)?;
            complete(&mut old.semantics, &new.semantics);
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
            complete(&mut old.semantics, &new.semantics);
            // Alternatives are united by name, each with the union of its discriminant enumerators
            // (1516.2 table 56, C.3). Whether the record may differ between definitions at all depends
            // on its final encoding, which is known only once the call is merged.
            let mut known: BTreeMap<String, usize> = old
                .alternatives
                .iter()
                .enumerate()
                .map(|(index, alternative)| (alternative_key(alternative), index))
                .collect();
            let existing_alternatives = known.len();
            let mut mentioned = BTreeSet::new();
            for alternative in &new.alternatives {
                let key = alternative_key(alternative);
                match known.get(&key) {
                    Some(&index) => {
                        mentioned.insert(index);
                        let current = &mut old.alternatives[index];
                        if current.data_type != alternative.data_type {
                            return Err(format!(
                                "the alternative '{key}' has the data type {} but the current FDD defines {}",
                                show(&alternative.data_type),
                                show(&current.data_type)
                            ));
                        }
                        complete(&mut current.semantics, &alternative.semantics);
                        let mut items = enumerator_items(current.enumerator.as_deref());
                        let given = enumerator_items(alternative.enumerator.as_deref());
                        let given_set: BTreeSet<&String> = given.iter().collect();
                        if items.iter().any(|item| !given_set.contains(item)) {
                            outcome.extended_variant = true;
                        }
                        let before = items.len();
                        let mut known_items: BTreeSet<String> = items.iter().cloned().collect();
                        for item in given {
                            if known_items.insert(item.clone()) {
                                items.push(item);
                            }
                        }
                        if items.len() > before {
                            current.enumerator = Some(items.join(", "));
                            outcome.changed = true;
                            outcome.extended_variant = true;
                        }
                    }
                    None => {
                        known.insert(key, old.alternatives.len());
                        old.alternatives.push(alternative.clone());
                        outcome.changed = true;
                        outcome.extended_variant = true;
                    }
                }
            }
            // A definition that leaves out known alternatives differs just as much as one that adds
            // some: the outcome must not depend on the order of the definitions.
            if mentioned.iter().filter(|&&index| index < existing_alternatives).count()
                < existing_alternatives
            {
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

/// A value of an enumerated data type maps to exactly one enumerator (1516.2 table 56, C.3).
fn check_enumerated(enumerated: &EnumeratedData) -> Result<(), String> {
    let mut owners: BTreeMap<String, &str> = BTreeMap::new();
    for enumerator in &enumerated.enumerators {
        for value in &enumerator.values {
            if let Some(other) = owners.insert(canonical_value(value), &enumerator.name)
                && other != enumerator.name
            {
                return Err(format!(
                    "the value '{}' is given to the enumerators '{other}' and '{}'",
                    value.trim(),
                    enumerator.name
                ));
            }
        }
    }
    Ok(())
}

/// An extendable variant record may not use `HLAother`, and each enumerator of its discriminant, alone
/// or in a range, selects at most one alternative (1516.2 table 56, C.3). Enumerators must be enumerators
/// of the discriminant type once the call is merged.
fn check_extendable_variant(fdd: &Fdd, variant: &VariantRecordData) -> Result<(), String> {
    let label = |alternative: &Alternative| -> String {
        alternative.name.clone().unwrap_or_else(|| alternative_key(alternative))
    };
    for alternative in &variant.alternatives {
        if enumerator_items(alternative.enumerator.as_deref()).iter().any(|item| item == "HLAother") {
            return Err(format!(
                "the alternative '{}' is selected by HLAother, which the encoding \
                 '{EXTENDABLE_VARIANT_RECORD}' does not allow",
                label(alternative)
            ));
        }
    }
    let discriminant_type = variant.data_type.as_deref().unwrap_or("");
    let Some(DataType::Enumerated(discriminant)) = fdd.data_type(discriminant_type) else {
        // Unresolved references are reported on their own; a discriminant of another kind is a matter of
        // the module itself.
        return Ok(());
    };
    // Ranges are read by position in the united enumerator list (later additions come last).
    let positions: BTreeMap<&str, usize> = discriminant
        .enumerators
        .iter()
        .enumerate()
        .rev()
        .map(|(index, enumerator)| (enumerator.name.as_str(), index))
        .collect();
    let position = |name: &str| positions.get(name).copied();
    let mut owners: BTreeMap<usize, String> = BTreeMap::new();
    for alternative in &variant.alternatives {
        let label = label(alternative);
        for item in enumerator_items(alternative.enumerator.as_deref()) {
            let range = item.strip_prefix('[').and_then(|rest| rest.strip_suffix(']'));
            let (first, last) = match range.and_then(|range| range.split_once("..")) {
                Some((first, last)) => (first.to_owned(), last.to_owned()),
                None => (item.clone(), item.clone()),
            };
            let mut ends = Vec::with_capacity(2);
            for name in [&first, &last] {
                match position(name) {
                    Some(index) => ends.push(index),
                    None => {
                        return Err(format!(
                            "the alternative '{label}' is selected by '{name}', which is not an \
                             enumerator of '{discriminant_type}'"
                        ));
                    }
                }
            }
            let (low, high) = (ends[0].min(ends[1]), ends[0].max(ends[1]));
            for index in low..=high {
                if let Some(other) = owners.insert(index, label.clone())
                    && other != label
                {
                    return Err(format!(
                        "the enumerator '{}' selects both the alternative '{other}' and the alternative \
                         '{label}'",
                        discriminant.enumerators[index].name
                    ));
                }
            }
        }
    }
    Ok(())
}

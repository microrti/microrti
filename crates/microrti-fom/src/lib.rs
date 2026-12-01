//! FOM modules for MicroRTI (IEEE 1516.1-2025 clause 4.1.4, IEEE 1516.2-2025 OMT).
//!
//! * [`parse_module`] reads one OMT DIF XML document (2025 namespace, or 2010 mapped onto the 2025 model)
//!   into a validated [`FomModule`].
//! * [`Fdd`] is the merged "current FOM" of a federation execution. It starts from the MIM
//!   ([`Fdd::with_standard_mim`] or [`Fdd::with_mim`]); [`Fdd::merge`] adds the FOM modules of a Create
//!   Federation Execution or Join Federation Execution call atomically, applying the rejection rules of
//!   4.1.4.1 and the module merging rules, including the 2025 extended merging.
//! * The ids of the FDD ([`ObjectClassId`], [`AttributeId`], ...) are table indices and serve as RTI
//!   handles: they are append-only and deterministic.
//! * [`Fdd::to_xml`] writes the current FDD back as one OMT XML document.
//! * [`FomError::kind`] names the RTI exception to raise.
//!
//! # Rules applied, and how they were derived
//!
//! IEEE 1516.2-2025 was not available when this crate was written. The rules come from 1516.1-2025
//! (4.1.4, 4.5, 4.11, clause 3, 5.1, 9.1.2, 10.1), the schema files, the official sample modules and the
//! 2010 merging rules. Everything marked *inferred* is a decision of this crate. The rules on reading and
//! validating one module have since been checked against 1516.2-2025 and cite the clauses that settle
//! them; where the standard is silent or contradicts itself they say so.
//!
//! Policy: 1516.1 4.1.4 rejects any module that is not compliant, but 1516.1 Annex F asks an RTI to read
//! every document that is valid against the FDD schema, 1516.2 Annex D allows incomplete documents and the
//! official sample modules break some rules themselves. The reader therefore rejects what makes the FDD
//! wrong or ambiguous (names, values, references, kinds of data types) and does not check that the
//! documentation columns are complete.
//!
//! * **Full definition** (1516.2 clause 3, regular and scaffolding descriptions; 4.6.2): an object class
//!   with `sharing`; an interaction class with `transportation` and `order`. A class element with its name
//!   only is scaffolding; one that adds attributes, parameters, dimensions or directed interactions
//!   without `sharing` extends a class defined elsewhere (4.5.1, 4.6.1, as the official Restaurant
//!   extension does). An interaction class with `sharing` is a regular description and needs
//!   transportation and order (4.6.2), otherwise the module is invalid; one with transportation and order
//!   but no `sharing` is accepted as `Neither` (*inferred*: the 2010 schema makes `sharing` optional). A
//!   class without a full definition in the current FDD or the modules of the call rejects the call
//!   (1516.1 4.1.4.1).
//! * **Mandatory content** (the FDD schema of 1516.1 Annex F; 6.2.5, 6.2.11, 6.2.12): attributes need
//!   `transportation` and `order`; an interaction class may not have only one of the two; transportation
//!   types need `reliable`, update rates need `rate`. Prose columns, the model identification and the
//!   completeness checks of 6.2 are not enforced (Annex D allows incomplete documents); unknown elements
//!   are ignored (the FDD schema allows elements of other namespaces and RTI-specific content).
//! * **Names** (3.3.1): every name a module defines (classes, attributes, parameters, data types,
//!   enumerators, fields, discriminants, alternatives, dimensions, transportation types, update rates) is
//!   an XML name without period or colon, and not `NA` in any case. `NA` is tolerated for enumerators (the
//!   official Restaurant FOM has one) and alternatives (an alternative without data). The reservation of
//!   names beginning with `hla` is not checked by the reader: only the current FDD tells a repeated
//!   standard name from a new one.
//! * **Values**: the value when unspecified of a dimension lies in `[0, upper bound)` (4.7.2, 6.2.7);
//!   a maximum update rate is greater than zero (4.12.2); enumerator values are integers (decimal or `0x`
//!   hexadecimal: 4.14.5 does not fix the spelling) within the range of a predefined representation, which
//!   holds discrete values, and map to one enumerator, also after modules extend the type (4.14.5, C.3);
//!   a cardinality is a comma-separated list of `Dynamic`, numbers and `[lower..upper]` (4.14.6, 6.2.18);
//!   the discriminant set of an alternative lists enumerators, ranges `[first..last]` and at most one
//!   `HLAother` (6.2.20). Ranges of user-defined basic representations are not known to the reader.
//! * **Data type kinds** (6.2.15 to 6.2.20, 4.8.2, 4.14.9): a simple or enumerated data type is based on
//!   a scalar: a basic data representation, or (as the official Restaurant FOM bases `Preparation` on
//!   `HLAboolean`) a simple or enumerated type, without a cycle of representations, and an enumerated
//!   type rests on discrete values; a discriminant is an enumerated type whose enumerators, ranges (the
//!   enumerators defined between the bounds, bounds included, the first bound named first like a
//!   cardinality `[lower..upper]`: *inferred*, 4.14.8 does not order them, and the codec selects nothing
//!   with a reversed range) and `HLAother` select one alternative each, whatever the names of the
//!   alternatives (4.14.8); `HLAother` and `HLAextendableVariantRecord` exclude each other once merged
//!   (C.3); a reference data type names
//!   `HLAobjectInstanceName`, `HLAobjectInstanceHandle` (4.14.9, although 6.2.17(4) asks for an attribute)
//!   or an available attribute of its class whose data type is the representation (6.2.17), and is not
//!   represented by a reference type; logical time types are not reference types (6.2.8). A basic data
//!   representation used directly as the data type of an attribute, parameter, array element, field or
//!   alternative is tolerated (*inferred*: 4.5.2 and 4.14.3 exclude it, 6.2.5(3) does not, and it is common
//!   practice). A defect among the types of one module makes it invalid; one that needs other modules or
//!   the current FDD makes the call inconsistent and is blamed on the last module of the call that
//!   defines the data type. Ranges are compared as intervals, never expanded.
//! * **Repeated definitions**: only the columns named in 4.1.4.1 are compared. Other differences (sharing,
//!   data type of an attribute or parameter, update type, ownership, prose) are accepted and the first
//!   definition stays (*inferred*: 4.1.4.1 says that only the FDD is considered).
//! * **Extended merging**: attributes, parameters, class dimensions and directed interactions of all
//!   definitions of a class are united. A name may not be declared twice along one inheritance path
//!   (*inferred*).
//! * **Data types** (*inferred*): one name space for all tables; the same name must have the same
//!   structural columns (prose is not compared). Enumerated types unite their enumerators (a known
//!   enumerator keeps its values). Variant records unite their alternatives only with the encoding
//!   `HLAextendableVariantRecord`; with any other encoding all definitions must list the same
//!   alternatives. An extension of a type that no module defines is rejected.
//! * **Dimensions**: upper bound and value when unspecified must be equal, a missing value differs from a
//!   given one. `n` and `[n)` both denote `[n, n+1)` (*inferred*).
//! * **Switches**: modules of one call must agree. Unspecified switches are disabled and the automatic
//!   resign action is `CancelThenDeleteThenDivest` (1516.2 4.13.3, applied by 1516.1 4.1.4.1); an
//!   `automaticResignAction` element without its `resignAction` attribute is `NoAction`, the default of
//!   the schema. After the first [`Fdd::merge`] the table is final and a module may only repeat it (1516.1
//!   4.1.4.1 fills the defaults after the Create Federation Execution modules).
//! * **References**: transportation types, dimensions, data types, directed interaction targets and the
//!   class of a reference data type must resolve after the call; `NA` stands for "none". The referenced
//!   attribute of a reference data type is checked as described under **Data type kinds**.
//! * **Inheritance**: available dimensions and available directed interactions include the inherited
//!   ones (clause 3, 5.1), for object classes and interaction classes alike.
//! * **Exceptions** (*inferred*: 1516.1 4.5.5 and 4.11.5 name the exceptions, not the defects they stand
//!   for): unreadable or not well-formed content is `ErrorReading...`, a document that is not a compliant
//!   module on its own is `Invalid...`, anything that depends on other modules is `InconsistentFOM`. A user MIM is valid when merging the standard MIM on top adds nothing and
//!   conflicts with nothing.
//! * **2010 documents** (*inferred*: 1516.2-2025 says nothing about them): dimensions listed per
//!   attribute become dimensions of the declaring class, `timeStamp` / `lookahead` become the logical time
//!   types, `conveyProducingFederate` is dropped (it is not in the switches table of 4.13.2).
//! * **Not kept**: user-supplied tags, synchronization points, notes, service utilization and most of
//!   the model identification are not part of the module model and are not written by [`Fdd::to_xml`].
//!   They are not tables of the FDD (1516.1 4.1.4) and the RTI considers only the FDD (4.1.4.1), so the
//!   reader neither keeps nor validates them.
//!
//! # Example
//!
//! ```
//! use microrti_fom::{Fdd, parse_module};
//!
//! let xml = br#"<objectModel xmlns="http://standards.ieee.org/IEEE1516-2025">
//!   <objects><objectClass><name>HLAobjectRoot</name>
//!     <objectClass><name>Vehicle</name><sharing>PublishSubscribe</sharing>
//!       <attribute><name>Speed</name><dataType>HLAfloat64BE</dataType>
//!         <transportation>HLAbestEffort</transportation><order>Receive</order></attribute>
//!     </objectClass>
//!   </objectClass></objects>
//! </objectModel>"#;
//! let module = parse_module("vehicles.xml", xml).unwrap();
//! let mut fdd = Fdd::with_standard_mim();
//! let report = fdd.merge(&[module]).unwrap();
//! assert!(report.modules[0].contributed);
//! let vehicle = fdd.object_class_by_name("Vehicle").unwrap();
//! assert_eq!(fdd.object_class_name(vehicle), Some("HLAobjectRoot.Vehicle"));
//! assert!(fdd.attribute_by_name(vehicle, "Speed").is_some());
//! assert!(fdd.attribute_by_name(vehicle, "HLAprivilegeToDeleteObject").is_some());
//! ```
#![warn(missing_docs)]

mod check;
mod error;
mod fdd;
mod ids;
mod merge;
mod model;
mod writer;
mod xml;

pub use error::{FomError, ModuleRole};
pub use fdd::{
    Attribute, Dimension, DirectedInteraction, Fdd, InteractionClass, LoadedModule, ObjectClass, Parameter,
    STANDARD_MIM_XML, Transportation, UpdateRate,
};
pub use ids::{
    AttributeId, DimensionId, InteractionClassId, ObjectClassId, ParameterId, TransportationId, UpdateRateId,
};
pub use merge::{ChangeCategory, FddChange, MergeReport, ModuleMergeReport};
pub use model::{
    Alternative, ArrayData, AttributeDef, BasicData, DataType, DataTypeKind, DimensionDef, DimensionDefault,
    DirectedInteractionDef, EXTENDABLE_VARIANT_RECORD, Endian, EnumeratedData, Enumerator, FixedRecordData,
    FomModule, INTERACTION_ROOT, InteractionClassDef, ModelIdentification, NAMESPACE_2010, NAMESPACE_2025,
    OBJECT_ROOT, ObjectClassDef, OmtVersion, OrderType, Ownership, ParameterDef, RecordField, ReferenceData,
    ResignAction, STANDARD_MIM_DESIGNATOR, Sharing, SimpleData, Switch, SwitchValue, Switches, TimeTypes,
    TransportationDef, UpdateRateDef, UpdateType, VariantRecordData,
};
pub use xml::{parse_mim, parse_module, read_module_file};

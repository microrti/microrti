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
//! 2010 merging rules. Everything marked *inferred* is a decision of this crate.
//!
//! * **Full definition** (*inferred*): an object class with `sharing`; an interaction class with
//!   `transportation` and `order`. Any other class element is scaffolding or an extension. A class
//!   without a full definition in the current FDD or the modules of the call rejects the call.
//! * **Mandatory content** (*inferred* from the OMT/FDD schemas): attributes need `transportation` and
//!   `order`; an interaction class may not have only one of the two; transportation types need `reliable`,
//!   update rates need `rate`. Mandatory prose elements are not enforced, unknown elements are ignored.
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
//! * **Switches**: modules of one call must agree. Unspecified switches default to disabled and
//!   `NoAction` (*inferred* from the schema defaults; the defaults table of 1516.2-2025 was not
//!   available). After the first [`Fdd::merge`] the table is final and a module may only repeat it.
//! * **References**: transportation types, dimensions, data types, directed interaction targets and the
//!   class of a reference data type must resolve after the call; `NA` stands for "none". The referenced
//!   attribute of a reference data type is not checked, because the standard MIM names handle kinds there.
//! * **Inheritance**: available dimensions and available directed interactions include the inherited
//!   ones (clause 3, 5.1), for object classes and interaction classes alike.
//! * **Exceptions** (*inferred*): unreadable or not well-formed content is `ErrorReading...`, a document
//!   that is not a compliant module on its own is `Invalid...`, anything that depends on other modules is
//!   `InconsistentFOM`. A user MIM is valid when merging the standard MIM on top adds nothing and
//!   conflicts with nothing.
//! * **2010 documents**: dimensions listed per attribute become dimensions of the declaring class,
//!   `timeStamp` / `lookahead` become the logical time types, `conveyProducingFederate` is dropped.
//! * **Not kept**: user-supplied tags, synchronization points, notes, service utilization and most of
//!   the model identification are not part of the module model and are not written by [`Fdd::to_xml`].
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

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
//! * FOM modules and MIMs named by URL (12.13.3.3 a) 1)): the RTI reads none itself; its host gives it
//!   what it read for each URL ([`FomUrlContents`], [`FomUrlError`]). With the feature `url-reader`,
//!   `FomUrlReader` reads `file:`, `http:` and `https:` URLs under a `FomUrlPolicy` (every URL, none, or
//!   the files of one directory); it is the only part of this crate that reaches the network.
//!
//! # Rules applied, and how they were derived
//!
//! IEEE 1516.2-2025 was not available when this crate was written. The rules come from 1516.1-2025
//! (4.1.4, 4.5, 4.11, clause 3, 5.1, 9.1.2, 10.1), the schema files, the official sample modules and the
//! 2010 merging rules. Everything marked *inferred* is a decision of this crate. The rules on reading and
//! validating one module have since been checked against 1516.2-2025 and cite the clauses that settle
//! them; the merging bullets (repeated definitions, extended merging, data types, dimensions, references,
//! inheritance, merge result, user MIM) were checked against 1516.2-2025 clause 7, Table 56 and Annex C.
//! Where the standard is silent or contradicts itself they say so.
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
//!   but no `sharing` is accepted, its sharing `Neither` until another definition gives one (*inferred*:
//!   the 2010 schema makes `sharing` optional; see **Repeated definitions**). A class without a full
//!   definition in the current FDD or the modules of the call rejects the call (1516.1 4.1.4.1).
//! * **Mandatory content** (the FDD schema of 1516.1 Annex F; 6.2.5, 6.2.11, 6.2.12): attributes need
//!   `transportation` and `order`; an interaction class may not have only one of the two; transportation
//!   types need `reliable`, update rates need `rate`. Prose columns, the model identification and the
//!   completeness checks of 6.2 are not enforced (Annex D allows incomplete documents); unknown elements
//!   are ignored (the FDD schema allows elements of other namespaces and RTI-specific content).
//! * **Names** (3.3.1): every name a module defines (classes, attributes, parameters, data types,
//!   enumerators, fields, discriminants, alternatives, dimensions, transportation types, update rates) is
//!   an XML name without period or colon, and not `NA` in any case. `NA` is tolerated for enumerators (the
//!   official Restaurant FOM has one) and alternatives (an alternative without data). The reservation of
//!   names beginning with `hla` is not checked by the reader (only the current FDD tells a repeated
//!   standard name from a new one) nor by the merge (*inferred*: a naming rule of one model, not a rule of
//!   1516.1 4.1.4.1; a module may carry copies of standard constructs of another edition).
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
//! * **Repeated definitions** (1516.1 4.1.4, 4.1.4.1; 1516.2 Table 56, Annex C.2 to C.8): the RTI
//!   considers only the FDD, whose content 4.1.4 fixes: the class structure tables (sharing included),
//!   the directed interaction table and the dimension table complete, transportation and order of
//!   attributes and of interaction classes, reliability of transportation types, maximum update rates
//!   and the switches. A repeated definition must agree with the current FDD on these columns: the input
//!   data types of a dimension are compared as a set, its normalization function without white space,
//!   and a missing upper bound (a dimension defined by the RTI, 1516.2 4.7.2) differs from a given one.
//!   The other columns are not compared and the first definition stays: data type, update type, update
//!   condition, value required, ownership and sharing of attributes, data type of parameters, the time
//!   representation table, all prose. 1516.2 Table 56 asks for more (it judges the conformance of the
//!   assembled FOM); 1516.1 also gives parameters a transportation and order that 1516.2 gives the
//!   class. A column a repeated definition leaves out is unspecified, not different, and is taken from a
//!   later definition, including the sharing of an interaction class or directed interaction (*inferred*:
//!   1516.2 is silent, Annex D allows incomplete documents, and the official extension sample leaves the
//!   header of extended data types out). Scaffolding is not a definition (1516.2 Table 56).
//! * **Extended merging** (1516.2 Table 56, C.2): attributes, parameters, class dimensions and directed
//!   interactions of all definitions of a class are united. A name may not be declared twice along one
//!   inheritance path (1516.2 4.5.2, 4.6.2).
//! * **Data types** (1516.2 4.14.1, Table 56, C.3): one name space for all tables; the same name must
//!   have the same structural columns. Enumerated types unite their enumerators and the values of each
//!   enumerator; a value may then still name one enumerator only (see **Values**). Variant records unite
//!   their alternatives by name, each with the union of its discriminant enumerators, but only with the
//!   encoding `HLAextendableVariantRecord`; a definition lists an alternative once (otherwise the module is
//!   invalid); what the united
//!   selectors must satisfy is under **Data type kinds**. Enumerators a
//!   later module adds come after the known ones, in the order of the calls and of the modules of a call,
//!   and a range is read by position in that list, so whether a range takes in an added enumerator can
//!   depend on that order (*inferred*: 1516.2 is silent on the place of united enumerators). With any
//!   other encoding all definitions must list the same alternatives (enumerator sets are compared as
//!   sets). Data types are not in the FDD of 1516.1 4.1.4 but the RTI keeps them (MOM, tools) and merges
//!   them by the rules of 1516.2. An extension of a type that no module
//!   defines is rejected (*inferred*: 1516.2 does not say what an extension of an unknown type means; the
//!   result would have no representation or encoding).
//! * **Dimensions** (1516.2 4.7.2, Table 56, C.4): upper bound and value when unspecified must be equal,
//!   a missing value differs from a given one; the input data types are compared as a set. `n` and
//!   `[n..n+1)` denote the same range (4.7.2); `[n)` is read as `n` (*inferred*: 4.7.2 does not define
//!   that spelling).
//! * **Switches**: modules of one call must agree. Unspecified switches are disabled and the automatic
//!   resign action is `CancelThenDeleteThenDivest` (1516.2 4.13.3, applied by 1516.1 4.1.4.1); an
//!   `automaticResignAction` element without its `resignAction` attribute is `NoAction`, the default of
//!   the schema. After the first [`Fdd::merge`] the table is final and a module may only repeat it (1516.1
//!   4.1.4.1 fills the defaults after the Create Federation Execution modules).
//! * **References** (1516.2 4.4.2, 4.5.2, 4.6.2, 4.7.2, 4.8, 4.14): transportation types, dimensions,
//!   data types, directed interaction targets, the class of a reference data type and the enumerators of
//!   an extendable variant record must resolve once all modules of the call are merged; `NA` stands for
//!   "none". A class name may carry its superclasses only as deep as needed to identify the class in the
//!   table of its module (4.4.2, 4.5.2): the full name, the name without the root, or the last components
//!   of exactly one class. It is looked up first among the classes of the module that writes it (two of
//!   them make the module invalid), and only if none matches among those of the current FDD and the other
//!   modules of the call (two of them make the call inconsistent, blamed on the module that writes the
//!   name). Once resolved the name is fixed: a directed interaction keeps its class, a reference data type
//!   is kept and written back under the full name, and classes that later modules add do not move them
//!   (*inferred*: 4.4.2 speaks of the table of one module, not of an FOM that grows; a later module that
//!   writes the same name without defining it must identify a class in the FDD of its own call). The
//!   referenced attribute of a reference data type is checked as described under **Data type kinds**, in
//!   the data type the attribute keeps: that of its first definition (see **Repeated definitions**), so
//!   with two definitions of different types the order of the modules decides (*inferred*: 6.2.17 judges
//!   one model, where an attribute has one type).
//! * **Inheritance** (1516.2 4.4.2, 4.6.2; 1516.1 clause 3, 5.1): available dimensions and available
//!   directed interactions include the inherited ones, for object classes and interaction classes alike.
//! * **Merge result** (1516.2 Table 56, C.1, 4.1.2): [`Fdd::to_xml`] references every loaded module,
//!   MIM first, as "Composed From" with its designator and leaves the rest of the identification table
//!   blank (the spelling of 4.1.2; C.1 and clause 7 spell the value differently). Synchronization
//!   points, user-supplied tags, notes and the service usage table are not part of the FDD (1516.1 4.1.4)
//!   and are not combined (4.1.4.1 considers only the FDD); the MOM gives each module verbatim (4.1.4.2).
//!   A module whose content is that of a module merged before (or earlier in the call) is not merged
//!   again: it adds nothing (4.1.4.2 counts modules of identical content once).
//! * **Exceptions** (*inferred*: 1516.1 4.5.5 and 4.11.5 name the exceptions, not the defects they stand
//!   for): unreadable or not well-formed content is `ErrorReading...`, a document that is not a compliant
//!   module on its own is `Invalid...`, anything that depends on other modules is `InconsistentFOM`.
//!   A user MIM is valid when merging the standard MIM on top adds nothing and conflicts with nothing
//!   (1516.2 clause 7 allows a MIM extended by the user, 1516.1 4.5).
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
#[cfg(feature = "url-reader")]
mod reader;
mod url;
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
#[cfg(feature = "url-reader")]
pub use reader::{FomUrlPolicy, FomUrlRead, FomUrlReader};
pub use url::{FomUrlContents, FomUrlError, MAX_MODULE_SIZE, MAX_URLS_PER_CALL, mask_credentials};
pub use xml::{MAX_MARKUP, parse_mim, parse_module, read_module_file};

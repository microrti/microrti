# Changelog

All notable changes to MicroRTI are listed here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project follows
[Semantic Versioning](https://semver.org/spec/v2.0.0.html); see [`docs/RELEASING.md`](docs/RELEASING.md)
for what counts as a breaking change.

## [Unreleased]

## [0.2.2] - 2026-12-01

No change to the code: this release carries documentation only.

### Added

- `docs/ARCHITECTURE.md` shows in a second diagram, in section 7, the RTI embedded in the federate's
  process (feature `embedded` of `microrti-client`): federates, hub, engine and tick thread.

### Changed

- The architecture diagram of `docs/ARCHITECTURE.md` is now a Mermaid diagram written in the document,
  drawn in the colours of the reader's theme on GitHub and on the site; `docs/architecture.svg` is gone.

## [0.2.1] - 2026-12-01

No change to the code: this release carries documentation only.

### Added

- `docs/ARCHITECTURE.md` opens with a diagram of the architecture: the federate process and the two links
  of `microrti-client`, the Federate Protocol, the RTI server process and the base crates.

### Changed

- A new logo, in relief.

### Fixed

- `docs/ARCHITECTURE.md` said that `microrti-client` depends on `microrti-encoding`; it does not, and the
  sentence now gives its real dependencies.

## [0.2.0] - 2026-12-01

### Changed

- The documentation and the crate descriptions present MicroRTI as an implementation of HLA 4 as a whole,
  IEEE Std 1516-2025, 1516.1-2025 and 1516.2-2025, and say what is covered of each; the description of
  `microrti-encoding` named IEEE 1516-2025 instead of IEEE 1516.2-2025.
- The automatic resign directive of a federation execution whose FOM modules leave it unspecified is now
  CancelThenDeleteThenDivest, as IEEE 1516.2-2025 4.13.3 requires (it was No Action): a lost federate's
  object instances are deleted unless a module or the federate chooses another directive. As before, the
  switches table is final after Create Federation Execution (IEEE 1516.1-2025 4.1.4.1): when the Create
  modules leave the directive unspecified, a Join module that gives No Action, or an
  `automaticResignAction` element without `resignAction` (No Action is the default of the schema), is
  now rejected with InconsistentFOM.
- FOM modules are checked against more rules of IEEE 1516.2-2025 and rejected with InvalidFOM (a defect
  of the module itself) or InconsistentFOM (a defect with the other modules or the current FDD): the
  naming rules of 3.3.1 for every defined name (XML name, no period, no colon, "NA" reserved; the
  reservation of names beginning with "hla" is not checked), the value when unspecified of a dimension
  within its upper bound, update rates greater than zero, enumerator values that are integers within the
  representation and map to one enumerator, array cardinalities, discriminant sets of variant records
  (an enumerator selects one alternative, a range names its bounds in the order of definition), the
  kinds of the data types a data type refers to and cycles among them, the referenced attribute of
  reference data types, and an interaction class with a publish/subscribe indicator but without
  transportation and order.
- **Wire format of `HLAextendableVariantRecord` (`microrti-encoding`)**: the padding after the
  encoded_length field is now always written, as IEEE 1516.2 4.14.10.3 equation (4) computes it, also when
  the length is 0. This only changes records whose discriminant has more than four octets (64-bit
  enumerations) and that carry no alternative: 0.1.2 wrote 12 octets for the record, this version writes
  16. Decoding still accepts the 0.1.2 form at the end of the input or before fewer than four octets;
  followed by more, those octets are read as padding.
- `HLAextendableVariantRecord`: the encoded_length field is an `HLAinteger32BE` (it was handled as
  unsigned): a negative length is refused, and no alternative longer than `i32::MAX` octets is encoded.
- **Save format 7 (`microrti-engine`)**: federation saves are written in snapshot format 7, because the
  FDD now records the publish/subscribe indicators that no FOM module has given yet. A snapshot written by
  an earlier version (formats 1 to 6), kept by a `SnapshotStore` outside the process, can no longer be
  restored: Request Federation Restore answers Request Federation Restore Failed.
- FOM module merging (`microrti-fom`) follows IEEE 1516.2-2025 clause 7, Table 56 and Annex C on the
  content of the FDD that IEEE 1516.1-2025 4.1.4 fixes. A repeated definition is rejected with
  InconsistentFOM when it differs on: the publish/subscribe indicator of an object class, interaction
  class or directed interaction (accepted before, the first definition stayed); transportation and order
  of an attribute or interaction class; the upper bound or value when unspecified of a dimension (a
  default written `3` and one written `[3..4)` are now the same range), its input data types (as a set)
  or its normalization function (white space aside; neither was compared); reliability; maximum update
  rate; switches. The other columns of attributes and parameters (data type, update type,
  value required, ownership, sharing), the time representation table and prose are not compared, as
  before: the first definition stays; a data type they name must still exist (one named by a definition
  that was not kept was not checked).
- A column that a repeated definition leaves out is taken from a later definition instead of staying
  empty, including the publish/subscribe indicator of an interaction class or directed interaction:
  merging a definition without it and one with it gives the same indicator in either order, also across
  Create and Join (it stayed Neither when the first definition left it out).
- Enumerated data types unite the values of an enumerator (a known enumerator with another value was
  rejected); variant records unite their alternatives by name, each with the union of its discriminant
  enumerators (alternatives were matched by enumerator text). Enumerators a later module adds come after
  the known ones, and a range of discriminant enumerators is read in that order. A definition that lists
  an alternative twice is rejected with InvalidFOM.
- The FDD written back (MOM attribute `HLAcurrentFDD`) references every loaded module as "Composed From"
  in its identification table, which it otherwise leaves blank (it carried an invented name and
  description).
- Class names in directed interactions and reference data types may carry their superclasses only as
  deep as needed to identify the class in the module's table (IEEE 1516.2-2025 4.4.2, 4.5.2; only full
  names and names without the root were found). Such a name is looked up first among the classes of the
  module that writes it, then among those of the current FDD and the other modules of the call, and is
  then fixed: classes added later do not change it, and the FDD written back carries the full name. A
  name that matches several classes of its module makes it InvalidFOM; one that the module does not
  define and that matches several classes of the FDD and the call makes the call InconsistentFOM.
- A module whose content is that of a module already merged is not merged again: joining with it
  changes nothing.

### Fixed

- `microrti-encoding`, against IEEE 1516.2 4.14: the FOM-driven codec resolves basic data
  representations of any size up to 1024 bits with the octet boundary of 4.14.10 (only 8, 16, 32 and
  64 bits were, so the 24-bit example of 4.14.10.5 stayed raw); a discriminant of an `HLAvariantRecord`
  that no alternative applies to, including a number that another module added to its enumerated type,
  is encoded and decoded as the discriminant alone (4.14.10.2), it was refused; alternatives that another FOM module adds to an `HLAextendableVariantRecord` enumerator
  declared without data are passed on in every layer instead of failing; an alternative of octet boundary
  above 8 is refused for `HLAextendableVariantRecord`.

## [0.1.2] - 2026-12-01

### Fixed

- Create Federation Execution reads an empty logical time implementation name as "not provided" and uses
  `HLAfloat64Time` (4.5.1 d). The C++ API of the standard has the empty string as its default argument, so
  a C++ federate that named no implementation could not create a federation execution.
- A time-constrained federate waiting for the grant of a Time Advance Request or Time Advance Request
  Available no longer receives a message stamped with its GALT while another federate can still send with
  that timestamp; it receives it when no more can follow, at the latest before the grant (8.8, 8.9). The
  earlier delivery made what a federate received at one timestamp depend on the moment of its request:
  a Remove Object Instance could precede an interaction sent later with its timestamp, and an update the
  deleting federate stamped like the deletion (6.10.3 i) could be dropped at that receiver (6.11.3 c).
  Such a message now arrives once GALT passes its timestamp: when the federates that could still send
  with it ask to advance beyond it (often just the sender, at its next request) or stop being
  time-regulating. A federate that waited in the Time Granted state for a receiver to react to it before
  asking to advance must ask first (see "Reproducibility" in `docs/ARCHITECTURE.md`).
- With the Non-Regulated Grant switch disabled and no other time-regulating federate, a Time Advance
  Request (Available) received no message beyond the current logical time, and a Next Message Request
  (Available) not the next message: 8.1.6 holds back the grant only, and 8.8 to 8.11 require these
  messages before it. They are now delivered, without the grant, also when the last other
  time-regulating federate disables time regulation, resigns or is lost while the request waits.
- A federate that resigns or is lost now leaves time management before the RTI carries out its resign
  directive: the updates it sent that the others are due at that moment reach them before the removal
  of the object instances it deletes, instead of being dropped (6.11.3 c). Updates not due yet (the
  receiver has not asked to advance to their timestamp, or another time-regulating federate holds its
  GALT below it) are still dropped where the removal, a receive-order message, arrives first.

### Added

- A reproducibility test with real federates over TCP (`crates/microrti/tests/reproducibility.rs`) and
  the section "Reproducibility" of `docs/ARCHITECTURE.md`: what a time-managed federation receives the
  same in every execution, under which conditions, and where the standard ends that (8.1.4).
- An interoperability harness for the C++ variant of the third-party Federate Protocol client
  (`interop/pitch-fedpro-cpp`).

### Changed

- The project name is written MicroRTI in the documentation.

## [0.1.1] - 2026-12-01

First version published on crates.io.

### Changed

- The server crate is named `microrti` (it was `microrti-server` in the 0.1.0 source tree, which was never
  published as a crate): `cargo install microrti` installs the RTI, and its library is `microrti`.
- The crates carry what crates.io needs: versions on the internal dependencies, a README, keywords, and
  the IEEE files and licence texts inside the packages that use them.

### Added

- The project logo.

## [0.1.0] - 2026-12-01

First public release.

### Added

- The RTI `microrti`: every service of clauses 4 to 10 of IEEE Std 1516.1-2025 (federation, declaration,
  object, ownership, time and data distribution management, support services) and the Management Object
  Model of clause 11, served over the standard Federate Protocol on TCP, TLS, WebSocket and secure
  WebSocket, with session resume.
- Federation save and restore of the whole state (snapshot format 6).
- The federate client library `microrti-client`, with the Federate Protocol link and an optional
  in-process RTI (cargo feature `embedded`).
- FOM module parsing and merging (`microrti-fom`) and HLA data encoding (`microrti-encoding`).
- Example federates, the operator tool `microrti-cli` and a self-checking interoperability scenario.
- An interoperability harness for a third-party open-source Federate Protocol client.

### Known limitations

- No formal conformance test has been run.
- Only `HLAinteger64Time` and `HLAfloat64Time` are supported as logical time types.
- The engine runs behind a single lock.

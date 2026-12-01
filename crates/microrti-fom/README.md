# microrti-fom

FOM module parsing (OMT DIF XML, 2025 and 2010 formats), module merging and the merged FOM Document Data (FDD) of an HLA 4 federation execution. Embeds the standard MIM.

Modules are validated against the rules of IEEE Std 1516.2-2025 that bear on the FDD (naming rules of
3.3.1, values and data type rules of clause 4 and 6.2); the crate documentation lists each rule with its
clause, and what is tolerated or not checked.

Part of [MicroRTI](https://github.com/microrti/microrti), an implementation of the HLA 4 Federate
Interface Specification (IEEE Std 1516.1-2025) in Rust. Licensed under Apache-2.0.

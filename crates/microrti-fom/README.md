# microrti-fom

FOM module parsing (OMT DIF XML, 2025 and 2010 formats), module merging and the merged FOM Document Data (FDD) of an HLA 4 federation execution. Embeds the standard MIM.

With the cargo feature `url-reader`, `FomUrlReader` reads the FOM modules and MIMs named by `file:`, `http:` and `https:` URL for the host of an RTI, under a `FomUrlPolicy` (every URL, none, or the files of one directory), with a time limit, a size limit and bounded redirections; it brings an HTTP client (ureq, rustls).

Modules are validated against the rules of IEEE Std 1516.2-2025 that bear on the FDD (naming rules of
3.3.1, values and data type rules of clause 4 and 6.2); the crate documentation lists each rule with its
clause, and what is tolerated or not checked.

Part of [MicroRTI](https://github.com/microrti/microrti), an implementation of HLA 4 (IEEE Std
1516-2025, 1516.1-2025 and 1516.2-2025) in Rust. Licensed under Apache-2.0.

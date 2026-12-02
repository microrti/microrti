# microrti-client

The federate side of MicroRTI: an `RtiAmbassador` with every service of IEEE Std 1516.1-2025 as a blocking method and a `FederateAmbassador` trait for the callbacks, over the standard Federate Protocol. It works with any RTI that serves that protocol.

The cargo feature `embedded` adds an RTI that runs inside the federate's process, for tests and single-process simulations. Like the `microrti` server, it reads the FOM modules that federates name by `file:`, `http:` or `https:` URL (`FomModule::url`), unless `EmbeddedRti::set_fom_url_policy` restricts it; the feature brings an HTTP client for that.

Attribute and parameter values are byte strings: the HLA data encoding is in `microrti-encoding`, and FOM modules are read by `microrti-fom`. This crate re-exports neither; a federate that needs them depends on them itself.

Part of [MicroRTI](https://github.com/microrti/microrti), an implementation of HLA 4 (IEEE Std
1516-2025, 1516.1-2025 and 1516.2-2025) in Rust. Licensed under Apache-2.0.

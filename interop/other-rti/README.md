# Running the federates of this repository against another RTI

`crates/microrti-examples/examples/interop_scenario.rs` is a self-checking scenario that plays two
federates, through the Rust client of this repository, against any RTI that serves the standard Federate
Protocol (IEEE Std 1516.1-2025, clause 12.13). It is the counterpart of `interop/pitch-fedpro`, which
drives the `microrti` server with a third-party client.

## Run

```sh
cargo build -p microrti-examples -p microrti --bins --examples

# against microrti itself
target/debug/microrti --listen tcp://127.0.0.1:15164 &
target/debug/examples/interop_scenario --rti tcp://127.0.0.1:15164

# against another RTI: give the address of its Federate Protocol server
target/debug/examples/interop_scenario --rti tcp://HOST:PORT
target/debug/examples/interop_scenario --rti tcp://HOST:PORT --fom crates/microrti-examples/fom/Interop-2010.xml
```

The scenario prints one `STEP <name> OK|FAIL <detail>` line per step and ends with
`RESULT PASS|FAIL ok=<n> failed=<n> skipped=<n>`. Its 24 steps cover connect, create, join, handles,
publication and subscription, registration and discovery, update and reflect, interactions, name
reservation, ownership transfer, time management with a timestamped message, a synchronization point,
save and restore, data distribution management, resign and destroy.

`--fom FILE` replaces the built-in FOM module (`fom/Interop.xml`, in the 2025 format).
`fom/Interop-2010.xml` is the same model in the IEEE 1516-2010 format, for an RTI that does not read the
2025 namespace. `--skip STEP` leaves a step out.

## Probes

With `--probes` nothing is checked: after the first steps the program prints `PROBE <name> <what the RTI
did>` lines for points the standard leaves to the implementation, so that two RTIs can be compared:

- the base of `HLAFOMmoduleIndicator` (clause 11, Table 20: an "order number" without a base);
- the content of `HLAcurrentFDD` and of `HLAfederateHost`;
- the regions of the MOM object instances of the federates (11.4.1), and whether a federate discovers
  its own `HLAfederate` instance;
- the producing federate and the tag of MOM callbacks;
- the delivery order of an update and a removal with the same timestamp (clause 3 and 8.1.4 leave it
  open), in both orders of sending;
- whether a switch can be read while a save is in progress (10.52.3 and its siblings).

## What has been checked

The scenario passes its 24 steps against `microrti`, with both FOM files. It also passes them
against Pitch pRTI Free 5.5.10 through its Federate Protocol server, with the FOM in the 2010 format
(pRTI is a trademark of Pitch Technologies; MicroRTI is not affiliated with Pitch). The choices
`microrti` makes on the probed points are documented in `crates/microrti-engine/README.md`.

Not checked against pRTI: session resume, TLS and WebSocket transports, more than two federates,
authorization.

# Guidance for coding agents

This repository is developed with the help of AI coding agents, under human direction and review. This
file tells an agent what it needs before changing anything. Human contributors: the same rules are in
[`docs/CONTRIBUTING.md`](docs/CONTRIBUTING.md).

## What this is

MicroRTI implements HLA 4 (IEEE Std 1516-2025, 1516.1-2025 and 1516.2-2025): a Run-Time Infrastructure
and a federate client library, in Rust, speaking the standard Federate Protocol. Read [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md)
before touching code; [`docs/COMPLIANCE.md`](docs/COMPLIANCE.md) lists every service and its status.

| Crate | Role |
| --- | --- |
| `microrti-proto`, `microrti-core`, `microrti-fedpro` | shared base: protobuf messages, exceptions and logical time, session layer and transports |
| `microrti-client` | federate side; the in-process RTI is behind the cargo feature `embedded` |
| `microrti-fom`, `microrti-encoding` | FOM modules and HLA data encoding |
| `microrti-engine` | the RTI: a synchronous, deterministic state machine without I/O |
| `microrti` | the `microrti` binary: the engine behind Federate Protocol listeners |
| `microrti-admin-proto` | the schema of the administration API (protobuf, served as ProtoJSON) and its types |
| `microrti-cli` | the operator tool `microrti-cli` and its library |
| `microrti-examples` | example federates, the interoperability scenario |

## Commands

```sh
cargo fmt --all
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-features --no-fail-fast
cargo test -p microrti-engine --test integration <file>::   # the tests of one file while iterating
cargo build -p microrti -p microrti-cli -p microrti-examples --bins --examples   # `--examples` alone does not rebuild the server
```

The files of `crates/<crate>/tests/` are modules of one executable, `tests/main.rs`: a new file is declared
there (a test fails otherwise). A file that must stay out of that executable (a test that installs a panic
hook or counts the allocations of the process, a file left out of the published crate) gets its own
`[[test]]` in the crate's `Cargo.toml` and a place in the `OWN_EXECUTABLE` list of `tests/main.rs`.
All three gates must pass before a change is proposed. Report the real `test result:` totals; never state
that a test passes without having run it.

## Rules that are easy to break

* **The standard is the reference, and its prose is licensed.** Cite clause numbers ("see 8.8"); never
  paste text of the standard into code, comments, docs or tests. When the standard is silent or
  contradicts itself, say so in the change instead of settling it silently.
* **The engine is deterministic and does no I/O.** No `HashMap` iteration order visible to federates
  (use `BTreeMap`/`BTreeSet` or sort), no wall clock or file access inside `microrti-engine`: go through
  the ports the server implements.
* **No panic on outside input.** No `unwrap`, `expect` or `panic!` on anything that comes from a federate
  or from the network. No `unsafe`.
* **Saved state is versioned.** State that must survive save/restore derives `Serialize`/`Deserialize`.
  A change to it needs a new snapshot format number in `crates/microrti-engine/src/coordination/snapshot.rs`,
  with the decoder rejecting the older ones and the rejection test extended.
* **Generated files are not edited by hand.** `crates/microrti-engine/src/meta.rs`, the routing in
  `dispatch.rs`, parts of `microrti-client` and `docs/COMPLIANCE.md` come from `tools/` (see
  `tools/README.md`). The generators read reference material that is not in this repository; without it,
  leave those files alone and say what needs regenerating.
* **The wire format is normative.** Do not change the Federate Protocol framing, the protobuf files in
  `proto/` or the delivery order of callbacks to make a test pass.
* **Tests prove behaviour.** Drive real behaviour through public APIs; each service gets its normal case
  and every exception it can raise. A test must fail when the code is wrong: prefer a positive witness to
  a bare "nothing happened". Never weaken or delete an existing test to get a green run. No fixed ports
  (bind port 0), no sleeps a loaded machine can stretch past a deadline.
* **Third-party material stays out.** `proto/` and `fom/` hold IEEE files under the licence stated in
  each of them (see `NOTICE`). Do not add files from another RTI product, and do not describe the internal
  behaviour of one.

## Interoperability checks

`interop/pitch-fedpro` drives the server with a third-party open-source Federate Protocol client in
Java (its scenario also runs MicroRTI for Java: `interop/ci.sh microrti-java ...`),
`interop/pitch-fedpro-cpp` with its C++ variant (plain TCP only; its scenario also runs MicroRTI for C++, on
every transport: `interop/ci.sh microrti-cpp ...`);
`interop/other-rti` explains how to run this repository's federates against another RTI. Run the first
after any change to the session layer, to callback delivery or to the Management Object Model.

# Tools

Python 3, standard library only. Each tool finds the repository from its own path, so it runs from anywhere.
The reference material they read (clause index, official Java API, service catalogue) is outside the
repository: see `docs/ARCHITECTURE.md`, section 1.

## gen_engine_meta.py

Generates `crates/microrti-engine/src/meta.rs` (one `ServiceMeta` row per `CallRequest` alternative), the
`route` match of `dispatch.rs` and the handler stubs of a missing `services/<group>.rs`, from
`proto/RTIambassador.proto`, the official `RTIambassador.java` and the service catalogue. The sources are
cross-checked and any mismatch stops it. `--check` verifies without writing, `--append-stubs` adds the
stubs of missing handlers.

## gen_client.py

Generates the mechanical parts of `crates/microrti-client` (`src/services.rs`, `src/callback.rs`, the mock
replies and the two `tests/generated_*.rs`) from `proto/*.proto` and `tools/hla4_clauses.json`, the clause
and service name of every message. Run `cargo fmt --all` afterwards.

## compliance.py

Generates `docs/COMPLIANCE.md`: one row per service of clauses 4 to 10 with the engine status (stub or
implemented, callback emitted or not), the client status and the tests that name the message, plus a short
section for MOM and the Federate Protocol. It only searches text, the rules are at the end of the document.
`--check` fails when the document is out of date, `--fail-on-stub` while a stub or a never emitted callback
remains, `--json` prints the matrix for scripts; these three modes write nothing. `MICRORTI_REFERENCE`
overrides the location of the reference material.

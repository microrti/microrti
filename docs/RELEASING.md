# Versions and releases

## One version for the whole repository

Every crate takes its version from `[workspace.package]` in the root `Cargo.toml`. A client and a server
of the same version always work together. Versions follow Semantic Versioning; while the major number is
0, an incompatible change raises the minor number (0.1.x to 0.2.0) and a compatible one the patch number.

What counts as incompatible:

- the public Rust API of any crate, `microrti-client` first;
- the command line options of `microrti` and `microrti-cli`, and the keys of the RID file
  (`crates/microrti/microrti.example.toml`);
- the snapshot format of federation save and restore. It has its own number
  (`FORMAT` in `crates/microrti-engine/src/coordination/snapshot.rs`): a save written with one format is
  not read with another. A release that changes it says so in the changelog.

The Federate Protocol itself is fixed by the standard and does not change between versions.

## Minimum supported Rust version

The minimum supported Rust version is the `rust-version` of the root `Cargo.toml`; the `msrv` job of the
CI workflow checks that the workspace still compiles with it. Raising it is not a breaking change: it may
happen in a minor release, to a Rust version that is at least six months old, and the changelog says so.

## Making a release

1. Set the new version in `[workspace.package]` of `Cargo.toml` and in the `version` of each internal
   crate under `[workspace.dependencies]` (crates.io needs both the path and the version), then run
   `cargo check` so that `Cargo.lock` follows.
2. In `CHANGELOG.md`, rename the `Unreleased` section to `## [X.Y.Z] - YYYY-MM-DD` and open a new empty
   `Unreleased` section above it.
3. Run the three gates (`cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets
   --all-features -- -D warnings`, `cargo test --workspace --all-features`) and the interoperability
   harness of `interop/pitch-fedpro` (`interop/ci.sh java <transport> <single|pair>` makes the runs of
   the weekly `Interoperability` workflow).
4. Commit, then tag the commit `vX.Y.Z` and push the tag.

The `Release` workflow then checks that the tag matches the workspace version, builds static Linux
binaries of `microrti` and `microrti-cli` for x86-64 and ARM64, and publishes a GitHub release with the
archives, their SHA-256 sums and the changelog section of that version. Running the workflow by hand
builds the same archives without publishing anything.

## Publishing the crates

Every crate is published on crates.io, `microrti-cli` and `microrti-examples` included. A published version
is permanent: it can be yanked, not deleted.

```sh
cargo package --workspace    # builds each package on its own, uploads nothing
cargo publish --workspace    # uploads, in dependency order
```

`microrti-proto`, `microrti-fom` and `microrti-examples` package the IEEE files they need through links
into `proto/` and `fom/` (`crates/microrti-proto/proto`, `crates/microrti-fom/mim`,
`crates/microrti-examples/fom/RestaurantFOMmodule-2025.xml`), and every crate links `LICENSE` and
`NOTICE` from the root. The tests of a packaged crate that read other files of `fom/` only run from the
repository.

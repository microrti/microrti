# microrti-examples

Example HLA 4 federates for MicroRTI, written with the Rust client `microrti-client`.

```sh
cargo install microrti microrti-examples
microrti --listen tcp://127.0.0.1:15164 &
chat --name alice
```

| Program | What it shows |
| --- | --- |
| `chat` | the smallest useful federate: a chat room with one object class and one interaction class, in both callback models |
| `restaurant` | the Restaurant sample FOM of IEEE 1516.2-2025: a `waiter` that publishes, a `guest` that subscribes, and a self-checking `demo` that runs its own RTI when no address is given |
| `minimal_federate` (example) | a whole federate in about thirty lines |
| `interop_scenario` (example) | a self-checking scenario of 24 steps for checking an RTI that serves the Federate Protocol |

The examples are run from a clone of the repository: `cargo run -p microrti-examples --example
minimal_federate`. The operator tool `microrti-cli` has a crate of its own.

The file `fom/RestaurantFOMmodule-2025.xml` is the sample FOM module of IEEE 1516.2-2025, IEEE material
used under its royalty-free licence (see `NOTICE`).

Part of [MicroRTI](https://github.com/microrti/microrti), an implementation of HLA 4 (IEEE Std
1516-2025, 1516.1-2025 and 1516.2-2025) in Rust. Licensed under Apache-2.0.

<p align="center"><img src="assets/microrti.svg" width="96" height="96" alt="MicroRTI logo"></p>

# MicroRTI

MicroRTI is an implementation of HLA 4, the High Level Architecture of IEEE Std 1516-2025 (Framework and
Rules), IEEE Std 1516.1-2025 (Federate Interface Specification) and IEEE Std 1516.2-2025 (Object Model
Template), in Rust: a Run-Time Infrastructure (the server `microrti`) and a federate client library. The
two talk to each other over the standard HLA Federate Protocol (clause 12.13 of IEEE 1516.1), on TCP, TLS,
WebSocket and secure WebSocket, so each of them is meant to work with the other side of any HLA 4 product
that speaks the protocol.

## Crates

| Crate | What it is |
| --- | --- |
| `microrti-proto` | the protobuf messages of the Federate Protocol (Annex D), generated with prost |
| `microrti-core` | exceptions, logical time, constants shared by everything |
| `microrti-encoding` | HLA data encoding: basic types, strings, arrays, records, variant records, and a FOM-driven codec |
| `microrti-fom` | FOM module parser (OMT DIF XML), module merging, the merged FDD |
| `microrti-fedpro` | the Federate Protocol: framing, sessions with resume, the four transports |
| `microrti-engine` | the RTI itself: a synchronous, deterministic state machine without I/O |
| `microrti` | the binary `microrti`: the engine behind Federate Protocol listeners |
| `microrti-client` | the federate side: `RtiAmbassador` and `FederateAmbassador` in Rust |
| `microrti-examples` | example federates (`chat`, `restaurant`) and the operator tool `microrti-cli` |

`docs/ARCHITECTURE.md` describes how they fit together, `docs/CONTRIBUTING.md` the rules of the
repository.

## Quick start

Rust 1.88 or later is needed. Four terminals:

```sh
# 1. the RTI, on the default Federate Protocol port
cargo run -p microrti --bin microrti -- --listen tcp://127.0.0.1:15164

# 2. and 3. two chat federates: type a line in one, read it in the other; Ctrl-D leaves
cargo run -p microrti-examples --bin chat -- --name alice
cargo run -p microrti-examples --bin chat -- --name bob

# 4. the monitor: who joins and leaves, and every line said, decoded with the FOM
cargo run -p microrti-examples --bin microrti-cli -- monitor Chat --fom crates/microrti-examples/fom/Chat.xml
```

More to try, each with `--help`:

```sh
cargo run -p microrti-examples --bin restaurant -- demo         # self-checking run of the Restaurant sample FOM
cargo run -p microrti-examples --bin microrti-cli -- list       # federation executions of the RTI
cargo run -p microrti-examples --bin microrti-cli -- members Chat
cargo run -p microrti-examples --bin microrti-cli -- send Chat Communication \
    --fom crates/microrti-examples/fom/Chat.xml Sender=operator 'Message=lunch is ready'
cargo run -p microrti-examples --bin microrti-cli -- ping && echo the RTI is up
```

The RTI address of every tool is `--rti`: `tcp://host[:port]` (default `tcp://localhost:15164`),
`tls://`, `ws://host[:port][/path]` or `wss://`. `--tls-trust-anchors FILE` validates the certificate of
the RTI, `--password` sends `HLAplainTextPassword` credentials.

## Configuring the RTI

`microrti` reads its RTI initialization data (RID) from a TOML file; command line options take precedence.
`microrti check-config FILE` validates a file and prints the effective settings, and
`crates/microrti/microrti.example.toml` documents every key.

```toml
# microrti.toml: start with `microrti --config microrti.toml`
log_level = "info"

# Federate Protocol timeouts (Table 31), in seconds: when a silent session becomes inactive, and when an
# inactive session is purged and its federate is lost for the federation execution. An idle federate
# sends a heartbeat every FED_INT_HEART (60 s by default, Table 32), so rti_timeout_heart must be well
# above that: at 60, idle sessions would keep turning inactive and resuming.
rti_timeout_heart = 180
rti_timeout_purge = 300

# The certificate of the tls and wss listeners (or `tls_self_signed = true` for encryption only).
tls_certificate_chain = "certs/rti-chain.pem"
tls_private_key = "certs/rti-key.pem"

[[listener]]
transport = "tcp"
address = "0.0.0.0:15164"

[[listener]]
transport = "tls"
address = "0.0.0.0:15165"

[[listener]]
transport = "wss"
address = "0.0.0.0:8443"

[authorization]
enabled = true
password_env = "MICRORTI_PASSWORD"
```

## A federate in thirty lines

`crates/microrti-examples/examples/minimal_federate.rs` joins the chat room of the quick start, says
hello and prints what it hears for ten seconds
(`cargo run -p microrti-examples --example minimal_federate`):

```rust
//! A whole federate in about thirty lines of code: joins the chat room, says hello and prints what it hears for a while.
//! Usage: `cargo run -p microrti-examples --example minimal_federate [RTI address] [seconds]`
use std::time::{Duration, Instant};

use microrti_client::{
    Callback, CallbackFn, CallbackModel, FomModule, ParameterHandleValueMap, ResignAction,
};
use microrti_client::{
    RtiAmbassador, RtiConfiguration, RtiResult, decode_hla_unicode_string, encode_hla_unicode_string,
};

fn main() -> RtiResult<()> {
    let address = std::env::args().nth(1).unwrap_or_else(|| "tcp://localhost:15164".to_owned());
    let seconds = std::env::args().nth(2).and_then(|text| text.parse().ok()).unwrap_or(10.0);
    let (queue, callbacks) = std::sync::mpsc::channel();
    let federate_ambassador = CallbackFn::new(move |callback: Callback| queue.send(callback).or(Ok(())));
    let rti = RtiAmbassador::new();
    let configuration = RtiConfiguration::new().with_rti_address(address);
    rti.connect_with_configuration(federate_ambassador, CallbackModel::Evoked, &configuration)?;
    let _ =
        rti.create_federation_execution("Chat", &FomModule::content("Chat.xml", microrti_examples::CHAT_FOM));
    rti.join_federation_execution("minimal", "Chat")?;

    let communication = rti.get_interaction_class_handle("Communication")?;
    let sender = rti.get_parameter_handle(&communication, "Sender")?;
    let message = rti.get_parameter_handle(&communication, "Message")?;
    rti.publish_interaction_class(&communication)?;
    rti.subscribe_interaction_class(&communication)?;
    let hello = [(sender.clone(), "minimal"), (message.clone(), "hello from thirty lines of Rust")];
    let hello: ParameterHandleValueMap =
        hello.into_iter().map(|(k, v)| (k, encode_hla_unicode_string(v))).collect();
    rti.send_interaction(&communication, &hello, b"")?;

    let end = Instant::now() + Duration::from_secs_f64(seconds);
    while Instant::now() < end {
        rti.evoke_callback(Duration::from_millis(100))?;
        for callback in callbacks.try_iter() {
            if let Callback::ReceiveInteraction { parameter_values: said, .. } = callback {
                let text = |handle| said.get(handle).and_then(|value| decode_hla_unicode_string(value).ok());
                println!("<{}> {}", text(&sender).unwrap_or_default(), text(&message).unwrap_or_default());
            }
        }
    }
    rti.resign_federation_execution(ResignAction::NoAction)?;
    let _ = rti.destroy_federation_execution("Chat"); // refused while others are in the room: fine
    rti.disconnect()
}
```

Every service of the standard is one blocking method of `RtiAmbassador`, named after its Federate
Protocol message; callbacks arrive through the `FederateAmbassador` trait or, as here, as values of the
`Callback` enum. `chat` (`crates/microrti-examples/src/bin/chat.rs`) is the same federate grown up:
object instances for the participants, both callback models, a clean exit on Ctrl-C.

## State of the implementation

The RTI implements every service of clauses 4 to 10 of IEEE 1516.1-2025 (federation, declaration, object,
ownership, time and data distribution management, support services) and the Management Object Model of
clause 11, over all four transports with session resume. It reads, checks and merges FOM modules and
encodes data as IEEE 1516.2-2025 prescribes (the OMT DIF, the MIM, the merging rules of clause 7 and
Annex C, the data representations of 4.14). The rules of IEEE 1516-2025 that bear on an RTI were checked
against the code; the others bind federations and federates. Federation save and restore covers the whole
state, MOM included. [`docs/COMPLIANCE.md`](docs/COMPLIANCE.md) lists every service with its status and
the tests that name it; it is a text search over the tree, not a certificate.

What has been checked, and how:

* The test suite (about 1 700 tests) drives the engine through its public API and the server over TCP
  and WebSocket. Each clause was audited against the text of the standard, and the audit tests were
  then checked by breaking the engine on purpose.
* A third-party client, Pitch FedProClient (Java), passes the scripted scenarios of
  `interop/pitch-fedpro` on TCP, TLS, WebSocket and secure WebSocket, including time management and a
  small MOM scenario. That is about 25 services, two federates, one object and one interaction class.

What is not established:

* No formal conformance test has been run, and nothing has been checked against another RTI. MicroRTI is
  not certified: the "HLA Conforming" label needs results certified by a recognized authority (IEEE
  1516.1 13.2).
* MOM is verified against a third-party client only for the `HLAfederate` object and one request. The
  points the standard leaves open and the choices made are listed in `crates/microrti-engine/README.md`
  (section "MOM: what the standard leaves open, and what is not verified").
* Logical time: the two implementations every RTI provides (`HLAinteger64Time` and `HLAfloat64Time`,
  IEEE 1516.1 4.1.5); a federation cannot supply its own.
* The 14 switch getters of clause 10 raise `SaveInProgress`, as the official Java and C++ APIs declare,
  although the clause text names only the restore case.
* The engine runs behind one lock; the 20-federate load test reaches about 6 500 interactions per second
  in a release build on a laptop.

## Licence

MicroRTI is licensed under the Apache License, Version 2.0: see [`LICENSE`](LICENSE).

The protobuf files in `proto/` and the MIM, schemas and sample FOM modules in `fom/` are IEEE material,
reprinted with permission from IEEE 1516.1-2025 and IEEE 1516.2-2025 under the royalty-free licence stated
in each file; the Rust API derives from the IEEE 1516.1-2025 APIs. See [`NOTICE`](NOTICE).

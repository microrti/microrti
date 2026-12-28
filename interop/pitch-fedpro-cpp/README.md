# Interoperability harness: Pitch FedProClient (C++) against MicroRTI

A scripted HLA 4 federate that reaches the RTI through the **C++** client library of the open-source
[Pitch-Technologies/FedProClient](https://github.com/Pitch-Technologies/FedProClient), a third-party
implementation of the Federate Protocol (IEEE Std 1516.1-2025, clause 12.13). The federate is written
against the standard C++ API only (headers `RTI/...`, namespace `rti1516_2025`); everything below that API
is Pitch code. The harness for the Java client of the same repository, a separate code base, is in
[`../pitch-fedpro`](../pitch-fedpro). The same federate also runs with this project's own C++ client (see
"MicroRTI for C++").

## What it proves, and what not

A passing run shows that the RTI at the given address

- completes the session handshake of this client and keeps the session alive (12.13.4);
- decodes its protobuf call requests and answers in a form the client accepts (12.13.3);
- delivers callbacks the client can decode, with the values that were sent (pair mode).

It does not prove conformance: the scenario uses about 45 services, with two federates at most.

## Verified interoperability

On 2026-12-01, with FedProClient v2.1.1 and the `microrti` server built from `48c640e`, on macOS (arm64,
Apple clang 21.0.0, CMake 4.5.1), over plain TCP on the loopback interface. Each count is the number of
steps passed; no step failed or was skipped in these runs.

| Run | `HLA_EVOKED` | `--immediate` |
|---|---|---|
| `single` | 17 | 17 |
| `pair` | 27 | 27 |
| `single --time` (`HLAfloat64Time`, `HLAinteger64Time`) | 26, 26 | |
| `pair --time` (`HLAfloat64Time`, `HLAinteger64Time`) | 40, 40 | |
| `single --sync`, `pair --sync` | 20, 35 | |
| `pair --ownership` | 43 | |
| `single --mom`, `pair --mom` | 25, 35 | |
| `single --time --sync --mom` | 37 | 37 |
| `pair --time --sync --ownership --mom` | 72 | 72 |
| `tools/with_chat.sh rust-first`, `cpp-first` (mixed federation, see below) | 14 | 14 |

Also seen: a session resumed after a connection reset, heartbeats answered, and the chat sample shipped
with the client talking to the `chat` example of this repository (`NOTES.md`, section 6).

Checked again on 2026-12-01 against the server built from `2b22509` (release 0.3.0), through
`interop/ci.sh`, which makes the runs of the weekly workflow (see "Weekly run"), on the same machine:
37 and 72 steps for the two `HLA_EVOKED` lines above that end in `--mom`, once with an empty cache
directory (protobuf and the client library built first) and once with the cache in place.

The scenario does not look at transportation type handles, which this client does not check either
(`NOTES.md`, section 3): with the RTI changed on purpose to number the transportation types from 2, or
from 0, instead of 1, `pair` still passed; the Java harness fails on the first of these changes.

What does **not** work, and why:

- **TLS, WebSocket and secure WebSocket cannot be tested**: this version of the C++ client implements
  plain TCP only. `--protocol tls`, `websocket` and `websocketsecure` end in
  `STEP connect FAIL ConnectionFailed: ... Unimplemented transport type` before anything is sent.

Not covered: data distribution management, save and restore, the rest of the management object model,
name reservation outside the chat mode, timestamped updates and deletions, retraction, more than two
federates of this client, a resume that has to resend messages, authorization. **Linux was not tried by
hand**: the script and the CMake file use nothing specific to macOS, and the weekly workflow builds and runs
the harness on Ubuntu 24.04 with GCC (see "Weekly run"), but this README records no run on Linux.

`NOTES.md` lists what an RTI and a federate author have to know about this client.

## Run

```sh
interop/pitch-fedpro-cpp/run.sh <rti-host:port> <fom-module-path> <single|pair|chat> [options]

interop/pitch-fedpro-cpp/run.sh 127.0.0.1:15164 fom/RestaurantFOMmodule-2025.xml single --strict
interop/pitch-fedpro-cpp/run.sh 127.0.0.1:15164 fom/RestaurantFOMmodule-2025.xml pair --strict --time
```

Needs `git`, `curl`, `tar`, CMake 3.19 or later with `make`, a C++14 compiler, and network access on the
first run. Nothing is installed system-wide and nothing is written into the repository.

- macOS: the command line tools of Xcode and `brew install cmake`.
- Linux: `apt install git curl cmake make g++`, or the same packages of another distribution (the weekly
  workflow installs `cmake g++ make` this way on Ubuntu 24.04).

On the first run the script

1. fetches FedProClient at the pinned commit into the cache directory
   (`$MICRORTI_INTEROP_CACHE`, default `~/.cache/microrti-interop`; the Java harness uses the same clone);
2. checks the SHA-256 of two licence files against `checksums.sha256` (the sources are pinned by the
   commit id) and refuses a tree with local modifications;
3. downloads the source archive of protobuf 3.21.12 for C++, checks its SHA-256 and builds it as a static
   library in the cache (the client does not build against a current protobuf, see `NOTES.md`, section 5);
4. builds the HLA 4 variant of the client library and the test federate with `CMakeLists.txt` of this
   directory. The library's own source list is used; its presets and toolchain files are not.

Here the first run took 50 s. Later runs rebuild only what changed in `src/`. To start again from
nothing, remove `protobuf-3.21.12` and `cpp-build-03e549a9e63d` from the cache directory.

`tools/with_server.sh <tcp|ws|tls|wss> <single|pair> [options]` starts a fresh `microrti` on a loopback
port chosen by the system (`cargo build -p microrti` first), runs the harness and stops the server.

### Options

| Option | Meaning |
|---|---|
| `--strict` | stop at the first failed step |
| `--time` | also time management: regulation, constrained, a timestamped interaction, advances |
| `--time-steps N` | number of advances in single mode (default 3) |
| `--sync` | synchronization points: the `sync.*` steps |
| `--ownership` | pair mode: the `own.*` steps, ownership management (clause 7) |
| `--mom` | the `mom.*` steps: `HLAfederate` objects and one request with its report (clause 11) |
| `--immediate` | callback model `HLA_IMMEDIATE` (default `HLA_EVOKED`) |
| `--federation NAME` | federation execution name (default `PitchCppInterop-<ms>`) |
| `--logical-time NAME` | `HLAfloat64Time` (default), `HLAinteger64Time`, or `default`: do not name one |
| `--protocol P` | `tcp` (default); `tls`, `websocket`, `websocketsecure` are refused by the client |
| `--settings K=V,...` | more settings for the connect call; FedProClient's own carry the prefix `FedPro.` |
| `--address-scheme` | the form of address and settings of MicroRTI for C++ (see "MicroRTI for C++"); `run-microrti-cpp.sh` adds it |
| `--evoke-seconds S` | length of the `evokeCallbacks` step (default 1) |
| `--wait-seconds S` | how long to wait for an expected callback (default 10) |
| `--step-timeout S` | limit for one step, then the run is abandoned (default 30) |
| `--connect-timeout S` | FedProClient `connect.timeout` (default 10); with `--address-scheme`, `FED_TIMEOUT_CONNECT` |
| `--trace` | log of the client library at level `trace`, on standard error (nothing with `--address-scheme`) |

### Weekly run

The workflow `Interoperability` (`.github/workflows/interop.yml`, described in
[`../pitch-fedpro/README.md`](../pitch-fedpro/README.md), "Weekly run") runs this harness every Monday and
when started by hand, in a job of its own: on Ubuntu 24.04, with CMake, `make` and GCC installed by `apt`,
against a fresh server built from the commit, over TCP:

```
single --strict --time --sync --mom
pair --strict --time --sync --ownership --mom
```

`interop/ci.sh cpp tcp single` and `interop/ci.sh cpp tcp pair` make the same runs on a workstation
(`cargo build -p microrti` first). The output and the server log of a failed job are kept as the artifact
`interop-logs-cpp-tcp`. A run that starts without the cache also builds protobuf and the client library
before the first step.

The workflow also has a job that runs the newest release of MicroRTI for C++. It is turned off until that
client has a release.

## MicroRTI for C++

The same test federate also runs with MicroRTI for C++ (repository
[microrti/microrti-cpp](https://github.com/microrti/microrti-cpp)), the project's own implementation of the
standard C++ API, in place of FedProClient. It is not an independent implementation of the Federate Protocol,
since that library calls the Rust client of this repository: these runs check the C++ library (the API, its
callbacks, its logical times and encoders) against the server.

`run-microrti-cpp.sh` takes the arguments of `run.sh`, builds the test federate against that library alone
(`microrti-cpp/CMakeLists.txt`) and adds `--address-scheme`. That client takes the transport from the scheme of
the RTI address (`tcp://`, `tls://`, `ws://`, `wss://`) and its additional settings as `KEY=VALUE` lines
(`FED_TIMEOUT_CONNECT`, `TLS_TRUST_ANCHORS`, ...), where FedProClient takes `FedPro.` settings separated by
commas; the standard leaves the form of both to each implementation (1516.1 4.2). The option builds the
address from `--protocol` and the lines from `--connect-timeout` and `--settings`. The library is

- the installed package or unpacked release archive that `$MICRORTI_CPP_PREFIX` names;
- or the checkout of `microrti-cpp` that `$MICRORTI_CPP_SOURCE` names, built in the cache directory. That
  needs `cargo`, unless `$MICRORTI_CPP_CORE` names the core of that library, already built.

`interop/ci.sh microrti-cpp <transport> <single|pair>` makes the runs of the FedProClient job, with the same
groups and the same step counts (37 and 72), on `tcp`, `ws`, `tls` and `wss`, and on three more:

- `tls-auth` and `wss-auth` make a certificate for `127.0.0.1` with `openssl`, give it to the server and to the
  client as its trust anchor (`TLS_TRUST_ANCHORS`), and fail unless every connect reports that setting
  applied. On `tls` and `wss` the client encrypts without checking the certificate of the server;
- `embedded` starts no server: the RTI is inside the process (`embedded:` as the RTI address), and both
  federates of the pair reach the same one.

```sh
export MICRORTI_CPP_SOURCE=../microrti-cpp
interop/ci.sh microrti-cpp wss pair
interop/ci.sh microrti-cpp embedded pair --immediate
MICRORTI_INTEROP_CLIENT=microrti-cpp interop/pitch-fedpro-cpp/tools/with_chat.sh cpp-first
```

Checked on 2026-12-28 with a checkout of `microrti-cpp` before its first release and the `microrti` server
0.8.1, on macOS (arm64, Apple clang 21): 37 and 72 steps on each of `tcp`, `ws`, `tls`, `wss`, `tls-auth`,
`wss-auth` and `embedded`, with `HLA_EVOKED` and with `--immediate`; the mixed federation below in both orders
and both callback models. With a trust anchor that did not sign the certificate of the server, connect fails
(`invalid peer certificate`). The same day, with the archives of a trial release and the released server 0.8.1:
the same 28 runs on Ubuntu 24.04 (x86-64, GCC 13.3), and on Windows (x86-64, Visual Studio 2022) the federate
built with `microrti-cpp/CMakeLists.txt` and started by hand, since the scripts need a POSIX shell: 37 and 72
steps on `tcp`, `ws`, `tls`, `wss` (both with a trust anchor) and `embedded`, with both callback models.

## Scenario

The steps carry the names of the Java harness where they do the same thing.

**single**: connect; list federation executions and wait for the report; create the federation execution
with the FOM module; join with a name and check Get Federate Name; get the handles of
`HLAobjectRoot.Food.Drink.Soda` (`NumberCups`, `Flavor`) and of
`HLAinteractionRoot.CustomerTransactions.FoodServed.MainCourseServed` (three parameters), and the names
back from the handles; publish and subscribe both classes; register an object instance, ask for its name
and for the handle of that name; update the attribute values; send the interaction; evoke callbacks for a
while; resign; destroy; disconnect.

**pair**: federates A and B in one process, each with its own RTI ambassador and session. A publishes, B
subscribes. The run checks that both get the same handles and different federate handles, and that B
receives: the discovery (class, name, producing federate), the reflection (both values octet for octet,
tag, producing federate), the interaction (three parameter values octet for octet, tag, producing
federate) and the removal (tag, producing federate).

The options add steps after the first interaction, in this order:

| Option | Steps | What it checks |
|---|---|---|
| `--mom` | 8 | The observer (the single federate, or B looking at A) subscribes to `HLAobjectRoot.HLAmanager.HLAfederate` and discovers one instance per joined federate; Request Attribute Value Update on the class; `HLAfederateHandle`, `HLAfederateName` and `HLAfederateType` of the subject, the handle also through `decodeFederateHandle` and Get Federate Name. Then `HLArequestPublications`: the report names the subject and lists exactly the interaction classes it publishes. Every value is decoded with the encoders of the client library; a value not consumed to its last octet fails the step. |
| `--ownership` (pair) | 16 | On `Flavor` of A's instance: Is Attribute Owned By Federate on both sides; Query Attribute Ownership and its answer; negotiated divestiture to the end with its tags, A still owning before Confirm Divestiture; the new owner updates and the former owner reflects; an update by the former owner is refused with `AttributeNotOwned`; A acquires again, B is asked to release and answers with Divestiture If Wanted; Acquisition If Available of an owned attribute ends in Attribute Ownership Unavailable. |
| `--sync` | 8 pair, 3 single | A point of the whole federation announced to both with its tag; a second registration of the label refused with its reason; Federation Synchronized not before the last achievement (witness: a List Federation Executions round trip made in between) and then with an empty failed set. |
| `--time` | 13 pair, 9 single | pair: A regulating, B constrained; an interaction A stamps reaches B with its time, both order types `TIMESTAMP`, before the grant of that time; Query Logical Time on both; Enable Asynchronous Delivery. single: regulation, N advances each granted at the requested time, Query Logical Time. With `HLAfloat64Time` or `HLAinteger64Time`. |

### Mixed federation

```sh
cargo build -p microrti -p microrti-examples --bins
interop/pitch-fedpro-cpp/tools/with_chat.sh rust-first
interop/pitch-fedpro-cpp/tools/with_chat.sh cpp-first --immediate
```

The **chat** mode makes the C++ federate one participant of the chat room of the `chat` example of this
repository (`crates/microrti-examples`, built on `microrti-client`), with the FOM module of that example.
`tools/with_chat.sh` starts a server and both programs, in either order: the first one creates the
federation execution, through its own client library, and the other joins it. The C++ side reserves its
name, registers its participant, discovers the other one by name, asks for its `Name` attribute and
decodes it, sends one line and waits for the line of the other (14 steps). The script then checks the
output of the `chat` example: it must have seen the C++ participant join, say its line and leave
(`PEERCHECK OK|FAIL`). The chat mode takes `--federation`, `--peer`, and optionally `--name`, `--say` and
`--expect`. With `MICRORTI_INTEROP_CLIENT=microrti-cpp`, the C++ federate uses MicroRTI for C++.

## Output

One line per event on standard output; the log of the client library goes to standard error.

```
INFO <step> key=value ...               details of a result (handles, names, ...)
STEP <name> OK
STEP <name> FAIL <exception>: <message>
STEP <name> SKIP <reason>               a precondition failed earlier (never with --strict)
CALLBACK [A|B] <callback> arg=value ... every callback delivered to a federate ambassador
CLEANUP <name> OK|FAIL ...              resign, destroy, disconnect after a failure
RESULT PASS|FAIL ok=<n> failed=<n> skipped=<n> [aborted=timeout]
```

In pair mode step names carry the federate: `A.connect`, `B.reflectAttributeValues`. Handles and values
are printed in hexadecimal.

| Exit status | Meaning |
|---|---|
| 0 | all steps passed |
| 1 | at least one step failed or was skipped |
| 2 | usage or set-up error (also from `run.sh`: missing tool, checksum mismatch, build failure) |
| 3 | a step exceeded `--step-timeout`; the run was abandoned |

Reading a failure:

- `STEP connect FAIL ConnectionFailed: ...` nothing listens there, the transport is not implemented by
  the client, or the session handshake failed.
- `FAIL <HLA exception>` the RTI answered the call with that exception.
- `FAIL RTIinternalError: Unexpected exception '<name>'` the RTI sent an exception name the client does
  not know.
- `FAIL TimeoutException: no matching <callback> callback within ...` the callback never came, or the
  client could not decode it: run again with `--trace`.
- `FAIL CheckFailed: ...` the callback came with other values than were sent.
- exit status 3: a call got no response at all.

Against a closed port:

```
$ interop/pitch-fedpro-cpp/run.sh 127.0.0.1:1 fom/RestaurantFOMmodule-2025.xml single --strict
STEP connect FAIL ConnectionFailed: Failed to start FedPro session: Could not connect: Connection refused
RESULT FAIL ok=0 failed=1 skipped=0
$ echo $?
1
```

## Third-party pieces

Downloaded by `run.sh` into the cache directory; none of it is copied into this repository.

| Piece | Version | Licence |
|---|---|---|
| Pitch-Technologies/FedProClient | tag `v2.1.1`, commit `03e549a9e63db239be1828c58886d59791976bcf` | Apache-2.0 |
| HLA 4 C++ API and generated protobuf sources, inside that repository | IEEE 1516.1-2025 | IEEE royalty-free licence stated in the file headers |
| spdlog, inside that repository (`cpp/third_party`) | 1.13.0 | MIT |
| Protocol Buffers for C++ (`protobuf-cpp-3.21.12.tar.gz` of the project's release `v21.12`) | 3.21.12 | BSD-3-Clause |

The SHA-256 values are in `checksums.sha256` and, for the protobuf archive, in `run.sh`. The repository
also holds GoogleTest and the unit tests of the client; the harness does not build them.

## Files

| File | Content |
|---|---|
| `run.sh` | fetch, verify, build, run |
| `CMakeLists.txt` | builds the client library from its own source list, and the test federate |
| `run-microrti-cpp.sh`, `microrti-cpp/CMakeLists.txt` | the same test federate with MicroRTI for C++ (installed package or checkout) |
| `checksums.sha256` | SHA-256 of the licence files at the pinned commit |
| `src/main.cpp`, `src/scenario.*` | options; the scenarios (our code, standard API only) |
| `src/harness.*` | output lines, steps, the callback log |
| `tools/with_server.sh` | a fresh loopback `microrti` for one run of the harness (`MICRORTI_INTEROP_CLIENT` chooses `run.sh` or `run-microrti-cpp.sh`) |
| `tools/with_chat.sh` | the mixed federation with the `chat` example |
| `NOTES.md` | behaviour of the client, and the runs behind it |

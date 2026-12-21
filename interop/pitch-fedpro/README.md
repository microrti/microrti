# Interoperability harness: Pitch FedProClient (Java) against MicroRTI

A scripted HLA 4 federate that reaches the RTI through a **third-party** implementation of the
Federate Protocol (IEEE Std 1516.1-2025, clause 12.13): the open-source client library
[Pitch-Technologies/FedProClient](https://github.com/Pitch-Technologies/FedProClient). The federate is
written against the standard `hla.rti1516_2025` Java API only; everything below that API is Pitch code.

## What it proves, and what not

A passing run shows that the RTI at the given address

- completes the session handshake of an independent client and keeps the session alive (12.13.4);
- decodes that client's protobuf call requests and answers in a form the client accepts (12.13.3);
- delivers callbacks the client can decode, with the values that were sent (pair mode).

It does not prove conformance. The base scenario exercises about 25 services on one object class and one
interaction class; the optional groups (see "Optional groups") add ownership management, data distribution
management, synchronization points, save and restore, the management object model and the rest of
declaration and object management, always with two federates at most. It says nothing about the C++
variant of the client, which is a separate code base: [`../pitch-fedpro-cpp`](../pitch-fedpro-cpp) has a
harness of its own for that one.

## Verified interoperability

With Pitch FedProClient v2.1.1 and the microRTI server, `--time --strict` passes all 44 steps of the
pair scenario on each of TCP, WebSocket, TLS and secure WebSocket. The single-federate scenario passes
all 30 steps on each of TCP and WebSocket. The two secure runs use a self-signed server certificate and
`FedPro.tls.mode=ENCRYPTED`; these particular runs check encryption, not certificate validation.

Checked again on 2026-11-30 against the server built from `d52d6fb` (complete MOM, grouped callback
responses): same counts on all four transports for both scenarios. With `--mom` added, single passes
39 steps and pair 53 on each of the four transports.

Checked again on 2026-11-30 against the server built from `9836804`, with the optional groups. On each of
TCP, WebSocket, TLS and secure WebSocket, with `--strict` and with both callback models:

| Run | Steps passed |
|---|---|
| `single`, `single --time`, `pair`, `pair --time` (unchanged) | 21, 30, 33, 44 |
| `single --time --mom`, `pair --time --mom` (unchanged) | 39, 53 |
| `pair --ownership` | 79 |
| `pair --ddm` | 62 |
| `pair --sync` | 45 |
| `pair --save`, `single --save` | 62, 41 |
| `pair --mom-ext`, `single --mom-ext` | 70, 53 |
| `pair --objects` | 68 |
| `pair --burst 100` | 36 |
| `pair --time --sync --mom --mom-ext --objects --ownership --ddm --save --burst 100` | 247 |
| `single --time --sync --mom --mom-ext --save` | 99 |

The per-group lines were run with the default callback model; the two last lines with `HLA_EVOKED` and
with `--immediate`, and the pair one also with `--logical-time HLAinteger64Time` over TCP. No step fails:
there is no known failure. Through `tools/flaky_proxy.py` (plain TCP), `pair --burst` passed with the
connections of both federates reset in the middle of the stream.

Checked again on 2026-12-01 against the server built from `2b22509` (release 0.3.0), through
`interop/ci.sh`, which makes the runs of the weekly workflow (see "Weekly run"), on macOS with JDK 11:
the two last lines of the table, 99 and 247 steps, on each of the four transports, once with an empty
cache directory and once with the cache in place.

One point of the standard had to be settled by the harness: `HLAFOMmoduleIndicator` (clause 11, Table 20)
is an "order number" whose base the standard does not give. `microrti` counts from 0, and
the harness sends 0 (the only FOM module of the scenario); an index past the list gives no report but an
`HLAreportMOMexception`. (Before that choice the base was 1; the runs recorded above were made
with it.)

Not covered by any group: a save at a logical time, an aborted or failed save or restore, timestamped
updates and deletions with retraction, Next Message Request and Flush Queue Request, passive
subscriptions, update rate reduction, more than two federates, a federate lost by a purged session, FOM
modules added at join, authorization, and certificate validation over TLS.

Earlier transport-only runs also passed against the server role of the `microrti-fedpro` crate with a
toy service behind it (see "Trying it without the RTI").

`NOTES.md` lists the wire behaviour of the client that an RTI has to cope with.

## Run

```sh
interop/pitch-fedpro/run.sh <rti-host:port> <fom-module-path> <single|pair> [options]

interop/pitch-fedpro/run.sh 127.0.0.1:15164 fom/RestaurantFOMmodule-2025.xml single --strict
interop/pitch-fedpro/run.sh 127.0.0.1:15164 fom/RestaurantFOMmodule-2025.xml pair --strict --time
```

Needs `git`, `java` and `javac` 11 or later, and network access on the first run. Nothing is installed
system-wide and nothing is written into the repository.

On the first run the script

1. fetches FedProClient at the pinned commit into the cache directory
   (`$MICRORTI_INTEROP_CACHE`, default `~/.cache/microrti-interop`);
2. checks the SHA-256 of the licence and of the bundled jars against `checksums.sha256` (the sources are
   pinned by the commit id) and refuses a tree with local modifications;
3. compiles the HLA 4 variant of the client with plain `javac` (1336 source files, about 10 s; the
   project's own Gradle build is not used and no build tool is downloaded);
4. compiles the test federate (on every run) and starts it.

The cache takes 71 MB (clone 51 MB, classes 19 MB).

### Options

| Option | Meaning |
|---|---|
| `--strict` | stop at the first failed step |
| `--time` | also time management: regulation, constrained, advances |
| `--time-steps N` | number of advances in single mode (default 3) |
| `--sync` | synchronization points: one point in single mode, the `sync.*` group in pair mode |
| `--mom` | also the management object model: `HLAfederate` objects and one request (see Scenario) |
| `--mom-ext` | the `momx.*` group: much more of the management object model (clause 11) |
| `--ownership` | pair mode: the `own.*` group, ownership management (clause 7) |
| `--ddm` | pair mode: the `ddm.*` group, data distribution management (clause 9) |
| `--objects` | pair mode: the `obj.*` group, more of declaration and object management (clauses 5, 6) |
| `--save` | the `save.*` group: federation save and restore (clause 4) |
| `--burst N` | pair mode: the `burst.*` group, N numbered interactions and updates from A to B |
| `--burst-ms MS` | pause between two messages of the burst (default 5) |
| `--immediate` | callback model `HLA_IMMEDIATE` (default `HLA_EVOKED`) |
| `--federation NAME` | federation execution name (default `PitchInterop-<ms>`) |
| `--logical-time NAME` | create the federation with this time type, e.g. `HLAinteger64Time` |
| `--protocol P` | `tcp` (default), `tls`, `websocket`, `websocketsecure` |
| `--settings K=V,...` | more settings for the connect call; FedProClient's own carry the prefix `FedPro.` |
| `--address-scheme` | the form of address and settings of MicroRTI for Java (see "MicroRTI for Java"); `run-microrti-java.sh` adds it |
| `--evoke-seconds S` | length of the `evokeCallbacks` step (default 2) |
| `--wait-seconds S` | how long to wait for an expected callback (default 10) |
| `--step-timeout S` | limit for one step, then the run is aborted (default 30) |
| `--connect-timeout S` | FedProClient `connect.timeout` (default 10); with `--address-scheme`, `FED_TIMEOUT_CONNECT` |
| `--trace` | every Federate Protocol message of the client on standard error |

For TLS with a certificate the JDK does not trust, add `--settings FedPro.tls.mode=ENCRYPTED`
(encryption without validation, 12.13.5.1 a), or give a key store (`FedPro.keystore.path`, ...).

### Weekly run

The workflow `Interoperability` (`.github/workflows/interop.yml`) runs this harness every Monday and when
started by hand (`gh workflow run interop.yml`, or the Actions tab), never on a pull request. It builds
the server from the commit, then, on Ubuntu 24.04 with the Temurin JDK 11, runs in one job per transport
(`tcp`, `ws`, `tls`, `wss`), each time on a fresh server:

```
single --strict --time --sync --mom --mom-ext --save
pair --strict --time --sync --mom --mom-ext --objects --ownership --ddm --save --burst 100
```

The same two runs are made with MicroRTI for Java, the newest release on Maven Central, in one job per
transport (`tcp`, `ws`, `tls`, `wss`, and `tls-auth`, see "MicroRTI for Java"). The C++ harness runs in a
job of its own (see [`../pitch-fedpro-cpp`](../pitch-fedpro-cpp)). A failed step fails the job, the first
`STEP ... FAIL` line becomes an error annotation, every `RESULT` line goes to the summary of the run, and
the output and the server log of a failed job are kept as the artifact `interop-logs-<client>-<transport>`
(`java` or `microrti-java`).

`interop/ci.sh` makes one of these runs on a workstation, the same way, after `cargo build -p microrti`:

```sh
interop/ci.sh java tls pair
interop/ci.sh java tcp single --immediate     # more options go to the harness
```

It keeps the output of the harness and the server log in `$MICRORTI_INTEROP_LOGS` (default
`microrti-interop-logs` in the temporary directory). The workflow keeps the cache directory between runs
while GitHub keeps it, which is seven days after its last use, so a weekly run often starts without it:
on a workstation that costs 12 s more for the Java client and 45 s for the C++ one, which builds protobuf
and the client library. GitHub turns a scheduled workflow off after 60 days without activity in a public
repository; it is turned on again in the Actions tab.

## MicroRTI for Java

The same test federate also runs with MicroRTI for Java (`org.microrti:microrti`, repository
[microrti/microrti-java](https://github.com/microrti/microrti-java)), the project's own implementation of
the standard Java API, in place of FedProClient. It is not an independent implementation of the Federate
Protocol, since the jar calls the Rust client of this repository through JNI: these runs check the Java
library (the API, its callbacks, its time and encoding factories) against the server.

`run-microrti-java.sh` takes the arguments of `run.sh`, compiles the test federate against the jar alone
(the standard API is in it) and adds `--address-scheme`. That client takes the transport from the scheme of
the RTI address (`tcp://`, `tls://`, `ws://`, `wss://`) and its additional settings as `KEY=VALUE` lines
(`FED_TIMEOUT_CONNECT`, `TLS_TRUST_ANCHORS`, ...), where FedProClient takes `FedPro.` settings separated by
commas; the standard leaves the form of both to each implementation (1516.1 4.2). The option builds the
address from `--protocol` and the lines from `--connect-timeout` and `--settings`. The jar is

- `$MICRORTI_JAVA_JAR` when set, for example a jar just built;
- otherwise `org.microrti:microrti` from Maven Central at `$MICRORTI_JAVA_VERSION` (default `latest`, the
  newest release), fetched once into the cache directory (`microrti-java/`, 28 MB) and checked on every
  run against the SHA-256 that Maven Central publishes with it.

`interop/ci.sh microrti-java <transport> <single|pair>` makes the runs of the FedProClient jobs, with the
same groups and the same step counts (99 and 247), on `tcp`, `ws`, `tls` and `wss`. Over TLS the client
then encrypts without checking the certificate of the server, like FedProClient with
`FedPro.tls.mode=ENCRYPTED`. Two more transports check it: `tls-auth` and `wss-auth` make a certificate for
`127.0.0.1` with `openssl`, give it to the server (`--tls-cert`, `--tls-key`) and to the client as its trust
anchor (`TLS_TRUST_ANCHORS`), and fail unless every connect reports that setting applied.

```sh
interop/ci.sh microrti-java wss pair
MICRORTI_JAVA_VERSION=0.1.0 interop/ci.sh microrti-java tls-auth single
MICRORTI_JAVA_JAR=../microrti-java/target/microrti-0.1.1-SNAPSHOT.jar interop/ci.sh microrti-java tcp pair
```

The `LOG` lines come from the log of either library (`se.pitch.oss.fedpro` or `org.microrti`, through
java.util.logging); MicroRTI for Java logs only problems there, so `--trace` adds little with it.

Checked on 2026-12-21 against the server built from `30f4daa` (0.7.1) with `org.microrti:microrti:0.1.0`
from Maven Central: 99 and 247 steps on each of `tcp`, `ws`, `tls`, `wss`, `tls-auth` and `wss-auth`.
With a trust anchor that did not sign the certificate of the server, connect fails (`invalid peer
certificate`). The CI of `microrti-java` runs the scenario against the jar it has just built.

## Scenario

**single**: connect; list federation executions and wait for the report; create the federation execution
with the FOM module; join; get the handles of `HLAobjectRoot.Food.Drink.Soda` (`NumberCups`, `Flavor`)
and of `HLAinteractionRoot.CustomerTransactions.FoodServed.MainCourseServed` (`TemperatureOk`,
`AccuracyOk`, `TimelinessOk`); publish and subscribe both classes; register an object instance and ask
for its name; update the attribute values; send the interaction; with `--sync` a synchronization point;
evoke callbacks for a while; with `--time` enable time regulation and time constrained, advance N
times, query the logical time; resign; destroy; disconnect.

**pair**: federates A and B in one JVM, each with its own session. A publishes, B subscribes. The run
checks that both get the same handles, and that B receives: the discovery (class, name, producing
federate), the reflection (both values byte for byte, tag, producing federate), the interaction (three
parameter values, tag) and the removal. With `--time`, A becomes regulating and B constrained; a
timestamped interaction sent by A must reach B with its timestamp, in timestamp order, before B's grant.

**`--mom`** (clause 11) adds nine steps named `mom.*`, run by the single federate on itself or by B
on A, after the first interaction: subscribe to `HLAobjectRoot.HLAmanager.HLAfederate` (`HLAfederateHandle`,
`HLAfederateName`, `HLAfederateType`) and discover one instance per joined federate; Request Attribute
Value Update on the class, then check the name, the type and the handle of the observed federate; publish
`HLArequestPublications`, subscribe to `HLAreportInteractionPublication`, send the request and check
that the report names the observed federate and lists exactly the interaction classes it publishes.
Every MOM value is decoded with the client library's own encoders (`HLAfederateHandle`,
`HLAunicodeString`, `HLAvariableArray` of `HLAinteractionClassHandle`), so the RTI's encoding of
handles, strings and handle lists is checked by third-party code.

## Optional groups

Each group is an option, off by default, so the step counts of the base scenario do not change. The steps
of a group carry its name (`A.own.confirmDivestiture`). The groups run in this order, after the first
interaction of the base scenario: `--mom`, `--mom-ext`, `--objects`, `--ownership`, `--ddm`, `--sync`,
`--save`, `--burst`, then `--time`. Every value a group receives is decoded with the encoders of the client
library and compared with what was sent or with what the RTI's own services answer.

A group proves a **non-delivery** only with a positive witness: either a later message that must arrive
and does, or a round trip (List Federation Executions and its report) after which everything the RTI had
queued for that federate has been delivered.

| Group | Steps | What it checks |
|---|---|---|
| `--ownership` (pair) | 46 | On an `Employee.Server` instance of A: Is Attribute Owned By Federate; Query Attribute Ownership with its two answers; negotiated divestiture to the end, ownership unchanged before Confirm Divestiture; intrusive acquisition with Request Attribute Ownership Release and Divestiture If Wanted; Release Denied ending in Attribute Ownership Unavailable; a cancelled acquisition; Acquisition If Available on an owned and on an unowned attribute; unconditional divestiture, the divesting federate not being asked. The user-supplied tags follow 7.1.4. The new owner updates, the former owner reflects. |
| `--ddm` (pair) | 29 | Dimension handles, names, upper bounds, available dimensions; regions created, committed, read back; an invalid range refused; subscription with regions; of two instances registered with regions only the overlapping one is discovered and reflected; conveyed regions read back with Get Range Bounds; a region moved into and out of overlap (9.3), an update sent before the commit still delivered; Associate and Unassociate Regions For Updates; Request Attribute Value Update With Regions; interactions with regions; a region in use cannot be deleted. Receiver A, sender B. |
| `--sync` (pair) | 12 | A point of the whole federation announced to both with its tag; a second registration of the label refused without side effect; Federation Synchronized only after the last achievement; a point whose synchronization set is B alone, reported as failed by B. |
| `--save` | 29 pair, 20 single | Name reserved; Request Federation Save, Initiate at every federate, `SaveInProgress`, Save Begun, status query, Federation Saved only after the last Save Complete; the base instance deleted and another registered under the reserved name; an unknown label refused; Request Federation Restore, Succeeded, Restore Begun, Initiate with the same name and handle, `RestoreInProgress`, status query, Restore Complete, Federation Restored. Then the state of before the save: the deleted instance exists, is owned, is reflected by B without a new discovery; the later instance is gone and the reserved name is free again. |
| `--mom-ext` | 37 pair, 32 single, 2 more with `--time`, 1 more with `--save` | The `HLAfederation` object (16 attributes); the 42 attributes of the subject's `HLAfederate` object, compared with the federate's own services; `HLArequestSubscriptions`, `HLArequestPublications`, the count requests, `HLArequestObjectInstanceInformation`, `HLArequestFOMmoduleData`, the four `HLAfederation` requests, with NULL responses where nothing exists; `HLAsetTiming` (no periodic update before, period respected, stop); `HLAsetSwitches` with one parameter; `HLAservice` interactions with their effect (Synchronization Point Achieved, publish and unpublish, subscribe and unsubscribe an interaction class on behalf of the subject); `HLAreportMOMexception` for a missing parameter and for a failed precondition; `HLAreportException`; `HLAreportServiceInvocation` (name, service group, arguments, serial numbers). With `--time`: `HLAtimeRegulating` updated without request, time attributes equal to the Query services. A decoder that does not consume a value to its last byte fails the step. |
| `--objects` (pair) | 35 | Start and Stop Registration; name reservation, single and multiple, with its refusals; Attributes In Scope, Turn Updates On, the automatic Provide of the Auto-Provide Switch; Request Attribute Value Update by instance and by class; transportation type change of an attribute (an update of two attributes arrives as two reflections) and of an interaction class; Turn Interactions On and Off; directed interactions subscribed by ownership and universally; Local Delete Object Instance and the new discovery; Attributes Out Of Scope when the owner divests, none for the federate that unsubscribes. |
| `--burst N` (pair) | 3 | N numbered interactions and N numbered updates arrive exactly once, in order, each value with its own tag. For session resume, see below. |

`--mom-ext` expects the counters of the base scenario (one update, one interaction): it runs before the
other groups for that reason.

### Session resume

`tools/with_server.sh` starts a fresh `microrti` on a loopback port chosen by the system, runs the
harness and stops the server. With `MICRORTI_PROXY_CUT=<seconds>` the run goes through
`tools/flaky_proxy.py`, which resets the connections of both federates once:

```sh
interop/pitch-fedpro/tools/with_server.sh tcp pair --strict --time --mom
MICRORTI_PROXY_CUT=2 interop/pitch-fedpro/tools/with_server.sh tcp pair --strict --burst 1500 --burst-ms 0
```

The cut falls inside `A.burst.send`; both sessions resume (12.13.4.4) and B still receives every message
exactly once. Plain TCP only: the relay does not speak TLS or WebSocket.

## Output

One line per event on standard output; the log of the client library goes to standard error.

```
INFO <step> key=value ...               details of a result (handles, names, ...)
STEP <name> OK
STEP <name> FAIL <exception>: <message>
STEP <name> SKIP <reason>               a precondition failed earlier (never with --strict)
CALLBACK [A|B] <callback> arg=value ... every callback delivered to a federate ambassador
LOG <level> <source>: <message>         warning or error logged by the client library
CLEANUP <name> OK|FAIL ...              resign, destroy, disconnect after a failure
RESULT PASS|FAIL ok=<n> failed=<n> skipped=<n> [aborted=timeout]
```

In pair mode step names carry the federate: `A.connect`, `B.reflectAttributeValues`. Handles and values
are printed in hexadecimal.

| Exit status | Meaning |
|---|---|
| 0 | all steps passed |
| 1 | at least one step failed or was skipped |
| 2 | usage or set-up error (also from `run.sh`: missing tool, checksum mismatch) |
| 3 | a step exceeded `--step-timeout`; the run was abandoned |

Reading a failure:

- `STEP connect FAIL ConnectionFailed: ...` nothing listens there, or the session handshake failed.
- `FAIL <HLA exception>` the RTI answered the call with that exception.
- `FAIL RTIinternalError: Unexpected exception '<name>'` the RTI sent an exception name that is not an
  HLA exception.
- `FAIL TimeoutException: no matching <callback> callback within ...` the callback never came, or the
  client could not decode it: look for a `LOG SEVERE` line just before.
- `FAIL CheckFailed: ...` the callback came with other values than were sent.
- exit status 3: a call got no response at all. Run again with `--trace`.

Against a closed port:

```
$ interop/pitch-fedpro/run.sh 127.0.0.1:15999 fom/RestaurantFOMmodule-2025.xml single --strict
STEP connect FAIL ConnectionFailed: Failed to start FedPro session: Failed to connect to FedPro server at 127.0.0.1:15999 (java.net.ConnectException: Connection refused (Connection refused))
RESULT FAIL ok=0 failed=1 skipped=0
$ echo $?
1
```

## Trying it without the RTI

`crates/microrti-fedpro/examples/toy_rti.rs` puts a toy service behind the real Federate Protocol server
of `microrti-fedpro`. It reads no FOM, checks no precondition and knows only the services of this
scenario: enough to see the harness pass and to watch the session layer.

```sh
cargo run -p microrti-fedpro --example toy_rti -- --tcp 127.0.0.1:15364 --ws 127.0.0.1:15380 \
  --tls 127.0.0.1:15365 --wss 127.0.0.1:15443
```

`tools/flaky_proxy.py <listen-port> <target-host:port> <seconds>` relays TCP and cuts the connection
once: run the harness through it with `--trace --evoke-seconds 8` to watch a session resume (12.13.4.4).

## Third-party pieces

Downloaded by `run.sh` into the cache directory; none of it is copied into this repository.

| Piece | Version | Licence |
|---|---|---|
| Pitch-Technologies/FedProClient | tag `v2.1.1`, commit `03e549a9e63db239be1828c58886d59791976bcf` (2026-10-20) | Apache-2.0 |
| HLA 4 Java API and protobuf definitions, inside that repository | IEEE 1516.1-2025 | IEEE royalty-free licence stated in the file headers |
| `protobuf-java` (in `java/lib`) | 4.29.1 | BSD-3-Clause |
| `Java-WebSocket` (in `java/lib`) | 1.6.0 | MIT |
| `slf4j-api`, `slf4j-nop` (in `java/lib`) | 2.0.17 | MIT |
| `jcip-annotations` (in `java/lib`) | 1.0 | the repository ships an Apache-2.0 text for it |

The SHA-256 values are in `checksums.sha256`. The jars come with the FedProClient repository: nothing is
fetched from Maven Central. The repository also holds JUnit 4.12 and Hamcrest 1.3, a Gradle wrapper and
the C++ client; the harness uses none of them.

FedProClient ships **no** server, mock RTI or protocol test peer: its tests are unit tests on in-memory
sockets (Java, JUnit) and with hand-built packets (C++, GoogleTest).

## Other implementations of the Federate Protocol

As found on 2026-11-23; none of them was downloaded.

- **VTMAK/Python-Federate-Protocol** (GitHub): federate side in Python, made for the MAK RTI. No licence
  file was seen in the repository listing.
- **MAK RTI 5** and other commercial RTIs with a Federate Protocol server.
- **Fora.Rti** (NuGet, .NET, binary): an RTI with a Federate Protocol server; its notes say it was
  verified with FedProClient. Licence not examined.
- **@hla4ts** (npm, TypeScript): mirrors the Pitch client, so not independent.
- No Federate Protocol support was found in OpenRTI, Portico or CERTI.

## Files

| File | Content |
|---|---|
| `run.sh` | fetch, verify, build, run |
| `run-microrti-java.sh` | the same test federate with MicroRTI for Java (jar given or fetched from Maven Central) |
| `checksums.sha256` | SHA-256 of the licence and the jars at the pinned commit |
| `src/microrti/interop/*.java` | the test federate (our code, standard API only) |
| `src/microrti/interop/Group.java` and `Ownership`, `Ddm`, `Sync`, `SaveRestore`, `MomExt`, `Objects`, `Burst` | the optional groups |
| `tools/with_server.sh` | a fresh loopback `microrti` for one run of the harness (`MICRORTI_INTEROP_CLIENT` chooses `run.sh` or `run-microrti-java.sh`), optionally through the relay |
| `tools/flaky_proxy.py` | TCP relay that cuts the connection once |
| `NOTES.md` | wire behaviour of the client |

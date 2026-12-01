# Pitch FedProClient (C++): what an RTI and a federate have to cope with

Subject: `Pitch-Technologies/FedProClient`, tag `v2.1.1`, commit `03e549a9e63db239be1828c58886d59791976bcf`,
C++ client with the HLA 4 API (`cpp/src/fedpro`, library `librti1516_2025`). The Java client of the same
repository is a separate code base; its notes are in `../pitch-fedpro/NOTES.md`. Clause numbers refer to
IEEE Std 1516.1-2025.

Each item says how it is known:

- **[S]** read in the client source at the pinned commit;
- **[R]** observed in a run of this harness against the `microrti` server (section 6).

## 1. What breaks interoperability if the RTI does it differently

1. **Create Federation Execution always names a logical time implementation, possibly the empty one**
   [S][R]. The three create methods of the standard C++ API take `logicalTimeImplementationName` with the
   default value `L""` (12.12.5.1). The client forwards the argument unchanged in
   `CreateFederationExecutionWithTimeRequest` or `CreateFederationExecutionWithModulesAndTimeRequest`; it
   never sends the request forms without a time. A federate that relies on the default argument, such as
   the chat sample shipped with the client, therefore sends the empty string. An RTI must read the empty
   name as "not provided" (4.5.1 d). `microrti` built from `48c640e` answers
   `CouldNotCreateLogicalTimeFactory` instead: the harness names `HLAfloat64Time` unless told otherwise,
   and `--logical-time default` shows the failure.
2. **Only plain TCP exists** [S][R]. `connect.protocol` accepts `tls`, `websocket` and `websocketsecure`,
   but the three transports throw `Unimplemented transport type`; `connect` then raises `ConnectionFailed`
   without a packet on the wire. An RTI reached by this client needs a TCP listener (12.13.5).
3. **Resume request without sequence number** [S][R], as in the Java client: `CTRL_RESUME_REQUEST` carries
   `0x80000000` in the header field "sequence number" (the client logs it as `-2147483648`). The server
   accepted it with its default `ServerConfig::lenient_resume_sequence_number`; the session resumed and
   the run passed.
4. **The join result selects the time type** [S][R]. The client builds its time factory from
   `JoinResult.logicalTimeImplementationName`; `HLAfloat64Time` and `HLAinteger64Time` both ran. A federate
   must pass `LogicalTime` objects of that very type: the client checks the dynamic type against its
   factory before it encodes a time.
5. **FOM modules are sent whole** [S][R]. A module given as a file path, or as a `file://` URL that
   resolves on the federate side, is read and sent as `file { name, content }` whatever its size; the
   client has no code for the compressed form (12.13.3.3 a) 3), which the Java client uses above 1024
   bytes. Anything else is sent as `url`. Seen with the 52 kB Restaurant module.
6. **The RTI address never reaches the RTI** [S]: `RtiConfiguration.rtiAddress` (`host[:port]`, split at
   the first colon) is the address of the Federate Protocol server, as in the Java client. Settings with the
   prefix `FedPro.` in the additional settings belong to the client; the connect result seen by the federate
   was `configurationUsed=false`, `addressUsed=false`, `SETTINGS_IGNORED` [R].

## 2. Session layer (12.13.4) [R]

Read from the client log at level `trace` (`--trace`):

- `CTRL_NEW_SESSION` is federate message 0; every later message of the federate takes the next number,
  HLA calls, callback responses, heartbeats and `CTRL_TERMINATE_SESSION` alike. The RTI's
  `CTRL_NEW_SESSION_STATUS` was accepted with sequence number 1, `CTRL_HEARTBEAT_RESPONSE` and
  `CTRL_SESSION_TERMINATED` with ordinary numbers.
- Heartbeat: with `FedPro.FED_INT_HEART=1` the client sent one `CTRL_HEARTBEAT` per idle second (numbers
  29, 30, 31) and received a `CTRL_HEARTBEAT_RESPONSE` for each. The default interval is 60 s.
- Resume (12.13.4.4): after a connection reset in the middle of a run (through
  `../pitch-fedpro/tools/flaky_proxy.py`) the client went `RUNNING`, `DROPPED`, `RESUMING`, sent
  `CTRL_RESUME_REQUEST`, received `CTRL_RESUME_STATUS` and was `RUNNING` again 3 ms later; the server
  logged `session resumed ... resent=0` and the scenario passed all its steps. No message was in flight at
  the cut: a resume that has to resend was not provoked with this client.
- `disconnect` sends `CTRL_TERMINATE_SESSION` and waits for `CTRL_SESSION_TERMINATED`.

## 3. HLA service layer (12.13.3)

- **Handles** [S][R]: opaque octet strings, kept as received. `encode()` of a handle class gives exactly
  the octets of the wire, and `decodeFederateHandle` and its siblings of the RTI ambassador wrap octets
  without asking the RTI. The two transportation type handles are not special to this client, unlike in
  the Java client.
- **No encoding helper for handles** [S]: the C++ API has none (the standard's `encoding` headers neither).
  A federate that reads a MOM value of a handle type decodes an `HLAvariableArray` of `HLAbyte` and hands
  the octets to `decode...Handle`. `--mom` does that for `HLAfederateHandle` and for
  `HLAinteractionClassHandle` inside `HLAinteractionClassList`, and the RTI's values decode to the last
  octet [R].
- **Callbacks** [S][R]: with `HLA_EVOKED` they are queued and delivered inside `evokeCallback` or
  `evokeMultipleCallbacks`, and the callback response is sent after the federate ambassador returned; with
  `HLA_IMMEDIATE` a thread of the client delivers them. Both models pass every run of section 6. Evoke
  Callback and Evoke Multiple Callbacks are not sent to the RTI (12.13.3.2).
- **Callback failures** [S]: a callback request that cannot be parsed is answered with `callbackFailed`
  and the exception name `InvalidProtocolBufferException`, which is not an HLA name. Accept any string.
- **Exceptions in call responses** [S][R]: mapped by name to the classes of `RTI/Exception.h`; an unknown
  name becomes `RTIinternalError("Unexpected exception '<name>': <details>")`. `AttributeNotOwned`,
  `FederationExecutionAlreadyExists`, `FederatesCurrentlyJoined`, `FederationExecutionDoesNotExist` and
  `CouldNotCreateLogicalTimeFactory` were each provoked and arrived as that C++ class.
- **Logical time** [R]: times and intervals of both standard representations went through Enable Time
  Regulation, Time Advance Request, a timestamped Send Interaction and Query Logical Time, and came back in
  Time Regulation Enabled, Time Constrained Enabled, Time Advance Grant and Receive Interaction with the
  values sent. Send Interaction with a time returned a valid retraction handle.

## 4. Things a federate author meets (not the RTI's concern)

- **The log goes to the standard output** [R]: the console sink of the client's logger writes there, also
  the summary of its settings that it prints on every connect once `log.console.level` lets level `info`
  through. The
  harness duplicates its own standard output first and points descriptor 1 at the standard error.
- **`HLAvariableArray` of `HLAvariableArray`**: the constructor that takes a prototype element loses the
  overload resolution against the copy constructor when the prototype is itself a variable array. Cast
  the prototype to `const DataElement &`. This is the standard header, not a choice of the client.
- **`createFederationExecutionWithMIM` with the default time name ignores the MIM** [S]: when the time
  name is empty the client sends the request form without MIM.
- **Two RTI ambassadors in one process** [R] work, each with its own session: the pair scenario does it.

## 5. Building it

- The client's `CMakeLists.txt` asks for protobuf `3.21.0...<3.22.0` and returns silently, building
  nothing, when it is not found. Its generated protobuf sources (protoc 3.21.7) refuse other runtime
  versions at compile time, so a current protobuf cannot be used. `run.sh` builds 3.21.12 as a static
  library in the cache directory.
- protobuf 3.21.12 declares a CMake minimum that CMake 4 refuses: `-DCMAKE_POLICY_VERSION_MINIMUM=3.5`.
- The client's CMake presets want Ninja and, on macOS, build for x86_64 and arm64 at once, which needs a
  protobuf built the same way. The harness does not use the presets or the toolchain files: its own
  `CMakeLists.txt` adds the library's `src` directory and sets the few variables that directory expects
  from them. The library and the upstream chat sample also build with the upstream top-level
  `CMakeLists.txt` out of tree, with `-G "Unix Makefiles"`, the macOS toolchain file and
  `-DCMAKE_OSX_ARCHITECTURES=arm64`; with `-Werror`, as that toolchain file asks, Apple clang 21 gives no
  warning.

## 6. Runs behind the [R] items

All on 2026-12-01, macOS on arm64, Apple clang 21.0.0, CMake 4.5.1, server built from `48c640e`, loopback
TCP. `tools/with_server.sh` starts a fresh server for each run.

| Run | Result |
|---|---|
| `single`, also `--immediate` | `RESULT PASS ok=17` |
| `pair`, also `--immediate` | `RESULT PASS ok=27` |
| `single --time`, also `--logical-time HLAinteger64Time` | `RESULT PASS ok=26` |
| `pair --time`, also `--logical-time HLAinteger64Time` | `RESULT PASS ok=40` |
| `single --sync`, `pair --sync` | `RESULT PASS ok=20`, `ok=35` |
| `pair --ownership` | `RESULT PASS ok=43` |
| `single --mom`, `pair --mom` | `RESULT PASS ok=25`, `ok=35` |
| `single --time --sync --mom`, also `--immediate` | `RESULT PASS ok=37` |
| `pair --time --sync --ownership --mom`, also `--immediate` | `RESULT PASS ok=72` |
| `single --logical-time default` | `STEP createFederationExecution FAIL CouldNotCreateLogicalTimeFactory`, `RESULT FAIL ok=4 failed=2 skipped=11` |
| `single --strict` with `--protocol websocket`, `tls`, `websocketsecure` (server listening on that transport) | `STEP connect FAIL ConnectionFailed: ... Unimplemented transport type`, `RESULT FAIL ok=0 failed=1` |
| `single --trace --evoke-seconds 6` through the relay, connection cut after 3 s | resumed, `RESULT PASS ok=17` |
| `single --trace --settings FedPro.FED_INT_HEART=1 --evoke-seconds 4` | 3 heartbeats answered, `RESULT PASS ok=17` |
| `tools/with_chat.sh rust-first`, `tools/with_chat.sh cpp-first --immediate` | `RESULT PASS ok=14`, three `PEERCHECK OK` each |
| closed port | `STEP connect FAIL ConnectionFailed: ... Connection refused`, exit 1 |

The chat sample shipped with the client (`cpp/sample`, built unchanged):

- alone against the server, it stops at Create Federation Execution with the message of item 1 of
  section 1;
- two instances of it and the `chat` example of this repository in the federation execution `ChatRoom`,
  which the `chat` example had created: every participant saw the others join, the public lines reached
  all three, the private line (Send Directed Interaction) reached its addressee only, and the removals
  were seen. The sample's FOM module differs from the one of the `chat` example (it declares the
  directed interaction); the RTI accepted it at join.

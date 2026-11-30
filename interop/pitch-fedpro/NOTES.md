# Pitch FedProClient (Java): wire behaviour our server must handle

Subject: `Pitch-Technologies/FedProClient`, tag `v2.1.1`, commit `03e549a9e63db239be1828c58886d59791976bcf`,
Java client with the HLA 4 API (`java/session`, `java/client_common`, `java/client`).
Clause numbers refer to IEEE Std 1516.1-2025.

Each item says how it is known:

- **[S]** read in the client source at the pinned commit;
- **[O]** observed on the wire or in a run of this harness against the server role of `microrti-fedpro`
  (`crates/microrti-fedpro/examples/toy_rti.rs`, see README.md). Those runs prove the session and
  transport layers only: the toy is not an RTI;
- **[R]** observed in a run of this harness against the real `microrti` server (section 7).

The service-layer items of sections 1 and 3 were first written against the toy only. Since then the
harness passes against the real RTI on the four transports, which exercises them all: the two fixed
transportation type handles (both seen in callbacks, `--objects`), the ZIP form of the FOM module, the
empty RTI address and the time type name of the join result (both representations).

## 1. What breaks interoperability if the RTI does it differently

1. **Transportation type handles are hard-coded** [S][O]. The client knows exactly two handles:
   bytes `00 00 00 01` (HLAreliable) and `00 00 00 02` (HLAbestEffort). Every transportation type handle
   received from the RTI is compared with these two, in callbacks (Reflect Attribute Values, Receive
   Interaction, ...) and in service results (Get Transportation Type Handle, ...). Any other value: the
   callback is **not delivered** to the federate and the client answers `callbackFailed`. Seen with
   `00 00 00 00`: `CouldNotDecode: Unknown transport type`. The RTI must therefore give `HLAreliable` the
   wire handle `00000001` and `HLAbestEffort` `00000002` (4 bytes, big-endian). Transportation types added
   by a FOM module cannot be used through this client at all.
2. **Resume request without sequence number** [S][O]. `CTRL_RESUME_REQUEST` carries `0x80000000` (the
   invalid value) in the header field "sequence number" and does not consume a federate sequence number.
   Read literally, 12.13.4.6 a) 8) makes that a bad message. `ServerConfig::lenient_resume_sequence_number`
   (default `true`) accepts it; a resume through a cut TCP connection worked.
3. **Every RTI message of a running session is checked** [S]: session ID equal to the one of
   `CTRL_NEW_SESSION_STATUS`, and a valid sequence number (below 2^31), **also on
   `CTRL_HEARTBEAT_RESPONSE` and `CTRL_SESSION_TERMINATED`**. Otherwise the client treats it as a bad
   message and terminates the session (12.13.4.4). The RTI must number its control messages.
4. **FOM modules larger than 1024 bytes arrive as ZIP** [S][O] (12.13.3.3 a) 3): `compressedModule` with
   one entry named after the file, deflate, written as a stream: general purpose flags `0x0808`, so the
   sizes and the CRC in the local file header are zero and follow in a data descriptor. Read the archive
   through its central directory. Seen for `RestaurantFOMmodule-2025.xml`: 52428 bytes become 7731.
   Files of at most 1024 bytes arrive as `file { name, content }`, anything that is not a local file as
   `url` (also `file:` URLs that do not resolve on the federate side).
5. **The RTI address never reaches the RTI** [S][O]. `RtiConfiguration.rtiAddress` is consumed as the
   address of the Federate Protocol server. The RTI receives `ConnectWithConfigurationRequest` with the
   configuration name as given, an **empty** `rtiAddress`, and in `additionalSettings` only the settings
   without the prefix `FedPro.`, joined by line feeds. `connect` without configuration sends `ConnectRequest`.
6. **The join result selects the time type** [S][O]. `JoinResult.logicalTimeImplementationName` must be
   `HLAfloat64Time` or `HLAinteger64Time` (empty is taken as `HLAfloat64Time`). Any other name leaves the
   client without time factory: every later service with a time argument fails on the federate side.
7. **`CTRL_TERMINATE_SESSION` must be answered** [S]. `disconnect` waits for `CTRL_SESSION_TERMINATED`
   for `FED_TIMEOUT_HEART` (180 s by default) before it gives up (12.13.4.6 a) 6).
8. **HLA calls have no time limit of their own** [S][O]. A call whose `HLA_CALL_RESPONSE` never comes
   blocks the federate thread until the session is declared lost. With a server that accepts the session
   and then stays silent, `connect` was still blocked after 5 s (the harness then aborts, exit status 3).

## 2. Session layer (12.13.4)

### Session ID

- `CTRL_NEW_SESSION`: session ID 0, sequence number 0, last received `0x80000000`, payload: protocol
  version 1 [O]: `0000001c 00000000 0000000000000000 80000000 00000001 | 00000001`.
- The ID is taken from the **header** of `CTRL_NEW_SESSION_STATUS` [S]. In that one message neither the
  sequence number nor the last-received field is looked at. Reason other than 0: `connect` raises
  `ConnectionFailed`. The client also defines reason 3 ("bad message"), which is not in the standard: do
  not send it.
- The status must arrive within `connect.timeout` (5 s by default, the harness sets 10 s), otherwise the
  client closes the socket and `connect` raises `ConnectionFailed` [O].

### Sequence numbers

- One counter for everything the federate sends [O]: `CTRL_NEW_SESSION` is 0, then every HLA call
  request, callback response, `CTRL_HEARTBEAT` and `CTRL_TERMINATE_SESSION` takes the next value. **HLA
  messages are therefore not numbered consecutively**: heartbeats leave gaps. Only
  `CTRL_RESUME_REQUEST` is outside the numbering.
- Incoming numbers are not checked for order or gaps [S]: only "below 2^31".
- "Last received message number" counts `HLA_CALL_RESPONSE` and `HLA_CALLBACK_REQUEST` only (12.13.4.5).
  It is `0x80000000` until the first of them, also after `CTRL_NEW_SESSION_STATUS` [O]: first call
  `0000001c 00000001 <session> 80000000 00000014`.
- The field is written when a message is queued. A message resent after a resume carries its original,
  by then outdated, value: the RTI must not read a decreasing acknowledgement as an error [S].
- 31-bit wrap-around as in 12.13.4.5 [S] (not exercised).

### Heartbeat

- `CTRL_HEARTBEAT` is sent after `FED_INT_HEART` (60 s) without any message **sent** by the federate
  [S][O]. With the interval set to 1 s: one heartbeat per idle second, numbered 21, 22, 23 between call 20
  and call 24.
- Expected back: `CTRL_HEARTBEAT_RESPONSE` whose payload is the sequence number of the heartbeat
  (4 bytes). An unknown number only logs a warning [S].
- The client resets its `FED_TIMEOUT_HEART` timer (180 s) on `CTRL_HEARTBEAT_RESPONSE`,
  `HLA_CALL_RESPONSE`, `HLA_CALLBACK_REQUEST` and `CTRL_SESSION_TERMINATED` [S]. On expiry it closes the
  socket and starts to resume.
- The RTI never has to send a heartbeat; the client rejects `CTRL_HEARTBEAT` as a bad message [S].

### Resume (12.13.4.4)

- Triggered by a read error, end of stream or the heart timeout [S]; seen with a connection reset [O].
  The client reconnects on the same transport and address and retries until `FED_TIMEOUT_RECONNECT`
  (600 s). Then the federate gets `connectionLost`.
- `CTRL_RESUME_REQUEST` [S][O]: header with the session ID, sequence number `0x80000000`; payload two
  4-byte integers: last received RTI message, oldest available federate message. Seen: "oldest 1, last
  received 20".
- `CTRL_RESUME_STATUS`: only the message type and the payload are read [S] (status, last received
  federate message). Status other than 0, or an unknown status value: session lost, no further attempt.
- The client then resends its HLA messages after the acknowledged one, unchanged, and expects the RTI to
  do the same (12.13.4.4 b). If the acknowledged number is invalid it resends its whole history. Control
  messages are not kept in the history [S].
- History: 2000 messages (`messageQueue.size`) [S]. A federate that sends more than that without the RTI
  acknowledging cannot resume.
- Seen after the resume: the status carried RTI sequence number 21, the next call federate number 21 and
  its response RTI number 22. The client accepted the RTI numbering its `CTRL_RESUME_STATUS`.

### Termination and bad messages

- `disconnect`: `CTRL_TERMINATE_SESSION`, wait for `CTRL_SESSION_TERMINATED`, close [O]. Over WebSocket
  the close status is 1000.
- On a bad message from the RTI (wrong session ID, invalid sequence number, a message type only the
  federate may send, unknown type, packet size below 24) the client sends `CTRL_TERMINATE_SESSION`
  without waiting for the answer and closes [S]. It does not try to resume.

## 3. HLA service layer (12.13.3)

- **Handles** [S]: opaque byte strings, wrapped as received whatever their length; equality on all bytes.
  Our 4-byte and 8-byte handles work [O]. An empty `FederateHandle` is delivered to the federate as
  `null`. The only fixed values are the two transportation types (item 1 of section 1).
- **Logical time** [S][O]: `LogicalTime.data`, `LogicalTimeInterval.data` are the 8 bytes of the encoded
  value, big-endian (IEEE 754 double or 64-bit integer). Both representations ran, times 0 to 3.
- **Create with a time type** [O]: the name travels in `CreateFederationExecutionWithTimeRequest`; without
  it the plain `CreateFederationExecutionRequest` is sent and the RTI chooses.
- **Order type** [O]: the Java API values (1, 2) are converted to the protobuf values (`RECEIVE` 0,
  `TIMESTAMP` 1); a timestamped interaction arrived as `TIMESTAMP`/`TIMESTAMP`.
- **Strings** [S]: a null Java string is sent as an empty string.
- **Exceptions in call responses** [S][O]: `exceptionName` must be the simple name of a class of
  `hla.rti1516_2025.exceptions` (12.13.3.3 i). An unknown name becomes
  `RTIinternalError("Unexpected exception '<name>': <details>")`.
- **Callbacks** [S][O]: queued without limit and answered **after** the federate ambassador returned. In
  the evoked model that is when the federate evokes, possibly much later: the RTI must not wait for a
  callback response before it serves the next call (12.13.4.6 b) 6). Later callback requests are read
  meanwhile.
- **Callback failures** [S][O]: `callbackFailed.exceptionName` is the Java class name of whatever was
  thrown, **not** always an HLA name: `FedProRtiInternalError` (conversion failure, seen),
  `InvalidProtocolBufferException` (payload not parseable), or the cause of a `FederateInternalError`.
  Accept any string.
- **Never sent** [S]: Evoke Callback, Evoke Multiple Callbacks, Enable Callbacks, Disable Callbacks and
  the callback model are handled inside the client (12.13.3.2).
- **`asyncUpdates=true`** [S]: update and interaction calls return before the response and ignore an
  exception in it.
- **HLA Evolved adapter** (not used here) [S]: it puts `API.version=IEEE 1516-2010` in front of the
  additional settings of the connect call.

## 4. Transport layer (12.13.5)

- **Address** [S]: `host[:port]` in `RtiConfiguration.rtiAddress`, split at the **first** colon: an IPv6
  literal cannot be given. Alternatively the settings `FedPro.connect.hostname` and `FedPro.connect.port`.
  Default host `localhost`.
- **Protocol** [S]: setting `FedPro.connect.protocol` = `tcp` (default) | `tls` | `websocket` |
  `websocketsecure`. Default ports 15164, 15165, 80, 443.
- **Settings** [S]: comma or line separated `name=value` in `additionalSettings`, system properties
  `FedPro.<name>`, environment `FEDPRO_CLIENT_SETTINGS` / `FEDPRO_CLIENT_OVERRIDES` (`doc/Settings.md`).
- **TCP** [S]: `TCP_NODELAY`; one write per message.
- **TLS** [S][O]: `SSLContext "TLS"` of the JDK, so the client offers TLS 1.2 and 1.3 and does **not**
  insist on 1.3. `tls.mode=SERVER_AUTH` (default) validates the certificate against the JDK trust store,
  or a key store given by `keystore.path` / `keystore.password.path` / `keystore.type` (JKS). A
  self-signed certificate is refused: `ConnectionFailed: ... Failed to initiate TLS handshake` [O].
  `tls.mode=ENCRYPTED` accepts any certificate (12.13.5.1 a) [O]. No client certificate. SNI only with
  `tls.sniHostname`, or what the JDK adds for a host name.
- **WebSocket** [S][O]: library Java-WebSocket 1.6.0, RFC 6455, URL `ws://host:port` (path `/`), no
  subprotocol. Each Federate Protocol message is sent as one binary message. Incoming binary messages are
  joined into a byte stream, so any split is accepted; text messages are dropped silently.
- **WebSocket ping** [S]: the library keeps its connection check at the default of 60 s (read in its
  byte code): every 60 s it sends a **ping**, and closes the connection if the last pong is then older
  than 90 s. The client does not switch this off, although 12.13.5.2 d) advises against pings. The RTI
  must answer pings with pongs. An idle WebSocket session of 135 s survived against `microrti-fedpro`
  [O]; the frames themselves were not captured.
- **Secure WebSocket** [S][O]: `wss://`, same TLS settings.

## 5. Defects of the client met on the way

- After a callback that could not be delivered (item 1 of section 1), the thread that evoked it stays marked as "inside a
  callback": every later call from it raises `CallNotAllowedFromWithinCallback`. The harness reports the
  root cause in a `LOG` line and cleans up from another thread.
- The exception of a failed connect names only the last cause (`Socket closed`); the real one is in the
  log (`No response from server in 2000 milliseconds`).

## 6. Runs behind the [O] items

All on 2026-11-23, JDK 11.0.15, against `toy_rti` on loopback:

| Run | Result |
|---|---|
| `single --strict` over TCP | `RESULT PASS ok=21` |
| `pair --strict --time` over TCP | `RESULT PASS ok=43` |
| `pair --strict` over `websocket`, `tls` and `websocketsecure` (`FedPro.tls.mode=ENCRYPTED`) | `RESULT PASS ok=33` each |
| `single --strict --protocol tls` (default `SERVER_AUTH`, self-signed certificate) | `STEP connect FAIL ConnectionFailed`, as it must |
| `single --strict --sync --time --logical-time HLAinteger64Time --immediate` | `RESULT PASS ok=37` |
| `pair --strict --time --immediate` | `RESULT PASS ok=43` |
| `single --trace`, `FedPro.FED_INT_HEART=1` over WebSocket | 3 heartbeats, `RESULT PASS ok=21` |
| `single --trace` through `tools/flaky_proxy.py` (connection cut after 4 s) | resumed, `RESULT PASS ok=21` |
| `single`, WebSocket, 135 s idle | 2 heartbeats, `RESULT PASS ok=21` |
| `pair --strict`, toy started with `--reliable-handle 00000000` | `STEP B.reflectAttributeValues FAIL`, exit 1 |
| a server that accepts the session and then stays silent | `STEP connect FAIL TimeoutException`, exit 3 |
| a server that accepts TCP and sends nothing | `STEP connect FAIL ConnectionFailed`, exit 1 |
| closed port | `STEP connect FAIL ConnectionFailed: ... Connection refused`, exit 1 |

Against the unfinished `microrti` server build (binary SHA-256
`813dcc584a7189b6e3578c256b322d1cda782d03e877fc3866605951a9a13247`), `single` over `tcp`, `websocket`,
`tls` and `websocketsecure`: `STEP connect OK`, then
`STEP listFederationExecutions FAIL RTIinternalError: not implemented: List Federation Executions (4.7)`,
`CLEANUP disconnect OK`. Without `--strict`: `RESULT FAIL ok=3 failed=3 skipped=15` (connect,
evokeCallbacks and disconnect pass; list, create and join are not implemented).

## 7. Seen against the real RTI with the optional groups [R]

All on 2026-11-30, JDK 11.0.15, server built from `9836804`, on TCP, WebSocket, TLS and secure WebSocket
with both callback models (README, "Optional groups"). What these runs add to the sections above:

- **Conveyed regions never reach the RTI as handles** [S][R]. The client turns the `ConveyedRegionSet` of
  a Reflect Attribute Values or Receive Interaction callback (12.13.3.3) into local region objects. Get
  Range Bounds and Get Dimension Handle Set on such an object are answered by the client itself, without a
  call; Set Range Bounds and Delete Region raise `RegionNotCreatedByThisFederate` locally. The bounds are
  read as unsigned 32-bit integers. When the callback says `conveyedRegionsIsValid = false`, the federate
  gets `null` for the sent regions, not an empty set. The RTI sends, per region, every dimension of the
  region realization, also those the sender did not specify but for which the FOM gives a default range
  (9.1.2): the federate sees `BarQuantity = [0,1)` next to the `SodaFlavor` range it asked for.
- **MOM values are decoded by the client's encoders without loss** [R]: handles of every kind
  (`HLAfederateHandle`, `HLAobjectClassHandle`, `HLAattributeHandle`, `HLAinteractionClassHandle`,
  `HLAobjectInstanceHandle`, `HLAtransportationTypeHandle`) are variable arrays of bytes around the wire
  form of the handle; `HLAlogicalTime` and `HLAtimeInterval` are variable arrays of bytes around the 8
  bytes of the time, which `createHLAlogicalTime(rti)` turns into the time type of the federation
  execution; an undefined time (GALT of a federate without constraint, lookahead of a federate that is not
  regulating, next save time) is an empty array. Variable arrays of fixed records
  (`HLAobjectClassBasedCounts`, `HLAinteractionCounts`, `HLAinteractionSubList`,
  `HLAsyncPointFederateList`, `HLAargumentList`) decode to their last byte: the padding rules of the two
  implementations agree.
- **Exceptions the federate is meant to catch arrive under their HLA names** [R]: `SaveInProgress`,
  `RestoreInProgress`, `InvalidRangeBound`, `RegionInUseForUpdateOrSubscription`, `InvalidRegion`,
  `IllegalName`, `ObjectInstanceNameNotReserved`, `ObjectInstanceNameInUse`, `ObjectInstanceNotKnown`,
  `FederateOwnsAttributes`, `InteractionClassNotPublished`, `NameNotFound`,
  `ReportServiceInvocationsAreSubscribed` were each provoked and caught as that Java class.
- **Arrays of records in callbacks** [R]: `federationSaveStatusResponse` and
  `federationRestoreStatusResponse` arrive as Java arrays with one entry per joined federate; the
  failed-to-synchronize set of `federationSynchronized` arrives as an empty set, not `null`.
- **Resume with traffic** [R] (`--burst`, through `tools/flaky_proxy.py`): both sessions of the JVM were
  reset in the middle of a stream of calls and callbacks and resumed at once. The federate threads saw
  nothing: no exception, no `connectionLost`, no warning in the client log. In the one run where a message
  was in flight, the server logged `session resumed ... resent=1` for each session and the receiver still
  got every message exactly once and in order. The server ran with its default setting of
  `ServerConfig::lenient_resume_sequence_number` (item 2 of section 1).
- **`HLAFOMmoduleIndicator`** [R]: the client has no opinion (it is an `HLAinteger32BE` the federate
  encodes), but a federate has to know that `microrti` counts FOM modules from 0 (from 1 when these notes
  were taken; changed for interoperability). The standard says "order number" without giving the base.

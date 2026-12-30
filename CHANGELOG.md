# Changelog

All notable changes to MicroRTI are listed here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project follows
[Semantic Versioning](https://semver.org/spec/v2.0.0.html); see [`docs/RELEASING.md`](docs/RELEASING.md)
for what counts as a breaking change.

## [Unreleased]

## [0.8.4] - 2026-12-30

### Added

- The interoperability scenario of `interop/pitch-fedpro-cpp` also runs with MicroRTI for C++ (`microrti-cpp`,
  the project's C++ client): its option `--address-scheme` gives the RTI address and the additional settings
  in the form that client takes, `run-microrti-cpp.sh` builds the scenario against an installed package or a
  checkout, and `interop/ci.sh microrti-cpp <transport> <single|pair>` makes the runs of the third-party C++
  client (37 and 72 steps) on `tcp`, `ws`, `tls`, `wss`, `tls-auth`, `wss-auth` and `embedded`, the RTI inside
  the process. The scenario also builds with Visual Studio. The weekly `Interoperability` workflow runs the
  newest release of that client.

### Fixed

- Client library: no callback begins any more once `close` or `disconnect` has returned. Since 0.8.2 one could,
  in the rare circle that the notes of 0.8.3 describe as a known limit: a callback ends the connection of another
  ambassador, while a federate ambassador that an earlier connection of that one has left is being dropped and
  waits for the first callback. The call still does not wait for that drop, but it waits for the callback in
  progress. When none is in progress, it also drops the federate ambassador of the connection it ends;
  that one stayed until the next `close`, `disconnect` or Connect, or the end of the last clone.
- Client library: no deadlock any more when a callback evokes another RTI ambassador while a thread connects that
  one again after a loss, and the federate ambassador of the lost connection, which Connect waits for, is being
  dropped and closes the ambassador of that callback, or evokes its own. The Evoke, or the `close`, that would
  close the circle does not wait.
- Client library: Connect no longer fails with `RTIinternalError`, as in a circle, because of the drop of a
  federate ambassador that an older connection than the last one has left: it does not wait for that drop.
- Client library: `disconnect` ends the connection it was invoked on and no other. When another thread ended that
  one and connected again before the RTI had answered, the new connection was ended as well.
- Client library: a second `close` in a callback, while another thread is still ending the connection, is no longer
  taken to wait for the drop of a federate ambassador. A `close` in that drop could return before the callback in
  progress had, as if there were a circle.
- `microrti-cli` on Windows: a connection to the administration API is tried again when the system answers that it
  has no local port (error 10055), three times at most, as the client library has done since 0.8.3.
- The watchdog thread of the C++ interoperability scenario ends before the object it reads: a process slow to
  end could abort after a passing run.

### Known limits

- Client library, as in 0.8.3: a `close` or a `disable_callbacks` made in a callback can, rarely, return although
  the callback in progress of the other ambassador has not. It takes a callback of that one that disables the
  callbacks of the first, and whose `disable_callbacks` is just returning. In a test that does nothing else, it
  happened about once in 100 000 rounds. The documentation of `close` says so.
- Client library, not new either: the end of a connection and Connect wait for the destructors of the thread-local
  variables of the delivery thread. Such a destructor must not call another ambassador: the library does not see a
  circle that goes through it. The documentation of `close` says so.

## [0.8.3] - 2026-12-29

### Fixed

- Client library: `close` and `disconnect` no longer wait for an Evoke Callback or an Evoke Multiple Callbacks
  that another thread began at the same moment and that finds no connection. They lasted as long as its
  minimum time, and had no end when it had none, until another Connect: a federate with a thread that evokes
  in a loop met it now and then.
- Client library: `close` and `disconnect` no longer wait for the callback or the Evoke in progress of the next
  connection, when another thread connects again before they have returned.
- Client library: a callback that evokes another RTI ambassador, while that one connects again after a loss and
  waits for a callback which in turn waits for the first, no longer waits until the end of the minimum time of
  the Evoke, for ever when it has none.
- Client library, over the network on Windows: Connect, and the reconnection after a lost connection, try again
  when the system answers that it has no local port (error 10055), three times at most and within
  `FED_TIMEOUT_CONNECT`. Windows gives that error now and then with thousands of ports free, at the moment it
  starts again at the first port of its range.

### Known limit

- Client library, since 0.8.2: `close` and `disconnect` can return just before a callback begins, in one rare
  circle, which goes through the drop of the federate ambassador of an earlier connection while the ambassador is
  connected again and receives callbacks. The documentation of `close` says so.

## [0.8.2] - 2026-12-29

### Fixed

- Client library: callbacks in progress on several threads that close, disconnect or drop the RTI ambassador
  of each other, disable or evoke each other's callbacks no longer wait for each other for ever, nor panic on
  macOS. The call that would close the circle does not wait; what it asks for is done all the same. In that
  one place Connect, after a lost connection, fails with `RTIinternalError` instead of blocking.
- Client library: Connect after a lost connection no longer blocks when the federate ambassador of the lost
  connection uses its RTI ambassador while it is dropped.
- Client library: `close` on one thread no longer takes away the federate ambassador of a Connect that
  succeeds on another thread at the same moment, which left a connection whose callbacks reached nobody.
- Client library: with the EVOKED callback model, `close` and `disconnect` return after the federate
  ambassador is dropped also when the thread that evoked the last callback drops it, as documented.
- Client library: an RTI ambassador connected to an embedded RTI, and the embedded RTI itself, can be used and
  dropped by a thread that is ending, after its thread-local data is gone; they panicked there.
- Client library, over the network: an RTI ambassador kept in a thread-local variable can be used and dropped
  when its thread ends. The process aborted when the variable was older than the connection, and the federate
  stayed joined. This does not hold for the main thread on Windows, over the network as with an embedded RTI:
  the system has ended the other threads by the time the variables of that thread are dropped, and the process
  then stops on a panic or does not end. Close the ambassador (`close`) before `main` returns and, in a program
  built with a Rust older than 1.98, before any thread that keeps one ends. A service invoked inside an
  asynchronous task, which the documentation rules out, now blocks the thread of that task until the RTI
  answers; it panicked.
- Client library, over the network: Evoke Callback and Evoke Multiple Callbacks no longer wait a millisecond
  or two more than asked. Every invocation did, also with a minimum time of zero and after each callback
  delivered, which limited a federate of the EVOKED model to less than a thousand callbacks a second. A
  minimum time of zero now returns at once when nothing is there: a loop that relied on that wait to leave
  the processor alone has to give a minimum time. The pending callback indicator (10.57, 10.58) counts every
  callback the library has received.
- RTI: registering an object instance, transferring the ownership of its attributes, associating regions with
  it and deleting it, in receive or in timestamp order, no longer take a time proportional to the number of
  object instances of the federation execution, nor does each instance that a resign action deletes. With
  10,000 instances a registration took about 0.3 ms, with 40,000 about 2.5 ms; both now take a few
  microseconds. The order of the callbacks and the saved state are the same.
- RTI: the memory kept about a joined federate no longer grows with each object instance it updates or
  reflects once the instance is deleted, about 30 bytes for each federate and instance until now. The MOM
  attributes `HLAobjectInstancesUpdated` and `HLAobjectInstancesReflected` and the reports by class count the
  same as before. The format of the federation saves does not change: this version restores the saves of
  0.8.1, and 0.8.1 the saves of this version, in which a deleted instance takes about 10 bytes instead of 4.
- `microrti-encoding`: an `HLAvariableArray` or `HLAfixedArray` of the dynamic layer whose prototype holds an
  `HLAvariantRecord` without variants, or with fewer than an element that was given one in place, could be
  misplaced behind another field, and so could what follows it: wrong octets, or a value decoded wrong,
  without an error. The elements are now placed by all the variants that the prototype and the elements have
  together. Where nobody gave any, encoding and decoding are refused, but for an array that comes first or
  alone and has no elements: **give the prototype every variant of its datatype**. The typed layer and the
  codec driven by the FOM were not affected.
- `microrti-encoding`: `HLAvariableArray::of`, given `HLAfixedRecord` elements, takes its prototype from the
  first one. It took the default record, which has no fields: the array could be misplaced behind another
  field, and it decoded elements without fields.
- `microrti-encoding`: elements of a dynamic array that were changed in place into another datatype than one
  another are refused by the encoding, when their octet boundaries tell.

## [0.8.1] - 2026-12-24

### Fixed

- Client library: threads that evoke the callbacks of one RTI ambassador take turns. A thread that invoked
  Evoke Callback or Evoke Multiple Callbacks in a loop could keep every other thread that evoked the same
  ambassador, or disconnected it, waiting for as long as the loop lasted.
- The help of `microrti-cli` says that `ping --fedpro` does not verify the certificate of a `tls://` or
  `wss://` server without `--tls-trust-anchors`, that the `count` of a `dropped` record is a string, and that
  `federation watch` shows no record of the instances a resign action deletes.
- The errors about logical times of another implementation no longer name methods of the Rust client: the
  Python client shows them too.

## [0.8.0] - 2026-12-23

### Added

- The key `federate_host_names` of the RID file, and the option `--federate-host-names` of `microrti`, choose
  what the MOM attribute `HLAfederateHost` says of each federate: its address (`"addresses"`, the default, as
  before), the name of the computer of the RTI for the federates on it (`"local"`), or also the names that the
  DNS gives the other computers (`"dns"`). In the library: `HostNameSource`.

- The connections of the `tls` and `wss` listeners that have not sent their first message, TLS handshakes
  included, are bounded per address: 512 by default, set by the key `tls_handshakes_per_address` of the RID
  file, the option `--tls-handshakes-per-address` of `microrti` or
  `ServerConfig::tls_handshakes_per_address` of `microrti-fedpro`. Beyond it the new connection is served at
  once and the oldest of the same address is dropped, so that a peer that opens connections and stalls no
  longer piles them up, and makes no federate wait. An IPv6 network of 64 bits counts as one address.
  Federates behind one address translation or proxy share the number: raise it if more of them than that may
  connect at the same moment.

### Changed

- **Breaking:** some public structures have new public fields: `Rid` and `ServerSettings` of the library
  `microrti` (`federate_host_names` and `tls_handshakes_per_address`), `ServerConfig` of `microrti-fedpro`
  (`tls_handshakes_per_address`). Code that builds one by naming every field, without
  `..Default::default()`, or that takes one apart without `..`, no longer compiles. RID files and command
  lines keep their meaning.
- A ClientHello is held once in memory while the RTI reads it, no longer twice: about 64 KiB for a
  connection that stalls after 60 KB of it, instead of about 130 KiB.

### Fixed

- The listener of the administration API has the exclusive use of its port on Windows and macOS, as those of
  the Federate Protocol. A second server could serve its administration API on `127.0.0.1` with the port
  another one served on `0.0.0.0`, or the reverse, without an error, and receive part of its requests,
  tokens included; its start is now refused, as on Linux.

## [0.7.3] - 2026-12-23

### Fixed

- On Windows, a listener of the Federate Protocol has the exclusive use of its port. A second RTI could
  listen on `127.0.0.1` with the port another one served on `0.0.0.0`, or the reverse, without an error,
  and take part of its connections; it is now refused, as on Linux and macOS.
- A client of the administration API that is still sending its request when the server refuses it (no valid
  token, a method or an origin not allowed) receives the refusal. The connection was closed at once, and the
  client could see a broken connection instead, mostly on Windows.

### Changed

- The CI runs the whole test suite on Windows x86-64 too.

## [0.7.2] - 2026-12-22

### Added

- `microrti-client` joins a federation execution whose logical time implementation is the federate's own
  (IEEE 1516.1-2025, 4.1.5), as another RTI may create one: `RtiAmbassador::join_raw`, for a federate
  ambassador connected with `connect_raw`, accepts any implementation and returns a `RawJoinResult` that
  names it. Its logical times stay the bytes the federate encodes (12.13.3.3 f), carried as they are by
  `call_raw` and the raw callback messages; a typed time is sent without bytes there (see below), the
  typed time queries cannot decode the answer (`RTIinternalError`), and `time_kind` fails with
  `CouldNotCreateLogicalTimeFactory`. The four typed methods of Join refuse such a federation execution as
  before, and so does `join_raw` with a typed federate ambassador, which could not receive its times.
  Extensions of the library.
- `RtiAmbassador::callback_time_implementation_name`: the logical time implementation the times of a
  callback are in, the one of the membership current when the library took the callback from the link,
  kept after a resignation for the callbacks still queued; from within a callback, exactly the one of that
  callback, even when another thread joins meanwhile. A callback taken while a Join is in flight belongs to
  the outcome of that Join (waited for at most 5 seconds). A binding that decodes callbacks itself no
  longer has to wait for its own side of a Join.
- The interoperability scenario of `interop/pitch-fedpro` also runs with MicroRTI for Java
  (`org.microrti:microrti`, the project's Java client): its option `--address-scheme` gives the RTI address
  and the additional settings in the form that client takes, `run-microrti-java.sh` compiles the scenario
  against a jar given or fetched from Maven Central, and `interop/ci.sh microrti-java <transport>
  <single|pair>` makes the runs of the third-party Java client (99 and 247 steps), plus `tls-auth` and
  `wss-auth`, where the client checks the certificate of the server against a trust anchor. The weekly
  `Interoperability` workflow runs the newest release on five transports.

- `docs/CONFORMANCE.md`: what MicroRTI claims and the limits it declares, then, each with its clause, the
  question, the answer, the reason and a test, the choices made where IEEE 1516.1 and 1516.2 are silent
  or contradict themselves, the exceptions and states that cannot occur, the known deviations from the
  text and the inconsistencies of the standards noticed so far. A test of `microrti-examples` fails when
  the page cites a test that no longer exists. The README and `docs/COMPLIANCE.md` link to it.
- `microrti-encoding`: `MAX_EMPTY_ELEMENTS`, `ByteReader::empty_elements_left`,
  `ByteReader::count_element`, `ByteReader::rejoin` and `DecoderError::TooManyEmptyElements`, for
  decoders of their own that follow the bound below; `fom::DecodeBudget`,
  `FomCodec::decode_attribute_within`, `FomCodec::decode_parameter_within`, `FomCodec::decode_within` and
  `fom::Reason::TooLarge`. `ByteReader::read_count` accepts a count up to the octets left plus the
  elements without octets the decoding may still produce (65 536 at most): a `Decode` of one's own that
  reserves `with_capacity(count)` for elements of several octets may reserve up to 65 536 elements more than
  the input holds; reserve at most what the octets left can hold, as the decoders of the crate do.
- `microrti`: `RunningServer::set_federate_host_names` and `FederateHostNames`, where `HLAfederateHost`
  comes from (11, Table 19): the address of the peer (the default, unchanged), the name of this computer
  for a session from the loopback interface (`FederateHostNames::local`, no look-up), the same and the DNS
  for the other computers (`FederateHostNames::dns`, `DnsHostNames`: the reverse look-up of the address,
  kept only when the name leads back to it), or a source of the application (the trait `HostNames`);
  `local_host_name`. A source is asked before the engine lock is taken, on threads of its own (four at
  most), and only the session that starts the look-up of an address waits for it, one second at most;
  answers are kept ten minutes, for 4096 addresses. New dependency: `dns-lookup` (`gethostname`,
  `getnameinfo`, `getaddrinfo` without `unsafe` here), also for the feature `embedded` of
  `microrti-client`.

### Changed

- `microrti-client`: a logical time or a lookahead the federation execution cannot use (of the other
  standard representation) is no longer refused by the library with `InvalidLogicalTime` or
  `InvalidLookahead` before anything is sent: it is sent without bytes, which no implementation reads as a
  time, and the RTI raises one of these exceptions, or one that has precedence over it (1.6 of IEEE
  1516.1-2025), such as `SaveInProgress` during a save (8.8.5). The Java client already did so.
- `microrti-client`: when the federate joins again, the callbacks still waiting from its previous
  membership keep the logical time implementation of that membership: Join first takes the callbacks
  already waiting in the link (the documentation of `callback_time_implementation_name` gives the limits).
  They were decoded in the implementation of the new federation execution
  before.
- `microrti-client`: a Join result with the empty logical time implementation name, which the Federate
  Protocol does not allow, is read as `HLAfloat64Time`, the default of 4.5.1 d (the name the standard Java
  API gives it too), instead of being refused.

- `microrti-encoding`: an `HLAvariableArray` of elements that take no octets (`HLAtoken`, empty records or
  fixed arrays) decodes on its count alone, as IEEE 1516.2 4.14.10.5 allows, instead of only while as many
  octets followed it. One decoding produces at most 65 536 such elements (`MAX_EMPTY_ELEMENTS`), those of
  nested arrays and of the alternatives of extendable variant records together, and in the codec driven by
  the FOM the fields of records that take no octets as well: more is `TooManyEmptyElements`, and a count
  larger than the octets left plus what remains of that bound is still `CountExceedsInput`, before
  anything is allocated; so is, in the typed and dynamic layers, a count above the octets left whose
  elements run out of them. A fixed array of the codec driven by the FOM was bounded alone; the bound is now
  shared with the arrays around it.
- MOM `HLAfederateHost` (11, Table 19) of a federate of an embedded RTI (`microrti-client`, feature
  `embedded`) is the host name of its computer instead of an empty string: the federate is in the
  process. The server keeps the address of the peer unless the application opts in (above).
- `microrti-client`, Connect over `tls://` and `wss://` (4.2): `TLS_SERVER_NAME=` with an empty value, and
  any unusable `TLS_*` line once trust anchors are in effect (set in code, or from a usable
  `TLS_TRUST_ANCHORS` line), no longer fail Connect. They cannot turn the validation of the RTI
  certificate off: they are reported in the `ConfigurationResult` and the connection is made, as 4.2
  asks. Without trust anchors in effect, a line that may be the trust anchors written wrong still fails
  Connect with `ConnectionFailed`, decided on the key and the text of the line: a `TLS_*` key that cannot
  be used, a line without `=` that starts with `TLS_`, and now also any line whose text names trust
  anchors, behind another key too (the letters of its key, or of a part of its value between `.`, `/` and
  `\`, all marks set aside and fullwidth letters read as the letters they show, contain `TLSTRUST` or
  `TRUSTANCHOR`: `export TLS_TRUST_ANCHORS=...`, `FED_INT_HEART=5;TLS_TRUST_ANCHORS=...`,
  `TRUST_ANCHORS=...`). A server name with a blank, `=`, `;` or `,` cannot be used; a usable one is not
  read for trust anchors (`TLS_SERVER_NAME=trust-anchor.example.com` connects). Without trust anchors in
  effect, a line that names them for another reason is refused as well (`description=under the TLS trust
  policy`); other spellings pass, like any line the link does not know: letters of another script that
  look alike, words of other tools (`CA_FILE`, `SSL_CA_FILE`), `ANCHORS`, letters swapped.
- `microrti-encoding`, codec driven by the FOM: FOM modules, which federates supply, decide the shapes and
  the names of a decoded value, and every field, alternative and enumerator holds a copy of its name, so
  that a short input could make a large value (4 octets announcing 32 768 empty records with a field name
  of 4 096 octets: 134 MB). Every part of a value (elements, fields and their names, enumerators,
  alternatives, texts, octets) is now counted at its size in memory before it is allocated: one value
  takes at most 4 MiB plus 512 octets per octet of input (`fom::DecodeBudget`, `fom::MAX_VALUE_OCTETS`,
  `fom::MAX_VALUE_OCTETS_PER_OCTET`); past it the decoding fails with the new `Reason::TooLarge`. The
  attributes or parameters of one call of `FomCodec::decode_attributes` / `decode_parameters` share one
  budget, and `FomCodec::decode_attribute_within` / `decode_parameter_within` (new) decode within a budget
  the caller shares among values. An array is reserved at its count once that count fits the budget, a
  text at its length, and numbers of more than 64 bits are counted: what a decoding allocates for its
  value is what its budget counts, which `tests/allocation.rs` checks octet for octet.
- `microrti`, administration API: the decoded values of one response share one budget of 4 MiB of
  memory: those of an object, those of every object of `GET /v1/server/dump`, those of one record of
  traffic or of a trace. Each value was decoded within its own bound, so that 320 attributes of 4 octets
  made a response of 306 MB, and a dump of 40 objects of 4 such attributes 128 MB; the values past the
  budget are now not decoded, say so in `error` and keep `raw` (`docs/ADMIN-API.md`, "Values").
- `microrti`, administration API: a trace stream whose reader falls behind or stops reading held up to
  1024 rendered records in the server, whatever their size (994 MB in a test of the third review). The
  live feed of the traces no longer keeps records alive: a stream reads what the trace keeps for `since`
  (1024 records, 64 MiB), and the records the trace has let go are lost to it and told as `Dropped`, in one
  message for those that follow each other.
- `microrti-core`: a byte order mark at the start of an additional settings text is no part of the first
  key (`settings::entries`), on both sides of Connect.
- Delete Region (9.4) no longer refuses a region that only update region associations waiting for
  ownership use: such an association has no effect (9.1.3.2 a), so the region is not in use. It loses the
  region; when the federate acquires the attribute, its other regions take effect, or the default region.

### Fixed

- The TLS key exchange no longer depends on the version of rustls the crates are built with (`cargo
  install` without `--locked`, a project that depends on the crates). Built with rustls 0.23.49, the `tls`
  and `wss` listeners and the `https` listener of the administration API took P-384 whenever the client
  listed it: a client that sent an X25519 key share, as OpenSSL, LibreSSL, the JDK and browsers do, got a
  HelloRetryRequest, one more round trip. From rustls 0.23.48, the federates of `microrti-fedpro` and
  `microrti-client`, the reader of FOM modules named by URL and `microrti-cli` offered P-384 first. The
  listeners now take the first group the client lists among X25519, P-256 and P-384, as rustls did up to
  0.23.48 (the `Cargo.lock` of 0.7.0 and 0.7.1), and the clients list X25519, P-256 and P-384 in that order
  with an X25519 key share, whatever the rustls. P-256 and P-384 alone are still accepted. The preference
  of rustls 0.23.49 for P-384 is refused on purpose: it costs the usual clients a round trip and a slower
  key exchange, against their own order, and P-384, like X25519, gives no protection against a quantum
  computer (only a post-quantum group would, which *ring* does not have); a client that puts P-384 first
  still gets it. To choose, a listener reads the ClientHello before rustls handles the connection with
  every byte read: what comes with the ClientHello is answered at once, and errors, alerts and reports
  are those of a plain handshake. Warning alerts before the ClientHello go to rustls at once; rustls then
  lets four more pass in the handshake (four in all before). While it reads the ClientHello, a listener
  holds it twice (see the known limit in `docs/ARCHITECTURE.md`, section 6). The crates now need rustls
  0.23.28 or later (the groups a client lists).
- `serde_json` 1.0.157 in `Cargo.lock` (RUSTSEC-2026-0649, RUSTSEC-2026-0650 and RUSTSEC-2026-0659 for
  1.0.154).

## [0.7.1] - 2026-12-21

### Added

- `microrti-client`, for bindings to other languages that encode the Federate Protocol messages
  themselves (extensions of the library, not services of the standard):
  - `RtiAmbassador::call_raw` exchanges a `CallRequest` the binding has encoded and returns the
    `CallResponse` as it came, an exception of the RTI included, with the handling of the connection of
    the typed methods (no connection, call timeout, a lost link that ends the connection and is reported
    once). It refuses Connect, Disconnect, Join and Resign Federation Execution, which have methods of
    their own.
  - `RtiAmbassador::connect_raw` and the trait `RawFederateAmbassador`: a federate ambassador that
    receives each `CallbackRequest` as the RTI sent it, not decoded (a logical time stays its bytes). The
    ambassador still follows save, restore, resignation and the end of the connection from the
    alternative of each message.
  - `Callback::encode` no longer needs the feature `test-util`: a binding hands callbacks over as
    `CallbackRequest` messages without a feature meant for tests.
  - `RtiAmbassador::is_joined` and `RtiAmbassador::is_within_callback`: whether the federate is joined to a
    federation execution, whether the calling thread is executing a callback of the ambassador (the six
    services of 12.8 are refused there).
  - `unregister_connector`, `Connectors::unregister`, `EmbeddedRti::unregister` and
    `EmbeddedRti::registered_schemes`: an address scheme registered for a connector can be removed, and
    with it the registration that kept an embedded RTI alive; an embedded RTI removes a scheme only while
    it still leads to it.
  - `LinkFactory::open_selected` (a provided method) and `Connectors::open_selected`, now public: a
    connector that delegates to a set of connectors tells that the scheme of the RTI address chose the
    link, and the result of Connect says the address was used (4.2).

### Changed

- `microrti --help` and `microrti -h` end with the environment variables the server reads:
  `MICRORTI_CONFIG`, `MICRORTI_TOKEN_DIRECTORY` (the directory of the admin token it generates) and
  `RUST_LOG`.

### Fixed

- `microrti-client`: an Evoke Callback or Evoke Multiple Callbacks waiting on an ambassador without a
  connection held back a Connect invoked on another thread until the Evoke ended (for ever with a wait
  without end): the Connect needs what the waiting thread holds to install its federate ambassador. A
  Connect now ends that wait, and an Evoke invoked while a Connect is in progress waits for it, no longer
  than its minimum time, then serves the new connection. Without a Connect, an Evoke without a
  connection still waits its time (10.57).
- `microrti-client`: replacing a process-wide connector (`register_connector`,
  `register_default_connector`, `EmbeddedRti::register`) released the one it replaced under the lock of
  the process-wide set; it is now released after, as `unregister_connector` does.
- A federate that resumed its session on a new connection before the RTI saw the previous one close left no
  `session_inactive` event, only `session_resumed`: the event log missed that the connection had been lost.
  The session layer now reports the session inactive, on the previous connection, before the resume
  (`InactiveCause::Replaced` in `microrti-fedpro`).
- The event log of the administration API took two federation executions whose names begin with the same
  kibibyte for one: the names were cut at 1 KiB, and the filter `federation` compared what was left. A name of
  a federation execution or of a federate that is cut now goes on after the `…` with `#` and 32 hexadecimal
  digits of the SHA-256 of the whole name, in the events and the lost federates; a shorter name that already
  ends that way gets a fingerprint as well, so that no name is shown as another one. The filter finds the
  events of a federation execution by its whole name, and those that show the name it is given: a text that
  is the whole name of one federation execution and the name shown for another (one was named after the
  other) finds both. The administration page tells them apart when the browser computes SHA-256 (a page over
  HTTPS, or on the host of the server), by the start of their names otherwise.
- `microrti-fom`, `microrti-fedpro`, `microrti` and `microrti-cli` compiled with a deprecation warning
  against rustls 0.23.48 or later, which deprecates the constructor of its *ring* provider (*ring* has no
  post-quantum key exchange): seen with `cargo install` without `--locked`, with dependencies by path and
  after a `cargo update` of the repository (Cargo silences the warnings of a dependency from crates.io). The
  crates keep the *ring* provider, with the key exchange groups and the preferences of the rustls that is
  built: with the `Cargo.lock` of this release, X25519 in one round trip, as in 0.7.0; from rustls 0.23.48,
  P-384 first, and a TLS client that offers X25519 first gets a HelloRetryRequest, one more round trip.
- On Windows, `FomUrlPolicy` of `microrti-fom` wrote its directory with the prefix `\\?\` that resolving a
  path gives there (in the log of the server, `check-config` and `FomUrlPolicy::directory_path`); it is now
  shown as it is written, `C:\foms`, and an absolute `file:` URL that names it that way is accepted on its
  text as well. New dependency of the feature `url-reader`: `dunce`.

## [0.7.0] - 2026-12-11

### Changed

- **Breaking:** every request to the administration API needs a token, except `GET /healthz`. Until now a
  server on a loopback address whose settings gave no token took anybody on its host for an administrator.
  Such a server now generates an admin token at each start and leaves it in a file that only its user can
  read, removed when it stops: `~/.microrti/tokens/admin-127.0.0.1-15170.token`, with the name of the host
  before `.token` on Linux (`%LOCALAPPDATA%\microrti\tokens` on Windows; `MICRORTI_TOKEN_DIRECTORY` names
  another directory). Its path is in the log; a server that cannot write it does not start, a system
  service or a container without a home directory for one. A script that called the API without a token
  sends the content of that file as a bearer token in the header `Authorization`, or the server is given a
  token (`--admin-token-file`). Update `microrti-cli` along with the server: the one of 0.6, without
  `--token-file` or `MICRORTI_TOKEN`, is refused (401, exit status 4). In the library:
  `AdminToken::generate`, `AdminToken::secret` (now public), `RunningServer::admin_token_file`,
  `AdminSettings::generates_token`, `TokenOrigin::Generated`.
- **Breaking:** an administration API on a loopback address answers only requests that ask for an IP address,
  `localhost` or the host of one of `allowed_origins`, and refuses the others with the new error
  `403 host_not_allowed`: a web page whose name is made to lead to this host (DNS rebinding) does not reach
  it. A reverse proxy that passes another `Host` on needs its origin in `allowed_origins`.
- **Breaking:** `PUT …/trace` only takes a `file.directory` that is `trace_directory` or inside it, symbolic
  links resolved; another one is `400 invalid_parameter`.
- The settings of the administration API that a program gives `RtiServer::start` are checked as those of a
  RID are. An address that other hosts reach, without a token, was served open to all; it is now refused.
- `microrti-cli` finds by itself the token that a server on its host generated, when neither `--token-file`
  nor `MICRORTI_TOKEN` gives one, and sends it to that server only. On Unix it takes that token only from a
  regular file of its user, without rights for anybody else, in a directory where nobody else may write; the
  hint of a 401 says where it looked and why it took none.
- `microrti-cli` reaches `localhost` and the loopback addresses without the proxy that the environment names
  (`HTTP_PROXY`, `ALL_PROXY`), which read the token of a server on the same host.
- The text of `microrti-cli`, and of the tools of `microrti-examples`, shows the control characters and the
  Unicode characters that change the direction of writing as `\u001b`, `\n`: the name of a federate could
  command the terminal of whoever listed it. The output of `--json` is unchanged; an XML document sent to a
  file or a pipe is now the one of the server, octet for octet.
- `microrti-cli events` has a column HOST, and `events --follow` ends its lines with the host: where a refused
  request or an administration action comes from.
- **Breaking:** in the library of `microrti-cli`, `ClientOptions::token` is a `Token` (given by its user, found
  on this host, or none) and no longer an `Option<String>`.
- The rate limit of the administration API counts the requests without a token apart from those with one, so
  that a web page open on the host of the server does not use up the requests of its operator.
- Every line of the log of `microrti` is printable text on one line: the control characters of what federates
  choose (their names, those of federation executions) are shown as escape sequences (`\u{1b}`, `\n`). They
  went raw to the terminal, where they could command it or forge log lines.

### Added

- The event `access_refused`: the requests the administration API refuses (no valid token, too low a role, an
  origin or a host that is not allowed), with the address of the client, at once then grouped every minute.
  There are at most 21 of them a minute, and they take a tenth of the events kept in memory at most.
- Every `admin_action` event carries in `host` the address it comes from.
- **The administration page**: the administration API serves a page for a browser at the root of its
  listener, `http://127.0.0.1:15170/`; `page = false` in `[admin]` does without it
  ([`docs/ADMIN-API.md`](docs/ADMIN-API.md), 2.4). It says who holds a federation back and since when, which
  federates are slow or lost, what they send, and traces their calls; it runs every action of the API, after
  a confirmation. It loads nothing from anywhere else, and its files need no token. `microrti-cli page` opens it, signed in;
  `--print` writes its address. The page signs in with a ticket, good once and for a minute
  (`POST /v1/page/ticket`), that it exchanges for a token of its own, with the role of whoever asked for the
  ticket, for 12 hours at most (`POST /v1/page/token`): no other token is in an address. A ticket presented
  again, by another user of the host who read it on the command line of the browser or by the browser that
  comes after, withdraws the token it gave, closes its streams and is an `access_refused` event of the reason
  `ticket_reused`. `GET /v1/caller` tells the role of a token.
- `GET /v1/overview`: the server and its federation executions in one answer, with the logical time, the load
  and what holds back each federate, the synchronization points not reached, and the save or the restore in
  progress.
- `GET /v1/federations/{f}/time` says which federates hold an advance back (`held_by`: those that GALT comes
  from, 8.1.6) and since when a federate is granted or advancing (`state_since`); a save or a restore in
  progress, since when, and the federates it waits for (`since`, `unfinished`).
- Trace rules: federates traced from the moment they join, Join Federation Execution included, by federation
  execution, name or type (`/v1/trace-rules`, `microrti-cli trace-rules list`, `add` and `remove`, which
  streams by default). A federate that fails as it starts, or is started again, can be traced. The federates
  of a rule share its files (`trace-rule-<id>-<start>-<n>.jsonl`).
- The events `sync_point_registered` and `sync_point_synchronized` (4.14, 4.18). The events of a session name
  the federation execution and the federate joined on it.
- `TrafficRecord` has the names of the object instance and of the federate.
- Beside its `hint`, an error, an event or a raised exception of the API has the `command` of `microrti-cli`
  that helps, which the tool prints. More exceptions of HLA 4 have a hint.
- The pages of the administration API's own origin may call it without being in `allowed_origins`.
- A warning in the log, and a comment in `microrti check-config`, for an administration API over plain HTTP
  on an address other hosts reach: its tokens travel in clear (`AdminListen::sends_tokens_in_clear`).
- `microrti-engine`: `Rti::save_error` tells why the RTI could not write a federation save;
  `Rti::inspect_save_and_restore` and `Rti::object_name_of`; the views of the inspection have `held_by`
  (`TimeRow`) and `unfinished` (a save, a restore).
- In the libraries: `AdminSettings::page` and `RidAdmin::page` of `microrti`, `AdminClient::page_url` and
  `Failure::command` of `microrti-cli`.
- Actions say what they are for: `federate_name` in the body of `POST …/federates/{h}/resign` and
  `PUT …/federates/{h}/trace`, `created_at` in the query of `DELETE /v1/federations/{f}`. When another
  federate or federation execution has its handle or its name by now, nothing is done (`409 conflict`): a page
  that showed one could act on the next. `microrti-cli` sends the name with `--by-name`.
- `DELETE /v1/page/token` signs a page out. `GET …/traffic/stream?values=false` streams the traffic without
  the values, for a view that does not show them.
- The event `trace_limit_reached`: a trace rule has all the files it keeps, or no more traces can be written
  at once.

### Fixed

- The events `save_completed`, `save_failed` and `restore_completed` of the administration API were documented
  but never recorded, nor was `restore_failed` for a restore that had begun. The log has a line for each too.
- After a federation restore that gave federates other handles or names (4.30), the administration API still
  knew their sessions by the former ones: `/federates` and `/sessions` did not agree, and the trace, the
  exceptions and the performance of these federates could not be reached. A trace and its streams now go on
  under the new handle. The last values of the attributes, which a restore undoes, are forgotten: one could
  be shown for another object instance of the same handle.
- The files of the trace of a federate stayed open after it left, until the server stopped.
- Four hints of the administration API were for exceptions that HLA 4 does not have, and never came.
- Setting the trace of a federate again with the configuration the API returned emptied its trace file. A
  trace file or an event file that exists is never written over any more: the next number is taken.
- The trace of each federate written to files cost a thread. One thread now writes every trace, and at most 64
  traces go to files at once (`409 conflict` beyond). The files of a federate have the number of its
  membership in their name: the rotation of one trace deleted the files of another whose federation had a
  name that looked the same in a file name ("A B", "A_B").
- After a quiet moment the server had no thread left for the calls of the federates, and when the system then
  refused one, the session of the call was lost (a panic of the runtime). One thread now stays for them.
- The texts that federates choose had no limit in what the server keeps: ten thousand events with a name of
  two megabytes filled its memory. The texts of events, of lost federates and of raised exceptions are cut at
  1 KiB, the fields of a line of the log at 1 KiB, the `debug` of a trace record at 4 KiB. The engine still
  takes names of any length.
- Destroying a federation execution from the API could forget the books of one created again under its name
  meanwhile.

## [0.6.0] - 2026-12-10

### Added

- `microrti-engine` has a read-only view of its state for the administration interface of a host
  (`microrti_engine::inspect`, `Rti::inspect_*`, `Rti::inspect_all`, `Rti::federate_of`): federation
  executions with their FOM modules, switches, federates, save and restore; the temporal state of every
  federate; synchronization points; objects with the ownership of their attributes; the MOM counters,
  declarations, regions and known objects of each federate. Every view is a sorted, serializable copy.
- `Rti::admin_resign` resigns a federate on behalf of an administrator (Resign Federation Execution,
  4.12, as the MOM interaction `HLAresignFederationExecution` does) and `Rti::admin_destroy` destroys a
  federation execution (4.6), optionally after resigning its joined federates with a given resign action.
- The `HLAauthorizer` takes passwords of their own for some federation executions
  (`AuthorizationConfig::federation_passwords`): Create, Destroy and Join Federation Execution for such a
  federation execution need its password; Connect accepts the global password and every federation
  password. `Rti::inspect_authorization` tells which federation executions have one, without the passwords.
- The server has an HTTP administration API ([`docs/ADMIN-API.md`](docs/ADMIN-API.md)), off unless the RID
  has an `[admin]` table with `listen` (or `--admin-listen`): JSON over HTTP or HTTPS (the certificate of
  the `tls` and `wss` listeners), a reader token and an admin token (`--admin-token-file`,
  `--admin-reader-token-file`; without a token the listener must be on a loopback address), browser
  origins, 50 requests per second per address, an OpenAPI document of every operation
  (`GET /v1/openapi.json`). It shows the server, its effective settings with the source of each, its host,
  its event log (in memory and in JSON-lines files with rotation, followed live as Server-Sent Events or
  JSON lines), the sessions with their counters, every federation execution with its FOM, time,
  synchronization points, objects with the last value of each attribute decoded with the FOM, federates
  with their declarations, regions, performance over 1, 10 and 60 seconds and last exceptions; it traces
  the calls and callbacks of a federate and streams the traffic of a federation execution, decoded; it
  diagnoses joins; and it changes the log filter, closes a session, resigns a federate, destroys a
  federation execution and stops the server. It is not a federate and never slows a federation down:
  reads copy under the engine lock and serialize after it, every stream has a bounded feed that drops
  and counts what a slow reader misses. `RtiServer` serves it too; `RunningServer::admin_endpoint`,
  `set_log_control` and `on_stop_request` tie it to the program that embeds the server.
- The RID takes `name` (the name the API shows) and `[authorization.federation_passwords]` (a password of
  their own for some federation executions, in the RID, a file or an environment variable).
- The administration API has a schema of record, in protobuf: the new crate `microrti-admin-proto`
  (package `microrti.admin.v1`, `proto/microrti/admin/v1/*.proto`), with its prost types and pbjson serde
  implementations, shared by the server and `microrti-cli`. Every JSON document of the API, request bodies
  included, is ProtoJSON of one of its messages: the field names of the schema, every field without
  presence written, a field with presence absent rather than `null`, integers of 64 bits (handles of object
  instances and regions, logical times, counters, sequence numbers, the revision) as strings of decimal
  digits, so that any reader, JavaScript included, reads them exactly. Logical times are `LogicalTime`
  messages, decoded attribute and parameter values `HlaValue` messages, whose integers take the width of
  their FOM data type (`int32`/`uint32` numbers up to 32 bits, `int64`/`uint64` strings above), event
  details one message per kind.
  The OpenAPI document is generated from the schema, comments included; `microrti-cli describe` prints the
  `.proto` files, and `--json` prints the ProtoJSON of the API unchanged.
  Known issue: pbjson 0.9 writes a floating-point value that is not finite as `null` rather than `"NaN"`
  or `"Infinity"` ([influxdata/pbjson#106](https://github.com/influxdata/pbjson/issues/106), fix proposed
  in [#165](https://github.com/influxdata/pbjson/pull/165)).
- `microrti-encoding`: `FomCodec::resolved`, `resolved_attribute` and `resolved_parameter` give a data type
  as the codec resolved it (`ResolvedType`, `Shape`): the size and sign of its integers, the element of an
  array, the fields of a record, the alternative a discriminant selects. A decoded `Value` does not keep
  the width of its integers; walking it along with its data type gives it back.
- `microrti-fedpro` gives statistics of every session (`ServerHandle::session_infos`, `take_peaks`), ends
  a session for the operator (`ServerHandle::terminate`), reports the events of the session layer
  (`subscribe_events`) and lets the server name sessions in its log (`ServerConfig::session_labels`).

### Changed

- **Security: the WebSocket listeners refuse web pages of other origins.** The `ws` and `wss` listeners
  did not look at the `Origin` header of the handshake, so that any web page the user opened (at least
  towards an RTI on the same machine) could connect through the browser and, with authorization off (the
  default), create and join federation executions, read and send data, and have the RTI read FOM URLs. A
  handshake whose `Origin` is not in the new setting `websocket_allowed_origins` (RID, or
  `--websocket-allowed-origin`) is now refused with `403 Forbidden`; one without `Origin`, from a
  federate that is not a browser, is accepted as before. The list is empty by default: a federate running
  in a browser page needs its origin listed. `microrti-fedpro`: `ListenerConfig::allowed_origins` (a new
  field) and `with_allowed_origins`, and the session event `SessionEventKind::OriginRefused`; the event
  log of the server has the kind `origin_refused`.
- The log of the server, its event log and its administration API name a session by a public id (16
  hexadecimal digits derived from the session identifier with a key of the process), never by the session
  identifier of the Federate Protocol, which is enough to resume a session. `StatusSnapshot::session_ids`
  holds these public ids.
- `microrti-cli` is now a client of the administration API of the server, for people and for agents:
  `--rti` is the URL of the API (`http://127.0.0.1:15170` by default, `MICRORTI_RTI`), `--token-file`,
  `--json` (the data of the API unchanged), exit statuses 0 to 6, streams bounded by `--seconds` and
  `--count`, no prompt (`--yes` for actions), `describe` (every command and the OpenAPI document as JSON)
  and `api` (any operation). Commands: `server`, `health`, `events`, `sessions`, `federations`,
  `federation`, `federates`, `federate`, `ping`. It never joins a federation execution; `ping --fedpro`
  opens a Federate Protocol session without joining.
- The modules `model` and `observer` moved from the library of `microrti-cli` to `microrti-examples`, the
  only crate that uses them (`microrti_examples::model` and `observer` stay where they were).

### Removed

- `microrti-cli send`, and `monitor`, `list` and `members`, which joined federation executions as a
  federate: `federation watch`, `federations list` and `federates list` read the same through the
  administration API.

### Fixed

- The example federates `restaurant` (waiter and guest) and `chat` dropped Federate Resigned (4.13): once
  the RTI had resigned them (MOM interaction `HLAresignFederationExecution`, or the administrator), they
  went on until a call failed with `FederateNotExecutionMember`. They now end at the notice, say that the
  RTI resigned them and why, and disconnect (4.3). In the library of `microrti-cli`,
  `Session::next_callback` returns the notice as the error `ResignedByRti`, and `Session::end`
  disconnects after it; a call that met the resignation before the notice was taken ends with the notice
  too.

## [0.5.1] - 2026-12-03

### Changed

- The operator tool `microrti-cli` has a crate of its own, `microrti-cli`, published on crates.io:
  `cargo install microrti-cli` installs it on any platform Rust supports (it was a binary of
  `microrti-examples`, found only in the Linux archives of the releases or built from a clone). The crate
  also holds the library the tool is made of (`session`, `model`, `observer`), which `microrti-examples`
  re-exports, so `microrti_examples::session` and the like still work. In a clone, the tool runs with
  `cargo run -p microrti-cli -- <command>` instead of `cargo run -p microrti-examples --bin microrti-cli`.
- `microrti-examples` (`chat`, `restaurant`, the examples `minimal_federate` and `interop_scenario`) is
  published on crates.io too: `cargo install microrti-examples` installs `chat` and `restaurant`.
- The binary releases are built by cargo-dist: `microrti` and `microrti-cli` for macOS (ARM and Intel),
  Windows (x86-64 and ARM) and Linux (x86-64 and ARM64, against glibc and statically against musl), one
  archive per binary and target, with a shell and a PowerShell installer for each binary. The Linux
  archives no longer hold both binaries: `microrti-<target>.tar.gz` and `microrti-cli-<target>.tar.gz`.

### Added

- `microrti-cli` tells a person at a terminal when a newer release of MicroRTI exists, with the command
  that updates it. It asks GitHub at most once a day, on a thread of its own, and waits for the answer at
  most one second at the end of a command. It never asks with `--json`, when its standard output or
  standard error is not a terminal (scripts, other programs), when `CI` is set, or when
  `MICRORTI_NO_UPDATE_CHECK` is set (to anything but an empty string or `0`).

### Fixed

- Stabilized two Federate Protocol shutdown tests by waiting for the pending response to be dropped
  and keeping the client's reconnection port reserved until the test ends.
- Updated the locked `pin-project-lite` dependency to 0.2.19 after crates.io yanked 0.2.18.

## [0.5.0] - 2026-12-02

### Added

- `microrti-client`: every enumeration of the API (`CallbackModel`, `ResignAction`, `OrderType`,
  `ServiceGroup`, `AdditionalSettingsResultCode`, `SynchronizationPointFailureReason`,
  `SaveFailureReason`, `RestoreFailureReason`, `SaveStatus`, `RestoreStatus`) has a public
  `const fn to_i32` and implements `TryFrom<i32>`: the number of the value in `datatypes.proto`
  (Annex D), for bindings to other languages. Another number is refused with the exception the standard
  has for such an argument (`UnsupportedCallbackModel` as before, `InvalidResignAction`,
  `InvalidOrderType`, `InvalidServiceGroup`), `CouldNotDecode` for the enumerations the RTI alone sends.
- `microrti-client`: `RtiAmbassador::evoke_callback_counted` and
  `RtiAmbassador::evoke_multiple_callbacks_counted`, the Evoke Callback and Evoke Multiple Callbacks
  services (10.57, 10.58) returning an `EvokeOutcome`: the number of callbacks delivered as well as the
  pending callback indicator. A federate can split a long wait into short ones without ever taking two
  callbacks where Evoke Callback takes one. An extension of the library; the services of the standard
  are unchanged.
- `microrti-client`: `RtiAmbassador::close`, the end of a connection without Disconnect, whatever the
  state of the federate: the link is closed (the Federate Protocol session terminated), and a federate
  still joined is resigned by the RTI with its Automatic Resign Directive, as a lost federate (4.1.6).
  It cannot fail, a second invocation does nothing, and unlike Disconnect it may be invoked inside a
  callback: the connection ends at once and the federate ambassador is dropped when the callback
  returns. Dropping the last clone of an ambassador does the same. An extension of the library.
- `microrti-client`: a call timeout. `RtiAmbassador::with_call_timeout(Some(duration))` gives a handle to
  the same ambassador whose services wait at most that long for the RTI, then fail with
  `RTIinternalError`, recognized by the new function `is_call_timeout`; `RtiAmbassador::call_timeout`
  reads it. Without one, nothing changes. The service may still be carried out by the RTI; its response,
  when it arrives, is dropped and never taken for the response of another call. Connect given up fails
  with `ConnectionFailed`. Behind it: `RtiLink::call_timeout`, with a default that waits as `call` does
  (an RTI in the same process answers within the call), `MockLink::push_no_reply`, and
  `microrti_fedpro::blocking::ClientSession::call_timeout`.
- `microrti-client`, feature `test-util`: `Callback::encode`, the callback request message of a
  `Callback` value, the inverse of `Callback::decode`, to feed callbacks to `MockLink` without writing
  protobuf messages by hand. Generated by `tools/gen_client.py` like the decoding, and checked against it
  for the 62 callbacks.
- `microrti-client`: the trait `Handle`, implemented by the ten handle types (`TYPE_NAME`,
  `from_encoded`, `decode`, `encode`, `as_bytes`, `encoded_length`, and `Display`, `Debug`, ordering and
  hashing as supertraits), for code that works with any kind of handle. It is sealed: no other type can
  implement it. The methods of each type stay usable without importing it.

### Changed

- **Incompatible: save format 8 (`microrti-engine`)**: a federation save now ends with a checksum, the
  CRC-32 of every byte before it, which Request Federation Restore checks before it decodes anything. The
  saves written by 0.4.x (format 7), kept by a `SnapshotStore` outside the process such as the
  `save_directory` of `microrti`, can no longer be restored: Request Federation Restore answers Request
  Federation Restore Failed (4.28), and the reason, `format version 7 instead of 8`, is in
  `Rti::restore_error` and in the log of `microrti`. A save damaged after it was written (a bad copy, a
  disk, a change by hand) is refused the same way, with the reason `the checksum does not match the
  content, the snapshot is damaged`. Before, such a save was restored with what the damage left when the
  damage still decoded, and most others were confirmed, then ended with Federation Not Restored
  (`RTI_UNABLE_TO_RESTORE`). The checksum is there against accidental damage; it proves nothing about who
  wrote a save.
- **Incompatible for users of `microrti-core` and `microrti-client`**: `LogicalTime` and
  `LogicalTimeInterval` no longer implement `From<f64>`, which panicked on NaN; they implement
  `TryFrom<f64>`, which refuses NaN with an `RtiError` of kind `InvalidLogicalTime` or
  `InvalidLogicalTimeInterval`, the exception the RTI raises for such an argument. Write
  `LogicalTime::try_from(x)?` (or `LogicalTime::Float64(x)` for a value known not to be NaN).
  `From<i64>` is unchanged, and so is the serialized form.
- **Incompatible for code that matches on the errors, causes and states of the libraries**: these
  enumerations are now `#[non_exhaustive]`, so that later versions can add variants without breaking
  anything: a `match` outside their crate needs a `_` arm. `microrti-client`: `LinkError`, `LinkState`;
  `microrti-fedpro`: `FedProError`, `FrameError`, `HistoryError`, `LossCause`, `CloseReason`,
  `SessionState`; `microrti-engine`: `ConfigError`, `SnapshotError`; `microrti-fom`: `FomError`;
  `microrti`: `ServerError`, `SettingsError` (the error types of `microrti-encoding` already were). The
  enumerations the standard or the Federate Protocol fix (`ExceptionKind`, `Callback`, `Message`,
  `MessageType`, the statuses of the session messages, `TimeKind`, the enumerations of the services,
  `ServiceGroup`, `AuthorizationCode`, ...) and the settings (`TransportKind`, `TlsMode`, `TrustAnchors`,
  `TlsSettings`, `LogLevel`) stay exhaustive.

- **Incompatible**: by default the `microrti` server now reads every FOM module and MIM that a federate
  names by a `file:`, `http:` or `https:` URL, wherever it leads (in 0.4 it refused them all unless
  `fom_url_directory` named a directory). Any federate that reaches the RTI can then have it read the files
  its process may read and request any address its host reaches, inside its network too: the content never
  comes back in a message, but a valid FOM module becomes part of the FDD the MOM shows, and a failure tells
  something about the host and its network. When federates from outside a trusted network can reach the
  RTI, set `fom_urls = "none"` or `fom_url_directory`. The RTI embedded in a process reads the same URLs.
- **Incompatible**: a designator without a scheme (`fom.xml`, `/srv/fom.xml`, `C:\fom.xml`) is not a URL
  and is no longer read, also under `fom_url_directory`: write `file:fom.xml` (relative to the directory
  there) or `file:///srv/fom.xml`. Without a directory a `file:` URL names an absolute path; `file:fom.xml`
  is refused, where the embedded RTI of 0.4 read it relative to the working directory of the process.
  `fom_urls` and `fom_url_directory` exclude each other; under `fom_url_directory`, `http:` and `https:`
  URLs are refused.
- **Incompatible** (libraries): the engine reads no URL any more, nor any file: `Rti::set_fom_url_policy`
  and `Rti::fom_url_policy` are removed, `Rti::call` answers every module named by URL with
  `CouldNotOpenFOM` / `CouldNotOpenMIM`, and a host reads them itself without holding the engine (the
  server and `EmbeddedRti` do). `FomUrlPolicy` moved from `microrti-engine` to `microrti-fom` (re-exported by
  `microrti` and `microrti_client::embedded`); its `unrestricted` policy now includes `http:` and `https:`.
  `ServerSettings::fom_url_directory` is replaced by `ServerSettings::fom_urls` (`FomUrls::All`,
  `FomUrls::None`, `FomUrls::Directory`), with the new fields `fom_url_timeout` and
  `fom_url_root_certificates`; `Rid` has the new fields `fom_urls`, `fom_url_timeout` and
  `fom_url_root_certificates`. `RtiServer::start_with_rti` no longer changes the engine it is given. The
  feature `embedded` of `microrti-client` now depends on `microrti-fom` with an HTTP client (ureq, rustls,
  the trust store of the system through rustls-platform-verifier).
- Reading modules named by URL is bounded and never holds the RTI: one Create or Join Federation Execution
  reads at most 64 of them (the URLs beyond are not even looked at, by the engine or by the reader), each
  of at most 8 MiB (a module sent by content keeps its 64 MiB), and 16 MiB in all, within one time limit
  for all of them (`fom_url_timeout`, at most an hour); the RTI reads for at most 8 such calls at once, on
  threads of the reader, never on those that serve the federates, and a call keeps its reader until it has
  been executed, so that at most 8 × 16 MiB = 128 MiB read by URL wait in memory; the others wait in turn
  within their time limit. A federate that sends its modules by content never waits for a download. One
  federate can keep the 8 readers busy and make the URL reads of the others wait until their time limit
  (there is no limit per address). A federate that terminates its session while its call waits for its
  modules gets `RTIinternalError` (abandoned, not executed) when the execution has not begun, and the true
  response once it has; a session that ends otherwise, or the shutdown of the server, does not wait for
  the call. Nothing is read for a federate that is not connected or not authorized, nor for a Create or
  Join Federation Execution that fails before its modules (the federation execution exists, already
  joined, save or restore in progress); the exceptions keep the precedence of 4.5.5 and 4.11.5. An
  authorization service (`Authorizer`) is asked twice for a Create or Join that names modules by URL:
  before they are read, and when the service executes.
- No exception quotes what was read by URL: the reasons of a failed request are fixed words (never a
  header of the answer or a name of a certificate), and an error of a document read by URL says what is
  wrong and where (line and column), without its names or values; `Rti::fom_url_detail` gives the host the
  full message, which the server logs at `debug`. A module sent by content keeps its detailed messages.
  Credentials in a URL (`user:password@`) are masked in every designator (MOM, exceptions, log): the
  standard asks for the URL as supplied (4.1.4.2) and says nothing of credentials. The proxy settings of
  the environment are not followed. A `file:` URL that names a network path (`//host/share`,
  `\\host\share`) is refused. The server warns at start when the reading is open and a listener accepts
  other hosts, and logs at `info` the number of URLs of each call that reads and the (at most 64) it
  reads.

### Fixed

- `microrti-client`: Create Federation Execution with a MIM whose MIM and a FOM module both cannot be read
  answers `CouldNotOpenMIM`, which 4.5.5 ranks above `CouldNotOpenFOM` (1.6); it answered
  `CouldNotOpenFOM`. The generated services encode the MIM first.
- `microrti-client`: Evoke Callback and Evoke Multiple Callbacks given a duration too long to be added to
  the current instant (`Duration::MAX`) panicked; they wait without end, until a callback comes or the
  connection is released. The same for `next_callback` of the in-process link and of `MockLink`, and for
  `MockLink::wait_for_callback_responses`.
- FOM modules and MIMs named by `http:` and `https:` URL (IEEE 1516.1-2025, 12.13.3.3 a): the `microrti`
  server and the RTI embedded in a process download them, directly (no proxy), within the time limit of
  the call (`fom_url_timeout`, 30 s by default), following at most 5 redirections and never from https to
  http, up to 8 MiB per module; an https server is verified against the trust
  store of the system, or against the certificates of `fom_url_root_certificates`. A module that cannot be
  read is `CouldNotOpenFOM` (unreachable, refused, error status, no answer in time) or `ErrorReadingFOM`
  (too large, a download that breaks or does not end in time), the MIM exceptions for a MIM.
- The setting `fom_urls = "none"` (`--fom-urls none`): the RTI reads no module named by URL, federates
  send their content. `fom_url_timeout` (`--fom-url-timeout`) and `fom_url_root_certificates`
  (`--fom-url-root-certificates`) as above; `microrti check-config` checks all of them.
- `microrti-fom`, feature `url-reader`: `FomUrlReader`, the reader the server and the embedded RTI share,
  `FomUrlRead` (a reading under way, a future) and `FomUrlPolicy`; without the feature,
  `FomUrlContents`, `FomUrlError`, `MAX_MODULE_SIZE`, `MAX_URLS_PER_CALL`, `MAX_MARKUP` and
  `mask_credentials`. `RtiService::begin_call`,
  `CallOutcome` and `PendingResponse` (`microrti-fedpro`): a call answered later, which the session awaits
  without a thread, and how to abandon it.
  `Rti::fom_url_detail` (engine).
  `Rti::fom_urls_to_read` and `Rti::call_with_fom_urls` (engine); `EmbeddedRti::set_fom_url_policy`,
  `EmbeddedRti::set_fom_url_reader` and `EmbeddedRti::fom_url_reader`; `LocalRti::prepare_call` and the
  types `OutsideWork` and `FinishCall` (`microrti_client::local`); `ServerSettings::fom_url_reader`, the
  enum `FomUrls`.

- A FOM module or MIM with more than 1 048 576 `<` or `=` (`microrti_fom::MAX_MARKUP`) is refused with
  `ErrorReadingFOM` / `ErrorReadingMIM` before it is parsed. The XML parser reserves memory for as many
  elements and attributes as the document holds `<` and `=` before it reads it: 60 MB of `<` sent by
  content made the RTI ask for 4.3 GiB at once, which a host may refuse and so stop the RTI. The
  reservation is now at most about 150 MiB; real modules hold a few hundred thousand at most.

## [0.4.1] - 2026-12-02

### Changed

- The Exceptions column of `docs/COMPLIANCE.md` also counts an exception that the federate library
  raises itself when a test of the client or an end-to-end test proves it for the alternative: the
  engine cannot raise `ConnectionFailed`, `CallNotAllowedFromWithinCallback` or, at Join,
  `CouldNotCreateLogicalTimeFactory`. Each of them is now tested for every alternative of Connect,
  Disconnect, Join Federation Execution and Resign Federation Execution, the second also against a real
  server. The engine README and the documentation of `microrti-client` say why, and why
  `UnsupportedCallbackModel` cannot occur at Connect (the four cells that stay open).
- The tests of `microrti-fedpro` no longer let a short delay decide their outcome on a loaded machine:
  traffic held until a connection is killed, reconnection attempts counted instead of timed, a federate
  that answers at once instead of after a pause, heartbeats judged against how long the runtime itself
  stalled. A failed case of the hostile RTI campaign now names its seed and number.

### Fixed

- `microrti-client`: Join Federation Execution invoked from within a callback of the same federate is
  refused with `CallNotAllowedFromWithinCallback` before its arguments are encoded (12.8). With a FOM
  module file that could not be read, it read the file and answered `CouldNotOpenFOM`.
- `microrti-client`: a service invoked while not connected answers `NotConnected` without reading its
  FOM module or MIM files; a file that could not be read gave `CouldNotOpenFOM` or `CouldNotOpenMIM`
  first (1.6, 4.5, 4.11).
- `microrti-fedpro`, federate side: a call issued at the very moment a session ended (lost or terminated)
  could stay without an answer, so that `PendingCall::wait` and the blocking service of the federate
  never returned. Every call now ends, with the reason the session ended. Found by the hostile RTI
  campaign under load.
- With the Delay Subscription Evaluation switch enabled (IEEE 1516.1-2025, 8.1.8), the interactions and
  the updates of the MOM object instances the RTI sends are evaluated against the subscriptions of a
  federate when they are eligible for delivery, as those of a federate are (11.4.1 makes no exception):
  a time-constrained federate that subscribed after a MOM report or update was generated, and before it
  was delivered, never received it.
- A federate that becomes time-regulating after a time-constrained federate was instructed to save at a
  time t now starts where it cannot send that federate anything at or before t, during the save and
  afterwards until that federate is granted beyond t, and a time-constrained federate whose Enable Time
  Regulation is pending receives its messages up to t and is instructed to save instead of holding the
  save back for ever (IEEE 1516.1-2025, 4.19, 4.20 and 8.2): before, the late time-regulating federate
  could send messages at or before t that the instructed federate received after Federation Saved. A
  save written by 0.4.0 does not carry this protection: after its restore, the old behaviour is
  possible until the federates it instructed are granted beyond its time.
- With no time-regulating federate and the Non-Regulated Grant switch disabled (a degenerate state of
  8.1.6), a save with timestamp now waits for a time-constrained federate that asks to become
  time-regulating after another federate was instructed, when its lookahead puts its start beyond its
  logical time, instead of letting it send messages up to the save time. To go on, make another federate
  time-regulating, or have that federate disable time constrained or resign; Abort Federation Save lets
  the other federates go on, while the request of that federate waits for a time-regulating federate.

## [0.4.0] - 2026-12-02

### Added

- A GitHub workflow `Interoperability` (`.github/workflows/interop.yml`), run every week and by hand,
  never on a pull request: the third-party Java client of `interop/pitch-fedpro` in `single` and `pair`
  mode over TCP, WebSocket, TLS and secure WebSocket, and its C++ variant (`interop/pitch-fedpro-cpp`)
  in both modes over TCP, each run against a fresh server built from the commit, with every option group
  of its harness. `interop/ci.sh` makes one of these runs on a workstation, the same way.
- Hostile input campaigns in the normal test suite, for the Federate Protocol (streams, payloads, TLS
  material, both roles, a real server over TCP and WebSocket), the service requests (generated from the
  protobuf schema), the FOM modules, the encoded values (with a count of what decoding allocates) and the
  save files. `MICRORTI_FUZZ_ITERATIONS`, `MICRORTI_FUZZ_SEED` and `MICRORTI_FUZZ_CASE` lengthen a campaign,
  change its seed and replay one case (`docs/ARCHITECTURE.md`, section 9).
- `Rti::restore_error` (engine): why the last Request Federation Restore of the federation execution of a
  connection was refused or not carried out, for the log of the host (no callback carries a reason).
- `FileSnapshotStore::check` and `ServerSettings::check_save_directory`: what the start of the RTI
  would refuse about `save_directory`, found without creating any directory.
- `FomUrlPolicy` and `Rti::set_fom_url_policy` (engine): which FOM modules and MIMs named by URL the RTI
  reads on its host, all (the default, unchanged for an RTI embedded in a process), none, or the files
  of one directory; `ServerSettings::fom_url_directory` and `ServerSettings::fom_url_policy` (server).

### Changed

- **Incompatible for federates that name their FOM modules by URL**: the `microrti` server no longer
  reads the FOM modules and MIMs that a federate names by URL or path on the host of the RTI: they are
  refused with `CouldNotOpenFOM` / `CouldNotOpenMIM`, unless the new key `fom_url_directory` (option
  `--fom-url-directory`) names a directory, from which alone they are then read. A relative designator,
  resolved before against the working directory of the server, is now relative to that directory; an
  absolute one is read only when it begins with the directory as written in the settings or with its
  canonical path. A hard link in the directory is read like its files: keep `save_directory` and
  `service_report_directory` out of it. Modules sent by content are not affected: the client libraries
  of MicroRTI (Rust, Python) send the content of a local file. For users of the `microrti` library,
  `ServerSettings` and `Rid` have a new public field `fom_url_directory` (`None` by default), and
  `RtiServer::start_with_rti` now imposes this policy on the engine it is given, whatever that engine
  had.
- `microrti check-config` refuses (exit status 2) a `save_directory` that cannot be created or in which
  no file can be written, with the message the start of the RTI gives: it used to accept it, and only the
  start failed. It creates no directory; as the start does, it writes a hidden probe file and removes it.
  The answer is the one of the user who runs the check.
- The log of `microrti`: the same failed TLS handshake from the same address is reported at `info` once
  a minute; the repetitions, such as the three connection attempts of a `tcp://` client on a TLS port,
  are `debug` lines with `repeated=true`. The messages of rustls are logged at `debug` (its own debug
  messages at `trace`), with the target `rustls` and their module in `source`: the warning about the
  harmless `user_canceled` alert some clients send before closing, which builds with debug assertions
  showed, is now a `debug` line.
- The tools of `microrti-examples` fit the hint after a refused password to the refusal: an RTI without
  authorization refuses every password (IEEE 1516.1-2025, 12.5), leave out `--password` and
  `MICRORTI_PASSWORD`; an RTI with authorization does not accept that password. For an RTI whose words
  the tools do not know, the hint names both cases.

### Fixed

- `microrti-fedpro`, federate side: a `CTRL_NEW_SESSION_STATUS` that grants the session with an invalid
  sequence number in its header is a bad message, as every other message of the RTI: the federate
  closes the connection and `ClientSession::connect` fails with `FedProError::Protocol`. Only
  `CTRL_NEW_SESSION` is exempt from that check (IEEE 1516.1-2025, 12.13.4.6 a) 8).
- A time-constrained federate waiting in a Time Advance Request for an update that becomes due when
  its time-regulating sender resigns, while a federation save with a timestamp at or above that update is
  requested, was instructed to save first and reflected the update only after Federation Saved. It now
  receives the update, then Initiate Federate Save (IEEE 1516.1-2025, 4.19). A lost federate was not
  affected.
- A pending Enable Time Regulation is honoured as soon as the time-constrained federate that held it
  back invokes Disable Time Constrained (8.2); it waited for an unrelated change of another federate.
- The engine documentation gave a wrong reason for the implicit Time Advance Request Available of
  Enable Time Regulation at a time-constrained federate (8.2) to deliver its timestamp-order messages
  only with Time Regulation Enabled, also when GALT is undefined and the Non-Regulated Grant switch is
  disabled: its time is chosen when the request is honoured and can go down while it waits, and Table 1
  allows no message beyond it. A test shows it.
- A FOM module or MIM given by a URL or a path that names a named pipe or a device (`/dev/stdin`, a FIFO)
  made the RTI wait without end, every federate with it: opening a pipe waits for a writer. Only a regular
  file is read now; anything else is `ErrorReadingFOM` / `ErrorReadingMIM` (*not a regular file*), as a
  directory already was.
- A damaged save file whose federation state still decoded could be restored with an FDD other than the
  one of the federation execution (the identification of the FDD beside the state was checked, not the FDD
  inside it). Such a save is not restored now: Federation Not Restored (`RTI_UNABLE_TO_RESTORE`), as for a
  state that cannot be read.
- The log of `microrti` did not say why a federation restore failed: a save file that could not be
  decoded was refused with only `federation save read` in the log, although the notes of 0.3.0 said it is
  logged. A failed restore is now a warning `federation restore failed` with the federation execution,
  the federate that asked, the label and the reason (a save that does not exist, cannot be read or
  decoded, belongs to another FDD, or that the RTI could not restore).

## [0.3.0] - 2026-12-01

Corrections found while writing the documentation of the site: every finding was reproduced first, then
fixed or, when the standard requires the current behaviour, explained.

### Added

- **Federation saves in files (`microrti`)**: the RID key `save_directory` and the option
  `--save-directory` keep every federation save in a file of that directory, so that it outlives the
  federation execution and the RTI process (IEEE 1516.1-2025, 4.1.2), and Request Federation Restore
  reads it back, also after a restart. A file name is made of the readable characters of the federation
  execution name and of the save label and a SHA-256 of both: no name chosen by a federate becomes a
  path, and two keys never share a file, also on a file system that ignores case. A save is written to a
  temporary file, synchronized and renamed. The RTI creates the directory at start and does not start
  (exit status 2) when it cannot write in it; `microrti check-config` shows the key and refuses a path
  that is not a directory. A save that cannot be written ends with Federation Not Saved
  (`RTI_UNABLE_TO_SAVE`), a file that cannot be read or decoded is refused through Confirm Federation
  Restoration Request; both are logged. Without the key, saves stay in memory as before, and the server
  says so once in its log at start.
- `microrti::FileSnapshotStore`, the store behind `save_directory`, for applications that start the
  server with an engine of their own (`RtiServer::start_with_rti` does not apply `save_directory`);
  `microrti` re-exports `SnapshotStore` and `SnapshotError` of `microrti-engine`.
- `microrti-cli monitor` and `send` read the current FDD of the federation execution from the RTI, the MOM
  attribute `HLAcurrentFDD` of `HLAmanager.HLAfederation` (IEEE 1516.1-2025 4.1.4.2), when no `--fom` is
  given, and decode and encode values with it. `--fom` still takes precedence.
- `microrti-engine`: `Rti::federate_name(conn)`, the name of the federate joined on a connection, the one
  the RTI chose when the federate gave none (4.11).
- `microrti-client`: the provided method `RtiLink::configuration_usage` and the type `ConfigurationUsage`;
  `FedProOptions::apply_usable_settings`; `FedProConnector::open_link`, which opens the link as
  `LinkFactory::open` does and gives the `FedProLink` itself, so that an application can watch
  `FedProLink::is_reconnecting`; `microrti-core`: the module `settings`.
- `microrti-fedpro`: `ServerTls::check` and `ServerTls::private_key_is_encrypted`; `microrti check-config`
  now checks that TLS can use the certificate and the private key.
- `microrti`: a RID string value written without quotes gets a hint in the error, for example
  ``hint: `log_level` takes a string, written in quotes: log_level = "info"``, where TOML only said
  "invalid float, expected `inf`".

### Changed

- **Incompatible for users of the `microrti` library**: `ServerSettings` has a new public field
  `save_directory` (`None` by default); code that builds it with a struct literal without
  `..ServerSettings::default()` must add it. `microrti` depends on `ring` directly (for SHA-256); it was
  already built for TLS.
- **Incompatible for users of the `microrti-fedpro` API**: new variants `frame::Message::Oversized` and
  `FedProError::MessageTooLarge`. A Federate Protocol call larger than the RTI's `max_message_size` (a
  Create Federation Execution with large FOM modules, for example) no longer ends the federate's session:
  the RTI reads the message to its end without keeping it and answers with `RTIinternalError` naming the
  size, the limit and the setting; the call is not executed and the session goes on (12.13.4.6 b) 3; the
  standard sets no size limit, 12.13.4.5). The federate side does the same with a response larger than its
  own limit. A callback request larger than the federate's limit still ends the session, with a message
  that says so. Over WebSocket, a message more than 1 MiB above the limit cannot be read past (the
  WebSocket layer holds a whole message): the receiving side ends the session as for a bad message. A call
  that large makes the RTI delete the session; the federate cannot resume it, gets Connection Lost and, if
  joined, is lost to its federation execution.
- Connect: the `ConfigurationResult` a federate receives is completed by `microrti-client` with what its
  link did (4.2): `address_used` is true when the Federate Protocol link reached the RTI at the given
  address (or the address scheme chose the connector), and the `FED_*`/`TLS_*` keys it applied give
  `SettingsApplied` and are named in the message.
- Connect: an unknown `FED_*`/`TLS_*` key or an unusable value no longer fails Connect with
  `ConnectionFailed`: the connection is made and the result is `SettingsFailedToParse` with the line and
  the reason (4.2). On `tls://` and `wss://`, when no trust anchors are set in code, any `TLS_*` line the
  federate side cannot use (an unknown key such as `TLS_TRUST_ANCHOR`, an empty value, a line without `=`)
  fails Connect with `ConnectionFailed` naming the line, since it may be the trust anchors written wrong
  and certificate validation must never be dropped silently. This is a deliberate deviation from 4.2.
- The RTI no longer says "the RTI address is not used" nor reports the federate-side settings as ignored;
  it names the other keys it ignores.
- The `microrti` log names joined, resigned and lost federates by their federate name, the one the RTI
  chose included, and by their federate type (`federate=HLAfederate-2 federate_type=microrti-cli`).
- Services refused by the authorization service (`Unauthorized`, `InvalidCredentials`, 4.1.7) are logged
  as warnings with the address of the peer instead of at `debug`; a failed TLS handshake is logged at
  `info` with the address of the peer, except when the peer closed the connection during it (port scans).
- On macOS, `microrti` refuses to listen on a port another socket already serves on an overlapping address
  (127.0.0.1:P while 0.0.0.0:P is taken, the reverse, or 0.0.0.0:P beside a dual-stack [::]:P) instead of
  sharing it silently; a restart while old connections are in TIME_WAIT still works.
- Tools: an unusable `--setting` is refused before connecting; an `Unauthorized` Connect with a password
  explains that it may come from `MICRORTI_PASSWORD` and that an RTI without authorization refuses any
  password, as 12.5 requires.
- `restaurant demo --rti URL` runs on the RTI at that address: `--rti` implies `--external`.
- The tools quit on a signal even when their RTI is gone: `chat`, `restaurant waiter` and `guest` and
  `microrti-cli monitor` quit with exit status 1 once their RTI has been out of reach (the session is
  being resumed, or Connect has not got through) for two seconds after the first SIGINT, SIGTERM or
  SIGHUP; an RTI that answers, however slowly, is waited for and the tool resigns. Every tool quits at
  once on a second signal.

### Fixed

- The `microrti` binary no longer stops serving federates when nobody reads its standard error (a full
  pipe blocked every thread that logged, and SIGTERM with them). The log is written by a thread of its own
  (new dependency `tracing-appender`); beyond 4096 waiting lines, lines are dropped and their number is
  logged at shutdown.
- A certificate or private key TLS cannot use is reported with the reason and the remedy instead of
  `failed to parse private key as RSA, ECDSA, or EdDSA`: elliptic curves given by explicit parameters
  (what LibreSSL, the `openssl` of macOS, writes for `req -newkey ec -pkeyopt ec_paramgen_curve:P-256`),
  X.509 version 1 certificates, encrypted keys, unsupported keys.
- `chat` ignored Ctrl-C for up to `FED_TIMEOUT_RECONNECT` (ten minutes) once its RTI had gone.
- The error of a RID that cannot be parsed no longer shows the password: the hint for a string written
  without quotes writes `password = "..."`, and when the line of the error gives a secret the parser's
  excerpt of that line is left out (position and description stay).
- A federate terminating its session (Disconnect) no longer ends it in error when the RTI sends a
  callback larger than the federate's `max_message_size` before confirming: callbacks are not delivered
  during the termination, that one is ignored like the others (12.13.4.3 e).
- A tool whose standard error nobody reads (`tool 2>&1 | head -1`) ends with exit status 1 instead of a
  panic; counts printed by the tools agree with their noun ("1 object class").
- The help of `microrti-cli` no longer says that reading `HLAcurrentFDD` waits for the MOM.
- The RID example of the README set `rti_timeout_heart` to 60 s, the default heartbeat interval of a
  federate (`FED_INT_HEART`, Table 32), so idle sessions kept turning inactive and resuming. It is now
  180 s, and the README and `microrti.example.toml` say that the timeout must stay well above the
  `FED_INT_HEART` of every federate.
- docs.rs now documents `microrti_client::embedded`, `microrti_client::testing` and
  `microrti_encoding::fom`.
- `crates/microrti-engine/README.md` said that the Delay Subscription Evaluation switch (8.1.8) is not
  read; the engine reads it. The guide's other sections match the code again. The README said that nothing
  had been checked against another RTI and that the switch getters of clause 10 raise SaveInProgress
  during a save; neither was true.

## [0.2.2] - 2026-12-01

No change to the code: this release carries documentation only.

### Added

- `docs/ARCHITECTURE.md` shows in a second diagram, in section 7, the RTI embedded in the federate's
  process (feature `embedded` of `microrti-client`): federates, hub, engine and tick thread.

### Changed

- The architecture diagram of `docs/ARCHITECTURE.md` is now a Mermaid diagram written in the document,
  drawn in the colours of the reader's theme on GitHub and on the site; `docs/architecture.svg` is gone.

## [0.2.1] - 2026-12-01

No change to the code: this release carries documentation only.

### Added

- `docs/ARCHITECTURE.md` opens with a diagram of the architecture: the federate process and the two links
  of `microrti-client`, the Federate Protocol, the RTI server process and the base crates.

### Changed

- A new logo, in relief.

### Fixed

- `docs/ARCHITECTURE.md` said that `microrti-client` depends on `microrti-encoding`; it does not, and the
  sentence now gives its real dependencies.

## [0.2.0] - 2026-12-01

### Changed

- The documentation and the crate descriptions present MicroRTI as an implementation of HLA 4 as a whole,
  IEEE Std 1516-2025, 1516.1-2025 and 1516.2-2025, and say what is covered of each; the description of
  `microrti-encoding` named IEEE 1516-2025 instead of IEEE 1516.2-2025.
- The automatic resign directive of a federation execution whose FOM modules leave it unspecified is now
  CancelThenDeleteThenDivest, as IEEE 1516.2-2025 4.13.3 requires (it was No Action): a lost federate's
  object instances are deleted unless a module or the federate chooses another directive. As before, the
  switches table is final after Create Federation Execution (IEEE 1516.1-2025 4.1.4.1): when the Create
  modules leave the directive unspecified, a Join module that gives No Action, or an
  `automaticResignAction` element without `resignAction` (No Action is the default of the schema), is
  now rejected with InconsistentFOM.
- FOM modules are checked against more rules of IEEE 1516.2-2025 and rejected with InvalidFOM (a defect
  of the module itself) or InconsistentFOM (a defect with the other modules or the current FDD): the
  naming rules of 3.3.1 for every defined name (XML name, no period, no colon, "NA" reserved; the
  reservation of names beginning with "hla" is not checked), the value when unspecified of a dimension
  within its upper bound, update rates greater than zero, enumerator values that are integers within the
  representation and map to one enumerator, array cardinalities, discriminant sets of variant records
  (an enumerator selects one alternative, a range names its bounds in the order of definition), the
  kinds of the data types a data type refers to and cycles among them, the referenced attribute of
  reference data types, and an interaction class with a publish/subscribe indicator but without
  transportation and order.
- **Wire format of `HLAextendableVariantRecord` (`microrti-encoding`)**: the padding after the
  encoded_length field is now always written, as IEEE 1516.2 4.14.10.3 equation (4) computes it, also when
  the length is 0. This only changes records whose discriminant has more than four octets (64-bit
  enumerations) and that carry no alternative: 0.1.2 wrote 12 octets for the record, this version writes
  16. Decoding still accepts the 0.1.2 form at the end of the input or before fewer than four octets;
  followed by more, those octets are read as padding.
- `HLAextendableVariantRecord`: the encoded_length field is an `HLAinteger32BE` (it was handled as
  unsigned): a negative length is refused, and no alternative longer than `i32::MAX` octets is encoded.
- **Save format 7 (`microrti-engine`)**: federation saves are written in snapshot format 7, because the
  FDD now records the publish/subscribe indicators that no FOM module has given yet. A snapshot written by
  an earlier version (formats 1 to 6), kept by a `SnapshotStore` outside the process, can no longer be
  restored: Request Federation Restore answers Request Federation Restore Failed.
- FOM module merging (`microrti-fom`) follows IEEE 1516.2-2025 clause 7, Table 56 and Annex C on the
  content of the FDD that IEEE 1516.1-2025 4.1.4 fixes. A repeated definition is rejected with
  InconsistentFOM when it differs on: the publish/subscribe indicator of an object class, interaction
  class or directed interaction (accepted before, the first definition stayed); transportation and order
  of an attribute or interaction class; the upper bound or value when unspecified of a dimension (a
  default written `3` and one written `[3..4)` are now the same range), its input data types (as a set)
  or its normalization function (white space aside; neither was compared); reliability; maximum update
  rate; switches. The other columns of attributes and parameters (data type, update type,
  value required, ownership, sharing), the time representation table and prose are not compared, as
  before: the first definition stays; a data type they name must still exist (one named by a definition
  that was not kept was not checked).
- A column that a repeated definition leaves out is taken from a later definition instead of staying
  empty, including the publish/subscribe indicator of an interaction class or directed interaction:
  merging a definition without it and one with it gives the same indicator in either order, also across
  Create and Join (it stayed Neither when the first definition left it out).
- Enumerated data types unite the values of an enumerator (a known enumerator with another value was
  rejected); variant records unite their alternatives by name, each with the union of its discriminant
  enumerators (alternatives were matched by enumerator text). Enumerators a later module adds come after
  the known ones, and a range of discriminant enumerators is read in that order. A definition that lists
  an alternative twice is rejected with InvalidFOM.
- The FDD written back (MOM attribute `HLAcurrentFDD`) references every loaded module as "Composed From"
  in its identification table, which it otherwise leaves blank (it carried an invented name and
  description).
- Class names in directed interactions and reference data types may carry their superclasses only as
  deep as needed to identify the class in the module's table (IEEE 1516.2-2025 4.4.2, 4.5.2; only full
  names and names without the root were found). Such a name is looked up first among the classes of the
  module that writes it, then among those of the current FDD and the other modules of the call, and is
  then fixed: classes added later do not change it, and the FDD written back carries the full name. A
  name that matches several classes of its module makes it InvalidFOM; one that the module does not
  define and that matches several classes of the FDD and the call makes the call InconsistentFOM.
- A module whose content is that of a module already merged is not merged again: joining with it
  changes nothing.

### Fixed

- `microrti-encoding`, against IEEE 1516.2 4.14: the FOM-driven codec resolves basic data
  representations of any size up to 1024 bits with the octet boundary of 4.14.10 (only 8, 16, 32 and
  64 bits were, so the 24-bit example of 4.14.10.5 stayed raw); a discriminant of an `HLAvariantRecord`
  that no alternative applies to, including a number that another module added to its enumerated type,
  is encoded and decoded as the discriminant alone (4.14.10.2), it was refused; alternatives that another FOM module adds to an `HLAextendableVariantRecord` enumerator
  declared without data are passed on in every layer instead of failing; an alternative of octet boundary
  above 8 is refused for `HLAextendableVariantRecord`.

## [0.1.2] - 2026-12-01

### Fixed

- Create Federation Execution reads an empty logical time implementation name as "not provided" and uses
  `HLAfloat64Time` (4.5.1 d). The C++ API of the standard has the empty string as its default argument, so
  a C++ federate that named no implementation could not create a federation execution.
- A time-constrained federate waiting for the grant of a Time Advance Request or Time Advance Request
  Available no longer receives a message stamped with its GALT while another federate can still send with
  that timestamp; it receives it when no more can follow, at the latest before the grant (8.8, 8.9). The
  earlier delivery made what a federate received at one timestamp depend on the moment of its request:
  a Remove Object Instance could precede an interaction sent later with its timestamp, and an update the
  deleting federate stamped like the deletion (6.10.3 i) could be dropped at that receiver (6.11.3 c).
  Such a message now arrives once GALT passes its timestamp: when the federates that could still send
  with it ask to advance beyond it (often just the sender, at its next request) or stop being
  time-regulating. A federate that waited in the Time Granted state for a receiver to react to it before
  asking to advance must ask first (see "Reproducibility" in `docs/ARCHITECTURE.md`).
- With the Non-Regulated Grant switch disabled and no other time-regulating federate, a Time Advance
  Request (Available) received no message beyond the current logical time, and a Next Message Request
  (Available) not the next message: 8.1.6 holds back the grant only, and 8.8 to 8.11 require these
  messages before it. They are now delivered, without the grant, also when the last other
  time-regulating federate disables time regulation, resigns or is lost while the request waits.
- A federate that resigns or is lost now leaves time management before the RTI carries out its resign
  directive: the updates it sent that the others are due at that moment reach them before the removal
  of the object instances it deletes, instead of being dropped (6.11.3 c). Updates not due yet (the
  receiver has not asked to advance to their timestamp, or another time-regulating federate holds its
  GALT below it) are still dropped where the removal, a receive-order message, arrives first.

### Added

- A reproducibility test with real federates over TCP (`crates/microrti/tests/reproducibility.rs`) and
  the section "Reproducibility" of `docs/ARCHITECTURE.md`: what a time-managed federation receives the
  same in every execution, under which conditions, and where the standard ends that (8.1.4).
- An interoperability harness for the C++ variant of the third-party Federate Protocol client
  (`interop/pitch-fedpro-cpp`).

### Changed

- The project name is written MicroRTI in the documentation.

## [0.1.1] - 2026-12-01

First version published on crates.io.

### Changed

- The server crate is named `microrti` (it was `microrti-server` in the 0.1.0 source tree, which was never
  published as a crate): `cargo install microrti` installs the RTI, and its library is `microrti`.
- The crates carry what crates.io needs: versions on the internal dependencies, a README, keywords, and
  the IEEE files and licence texts inside the packages that use them.

### Added

- The project logo.

## [0.1.0] - 2026-12-01

First public release.

### Added

- The RTI `microrti`: every service of clauses 4 to 10 of IEEE Std 1516.1-2025 (federation, declaration,
  object, ownership, time and data distribution management, support services) and the Management Object
  Model of clause 11, served over the standard Federate Protocol on TCP, TLS, WebSocket and secure
  WebSocket, with session resume.
- Federation save and restore of the whole state (snapshot format 6).
- The federate client library `microrti-client`, with the Federate Protocol link and an optional
  in-process RTI (cargo feature `embedded`).
- FOM module parsing and merging (`microrti-fom`) and HLA data encoding (`microrti-encoding`).
- Example federates, the operator tool `microrti-cli` and a self-checking interoperability scenario.
- An interoperability harness for a third-party open-source Federate Protocol client.

### Known limitations

- No formal conformance test has been run.
- Only `HLAinteger64Time` and `HLAfloat64Time` are supported as logical time types.
- The engine runs behind a single lock.

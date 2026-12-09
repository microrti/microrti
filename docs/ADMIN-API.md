# MicroRTI administration API, version 1

The HTTP administration API of the MicroRTI server, and `microrti-cli`, its client. The server serves it
when its RID has an `[admin]` table with `listen` (`crates/microrti/microrti.example.toml` documents every
key); `GET /v1/openapi.json` describes every operation of a running server. Clause numbers refer to IEEE Std
1516.1-2025. Section 5 lists what the implementation settled beyond the first version of this document.

## 1. Principles

1. **The API is not a federate.**
   - It reads the state of the server; it never joins a federation and never subscribes.
   - It appears neither among the members nor in the MOM.
   - It counts in neither synchronization points nor saves.
2. **It cannot slow a federation down.**
   - A read takes a snapshot under the engine lock and serializes it after the lock is released.
   - Every stream (events, trace, traffic) goes through a bounded buffer. When a reader is too slow, records
     are dropped and counted, never held back.
   - Decoding of values happens outside the engine lock, and only when someone reads or streams them.
3. **Actions are explicit.** Every action has the semantics of the HLA service it stands for:
   - resigning a federate is Resign Federation Execution (4.12), with a resign action;
   - destroying a federation is Destroy Federation Execution (4.6).
4. **The engine stays deterministic and free of I/O.**
   - It gains a read-only inspection view and a few counters, with sorted collections.
   - Wall-clock data (timestamps, rates, the event log) belongs to the server.
5. **Settings are read-only.**
   - The API shows every effective setting with its source, and never rewrites the RID file.
   - The one runtime change is the log level.
6. **Agents first.**
   - JSON everywhere, a stable schema, deterministic order.
   - Coded errors with a hint.
   - Cursor pagination, and streams bounded by time or count.

## 2. Access

### 2.1 Listener

The listener is off by default. It is configured in the RID:

```toml
[admin]
listen = "127.0.0.1:15170"          # "http://IP:PORT" or "https://IP:PORT"; a bare IP:PORT is http
reader_token_file = "reader.token"  # or reader_token_env = "VARIABLE"
admin_token_file = "admin.token"    # or admin_token_env = "VARIABLE"
allowed_origins = []                # browser origins allowed to call the API
last_values = 100000                # attribute values kept (0 = no last-value cache)
event_log_capacity = 10000          # events kept in memory
event_log_directory = ""            # empty: no event files; else JSON lines with rotation
event_log_files_to_keep = 10
event_log_max_file_size_mb = 100
trace_directory = "traces"          # where traces written to file go (relative to the working directory)
```

Command-line overrides: `--admin-listen`, `--admin-token-file`, `--admin-reader-token-file`.

- `https` uses the certificate of the `tls` and `wss` listeners (`tls_certificate_chain`, `tls_private_key`, or
  `tls_self_signed`).
- `RtiServer` serves the API too, so a program that embeds the server gets it.
- The listener appears in `GET /v1/server` and in `RunningServer::listeners()` as transport `admin` (or
  `admin-tls`).

### 2.2 Authentication and roles

- **Tokens.** A request carries `Authorization: Bearer <token>`.
  - The reader token grants the role `reader`: every `GET` and every stream.
  - The admin token grants `admin`: everything, actions included.
  - Tokens are compared in constant time and never logged.
- **No token configured.** The listener must be on a loopback address, and every caller is `admin`. A
  non-loopback address without tokens is a startup error.
- **Tokens configured.** A missing token gives `401 unauthenticated`. A valid token with too low a role gives
  `403 forbidden`.
- **Browsers.** A request with an `Origin` header whose value is not in `allowed_origins` is refused with
  `403 origin_not_allowed`. Requests without `Origin` (curl, the CLI) pass. No cookies are used, so there is no
  CSRF.
- **Health probe.** `GET /healthz` needs no token and answers `{"status":"ok"}`.

### 2.3 Common rules

- **Base path.** Everything is under `/v1`, except `/healthz`.
- **Format.** Responses are JSON (`application/json`), except where XML is asked for.
- **Envelope.**
  - Every JSON response is an object with `as_of` (RFC 3339 UTC timestamp of the snapshot) and `revision` (a
    number that grows with every engine call, tick and session end).
  - The resource sits under `data`: `{"as_of": "...", "revision": 42, "data": {...}}`.
  - Lists sit under `data` as `{"items": [...], "next_cursor": null | "opaque", "total": n}`.
- **Pagination.** Every list takes `?limit=` (default 100, from 1 to 1000) and `?cursor=` (the `next_cursor`
  of the previous page). `total` counts what the filters keep, whatever the page.
- **Parameters.** A query parameter an operation does not know is refused (`400 invalid_parameter`), so that a
  misspelt filter is not silently ignored.
- **Errors.** Status and `{"error": {"code": "snake_case", "message": "...", "hint": "..." | null}}`.

  | Code | Status |
  | --- | --- |
  | `bad_request`, `invalid_parameter` | 400 |
  | `unauthenticated` | 401 |
  | `forbidden`, `origin_not_allowed` | 403 |
  | `not_found`, `federation_not_found`, `federate_not_found`, `object_not_found`, `session_not_found`, `event_not_found`, `module_not_found` | 404 |
  | `method_not_allowed` (the path exists, not with this method) | 405 |
  | `federates_currently_joined`, `conflict` | 409 |
  | `rate_limited` | 429 |
  | `internal` | 500 |
  | `not_implemented` (the program that embeds the server gives no log control or stop handler) | 501 |
- **No envelope** for `GET /healthz`, `GET /v1/openapi.json` (an OpenAPI document as tools expect it), the
  errors, the streams, and the XML documents.
- **Session ids.** A session is named by its public id: the first 64 bits of the HMAC-SHA-256 of the session
  identifier of the Federate Protocol, under a key drawn at random when the server starts. JSON gives it as a
  string of 16 lowercase hex digits; paths and filters take the same form (1 to 16 hex digits, either case).
  The log of the server uses the same id. The protocol identifier itself is never shown: it is enough to
  resume a session or to have it deleted by a resume that fails (12.13.4.6).
- **Names and handles.**
  - A federation is addressed by name, percent-encoded in the path.
  - Federates, objects, classes, attributes, parameters, dimensions and regions are addressed by their numeric
    handle, as the engine numbers them. Every record also carries the name.
  - Handles of 32 bits (federates, classes, attributes, parameters, dimensions) are JSON numbers. Handles of
    64 bits (object instances, regions) are JSON strings of decimal digits, `"9223372036854775808"`, as in
    the JSON mapping of protobuf: MOM object instances have handles from 2^63 on. Paths take the same digits.
- **Integers of 64 bits.** A reader that holds numbers as doubles, JavaScript among them, is exact only up to
  2^53. Every integer whose domain is 64 bits wide is therefore written so that such a reader loses nothing,
  and its data type decides, never the size of the number: a field has the same shape whatever it holds.
  - Object instance and region handles, `HLAinteger64Time` values and intervals: strings of decimal digits.
  - Decoded values of data types wider than 53 bits (`HLAinteger64BE`, `HLAunsignedInteger64BE`...):
    `{"$integer": "9007199254740993"}`; see the values below.
  - Counters, sizes and durations of the server are numbers: they cannot reach 2^53 (2^53 octets are 8 PiB,
    2^53 messages take 285 years at a million a second).
- **Logical time.**
  - An `HLAinteger64Time` value or interval is a string of decimal digits (`"10"`), an `HLAfloat64Time` one
    a JSON number (`10.5`), which every reader holds exactly.
  - `null` stands for an undefined or infinite bound (for example GALT when no federate is regulating).
  - The representation is given once per federation, as `time_representation`.
- **Values (attribute or parameter octets).** An object with:
  - `raw`: the octets in lowercase hex;
  - `decoded`: the value decoded by the FOM data type, or `null`. Its JSON shapes are those of
    `microrti_encoding::fom::Value` in the exact form of `FomCodec::exact`: an integer of a data type wider
    than 53 bits is `{"$integer": "<decimal digits>"}`, the number of an enumerator of such a data type a
    string of digits, so that nothing is lost beyond 2^53. `Value` reads this form back;
  - `error`: why it is not decoded, or `null`.
- **Rate limit.** At most 50 requests per second per client address; above that, `429 rate_limited`.
- **Streams.**
  - Server-Sent Events by default: `id: <seq>`, `event: <kind>`, `data: <json>`.
  - With `Accept: application/x-ndjson`: one JSON object per line, each with `seq` and `kind`.
  - A quiet Server-Sent Events stream sends a comment line every 15 s, so that proxies keep it open.
  - A stream starts from now, or from `?since=<seq>` (or `Last-Event-ID`) when the records are still buffered.
  - Records lost to a slow reader are reported as `{"kind": "dropped", "count": n}`.
  - `?max_seconds=` and `?max_records=` end the stream from the server side.
- **Self-description.** `GET /v1/openapi.json` (role `reader`) returns an OpenAPI 3.1 document of the whole API.

## 3. Resources

Role in brackets: `R` reader, `A` admin.

### 3.1 Server

**`GET /v1/server` [R]**

```json
{ "name": "microrti", "version": "0.6.0", "commit": "abc1234" | null,
  "started_at": "...", "uptime_seconds": 12.5,
  "listeners": [ { "transport": "tcp|tls|ws|wss|admin|admin-tls", "endpoint": "tcp://127.0.0.1:15164" } ],
  "authorization": { "enabled": false, "authorizer": "HLAauthorizer" },
  "counts": { "sessions": 3, "connected": 2, "federates": 2, "federations": 1 },
  "totals": { "sessions_opened": 10, "sessions_lost": 1, "calls": 1234, "callbacks": 2345 },
  "log_level": "info",
  "license": "Apache-2.0" }
```

- `name` comes from a new RID setting `name` (default `"microrti"`).

**`GET /v1/server/settings` [R]**

```json
{ "rid_file": "/path/microrti.toml" | null,
  "settings": [ { "key": "rti_timeout_heart", "value": 180, "source": "default|rid|environment|command_line",
                  "runtime_changeable": false } ] }
```

- One row per effective setting of `ServerSettings`, with the `[admin]` table included.
- Secrets are always `"<redacted>"` when set, `null` when not: the password, the passwords of
  `authorization.federation_passwords` (`{"Name": "<redacted>"}`) and the tokens (`admin.reader_token`,
  `admin.admin_token`).
- Only `log_level` is `runtime_changeable`; its value is the filter in force, and its source `api` once
  `PUT /v1/server/log` changed it. A filter taken from `RUST_LOG` has the source `environment`.

**`GET /v1/server/environment` [R]**

```json
{ "host": { "name": "...", "os": "macos", "arch": "aarch64", "cpus": 8, "memory_bytes": 17179869184 | null,
            "addresses": ["192.168.1.10"] },
  "process": { "pid": 123, "executable": "/usr/local/bin/microrti", "working_directory": "/srv",
               "user": "rti" | null, "resident_memory_bytes": 9000000 | null },
  "build": { "rustc": "1.88.0" | null, "target": "aarch64-apple-darwin", "features": ["..."] } }
```

- Environment variables are **never** shown.

**`PUT /v1/server/log` [A]**

- Body: `{"filter": "info" | "debug" | "microrti_fedpro=trace,info"}`, the same syntax as `RUST_LOG`.
- Response: `{"filter": "..."}`.
- The change takes effect at once and lasts until the process ends.
- A filter the logger refuses is `400 invalid_parameter`. The `microrti` binary changes its own filter; a
  program that embeds the server gives its own (`RunningServer::set_log_control`), or the answer is
  `501 not_implemented`.

**`GET /v1/server/authorization` [R]**

```json
{ "enabled": true, "authorizer": "HLAauthorizer", "federations_with_own_password": ["Restaurant"] }
```

- The RID takes `[authorization.federation_passwords]`: `Name = "password"`, `Name_file = "file"` or
  `Name_env = "VARIABLE"`. Create, Destroy and Join Federation Execution on such a federation execution
  accept only its password; Connect accepts the global password and each of these.
- A federation without its own password uses the global one.

**`GET /v1/server/dump` [A]**

- The whole inspection view in one JSON document: server, sessions, every federation with every federate,
  object, sync point and declaration.
- It is for diagnosis; its schema is the union of the resources below.

**`POST /v1/server/shutdown` [A]**

- Body: `{"grace_seconds": 5}`, optional.
- Answers `202 {"shutting_down": true}` (in the envelope), then stops the server the way SIGTERM does, after
  the grace period (at most 3600 s; a signal cuts it short).
- The `microrti` binary stops itself; a program that embeds the server takes the request
  (`RunningServer::on_stop_request`), or the answer is `501 not_implemented`.

### 3.2 Event log

**`GET /v1/events` [R]**

- Filters: `since=<seq>`, `level=info|warn|error` (that level and above), `kind=<kind>[,<kind>]`,
  `federation=`, `federate=<handle>`, `session=<id>`, `host=`.
- Newest first; paginated.

An event:

```json
{ "seq": 17, "time": "...", "level": "info|warn|error", "kind": "federate_joined",
  "message": "federate Waiter (type Waiter) joined Restaurant", "host": "192.168.1.20" | null,
  "session": "5f0c2a9b13d4e877" | null, "federation": "Restaurant" | null, "federate": { "handle": 2, "name": "Waiter" } | null,
  "details": { ... } , "hint": "..." | null }
```

**`GET /v1/events/{seq}` [R]** returns one event. **`GET /v1/events/stream` [R]** streams them live.

Kinds, with their `details`:

| Kind | Level | `details` |
| --- | --- | --- |
| `server_started`, `server_stopping` | info | `{version, listeners}` |
| `session_opened` | info | `{transport, peer}` |
| `session_closed` | info | `{reason}` |
| `session_inactive` | warn | `{silent_seconds}`: no heartbeat within `RTI_TIMEOUT_HEART` |
| `session_resumed` | info | `{}` |
| `session_lost` | warn | `{cause}` |
| `connect_refused` | warn | `{reason}`: authorization refused, unsupported protocol version… |
| `tls_handshake_failed`, `protocol_error` | warn | `{peer, error}` |
| `federation_created` | info | `{time_representation, modules: [designator]}` |
| `federation_destroyed` | info | `{}` |
| `federate_joined` | info | `{federate_type, join_milliseconds}` |
| `federate_resigned` | info | `{resign_action, by_rti: bool, by_admin: bool}` |
| `federate_lost` | warn | `{cause}` |
| `fom_url_read` | info | `{urls}` |
| `fom_url_failed` | warn | `{url, error}` |
| `save_requested`, `save_completed`, `save_failed`, `restore_requested`, `restore_completed`, `restore_failed` | info, or warn for the failures | `{label, reason?}` |
| `service_exception` | warn | `{service, exception, message}`, with `hint` set |
| `diagnostic_report` | info | `{report}` (the report of `diagnose-join`) |
| `log_filter_changed` | info | `{filter}` |
| `admin_action` | info | `{action, target, role}`: every successful admin action; `federation`, `federate` and `session` name what it acted on, `null` for the server itself |

- When `event_log_directory` is set, every event is also written as one JSON line to
  `events-<start time>-<n>.jsonl`, with rotation by `event_log_max_file_size_mb` and `event_log_files_to_keep`.

### 3.3 Sessions

**`GET /v1/sessions` [R]**

- Filters: `host=`, `federation=`.

```json
{ "id": "5f0c2a9b13d4e877", "transport": "tcp", "peer": "192.168.1.20:53122", "local": "0.0.0.0:15164",
  "state": "active|inactive|resuming|closing", "opened_at": "...", "last_activity_at": "...",
  "connected": true, "federate": { "federation": "Restaurant", "handle": 2, "name": "Waiter" } | null }
```

**`GET /v1/sessions/{id}` [R]** returns the same record, plus:

```json
{ "counters": { "messages_in": 100, "messages_out": 200, "bytes_in": 5000, "bytes_out": 9000,
                "calls": 50, "callbacks": 120, "callback_responses": 120,
                "heartbeats_in": 10, "heartbeat_responses_out": 10, "resumes": 0 },
  "queue": { "callbacks_waiting": 0, "bytes_waiting": 0, "callbacks_awaiting_response": 0 },
  "configuration": { "configuration_name": "", "rti_address": "", "additional_settings": "",
                     "credentials_type": "HLAplainTextPassword" | null } | null }
```

- The data of credentials is never shown.
- The RTI never sends heartbeats of its own (12.13.4.5.3); `heartbeat_responses_out` counts its answers.

**`DELETE /v1/sessions/{id}` [A]**

- Ends the session as `RTI_TIMEOUT_PURGE` would: a federate still joined is lost (`federate_lost`, `HLAreportFederateLost`).
- Answers `{"closed": true}`.

### 3.4 Federations

**`GET /v1/federations` [R]**

```json
{ "name": "Restaurant", "time_representation": "HLAinteger64Time", "federates": 3,
  "created_at": "..." | null, "created_by": { "session": "5f0c2a9b13d4e877", "host": "..." } | null }
```

**`GET /v1/federations/{f}` [R]**

```json
{ "name": "Restaurant", "time_representation": "HLAinteger64Time", "hla_version": "1516-2025",
  "created_at": "...", "created_by": {...}, "mim": "designator",
  "modules": 3, "extended_merge": false | null,
  "switches": { "auto_provide": false, "advisories_use_known_class": true,
                "delay_subscription_evaluation": false, "non_regulated_grant": false, "allow_relaxed_ddm": false },
  "automatic_resign_action": "cancel_then_delete_then_divest",
  "federates": [ { "handle": 1, "name": "Waiter", "type": "Waiter", "host": "192.168.1.20", "transport": "tcp" } ],
  "save": { "in_progress": null | { "label": "...", "state": "..." },
            "last": { "label": "...", "time": "10" } | null, "next": { "label": "...", "time": "20" } | null },
  "restore": { "in_progress": null | { "label": "...", "state": "..." } },
  "sync_points": 2, "objects": 15 }
```

- `extended_merge` is `null` until it is defined against 1516.2-2025, clause 7.
- `regions` counts the regions of the federation execution.
- `save` and `restore` carry what the engine knows: `in_progress` adds `time`, `instructed` and `failure`.

**`DELETE /v1/federations/{f}` [A]** destroys the federation.

- Without query parameters, it is Destroy Federation Execution (4.6): with joined federates, the answer is
  `409 federates_currently_joined` with the list.
- With `?force=true&resign_action=<action>`, it resigns every joined federate in handle order with that action
  (as `…/federates/{h}/resign` does), then destroys.
- `resign_action` is mandatory with `force`. Its values: `unconditionally_divest_attributes`, `delete_objects`,
  `cancel_pending_ownership_acquisitions`, `delete_objects_then_divest`, `cancel_then_delete_then_divest`,
  `no_action`.
- Answer: `{"destroyed": true, "resigned": [handles]}`.

**`GET /v1/federations/{f}/fom` [R]**

- The merged FDD as JSON:
  - `object_classes`: a tree of `{handle, name, qualified_name, attributes: [{handle, name, data_type, order, transportation, update_type, update_rate}], children}`;
  - `interaction_classes`: a tree of `{handle, name, qualified_name, parameters: [{handle, name, data_type}], order, transportation, children}`;
  - `dimensions`: `[{handle, name, upper_bound}]`;
  - `transportation_types`, `update_rates`, `switches`, `data_types` (names and kinds).
- With `?format=xml` or `Accept: application/xml`, the merged FDD document (the value of `HLAcurrentFDD`).

**`GET /v1/federations/{f}/fom/modules` [R]**

```json
{ "index": 0, "designator": "...", "brought_by": { "service": "create|join", "federate": 2 | null },
  "is_mim": false, "contributed": true, "bytes": 12345 }
```

- The engine keeps the designators given at the creation and by each joined federate, not which federate
  loaded a module first: `brought_by.federate` is, for `create`, the joined federate on the connection that
  created the federation execution, and for `join` the joined federate with the lowest handle that gave the
  designator; `null` when none qualifies any more.

**`GET /v1/federations/{f}/fom/modules/{index}` [R]** returns the module content as received (XML).

**`GET /v1/federations/{f}/time` [R]**

- One row per joined federate, in handle order. This is enough to draw a time graph.

```json
{ "handle": 1, "name": "Waiter", "regulating": true, "constrained": true,
  "logical_time": "10", "lookahead": "1", "galt": "11" | null, "lits": "12" | null,
  "state": "granted|advancing",
  "request": { "kind": "tar|tara|nmr|nmra|fqr", "time": "12" } | null,
  "grants": 7, "asynchronous_delivery": false,
  "queues": { "receive_order": 0, "timestamp_order": 0 } }
```

**`GET /v1/federations/{f}/sync-points` [R]**

```json
{ "label": "ReadyToRun", "tag": "hex", "registered_by": 1,
  "scope": "federation|federates", "achieved": [1, 2], "pending": [3], "state": "announced|synchronized" }
```

**`GET /v1/federations/{f}/objects` [R]**

- Filters: `class=<handle or qualified name>` (subclasses included), `registered_by=<handle>` or
  `registered_by=rti` (the MOM instances).
- `total` is the instance count.

```json
{ "handle": "101", "name": "HLAobjectInstance101", "class": { "handle": 7, "name": "Food.Drink.Soda" },
  "registered_by": { "handle": 2, "name": "Waiter" } | "rti" }
```

**`GET /v1/federations/{f}/objects/{o}` [R]** returns the same record, plus:

```json
{ "attributes": [ { "handle": 1, "name": "Flavor", "owner": 2 | null,
                    "ownership": "owned|owned_by_rti|unowned|divesting|acquiring",
                    "transportation": "HLAreliable", "order": "Receive",
                    "last_value": { "value": {Value}, "updated_at": "...", "producer": 2,
                                    "timestamp": "10" | null } | null } ],
  "known_by": [ { "federate": 3, "known_class": { "handle": 7, "name": "Food.Drink" } } ] }
```

- `last_value` comes from the last-value cache: the last update that the engine accepted for that attribute.
  It is `null` when the cache is off or has nothing.
- `ownership` is `owned_by_rti` for the attributes of the MOM instances (11.2); `owner` is then `null`.
- The cache keeps at most `last_values` entries (instance attributes); when it is full, the entry updated
  longest ago goes. The entries of an instance go when Delete Object Instance deletes it, those of a
  federation execution when it is destroyed. The values are decoded when they are read.

**`GET /v1/federations/{f}/lost-federates` [R]**

```json
{ "handle": 4, "name": "Cook", "type": "Cook", "host": "...", "lost_at": "...", "cause": "..." }
```

- The history is kept in memory, at most 1000 entries per federation, newest first.

**`POST /v1/federations/{f}/diagnose-join` [R]**

- Returns `{"report": {...}}`, also logged as a `diagnostic_report` event:

```json
{ "federation": "Restaurant", "federation_exists": true, "joined_federates": 3 | null,
  "save_in_progress": null | {...}, "restore_in_progress": null | {...},
  "authorization": { "enabled": true, "authorizer": "HLAauthorizer", "federation_has_own_password": false },
  "reading_fom_urls": [ { "session": "5f0c2a9b13d4e877", "service": "JoinFederationExecution",
                          "urls": ["https://..."], "elapsed_seconds": 2.5 } ],
  "calls_reading_fom_urls_elsewhere": 0,
  "recent_join_exceptions": [ {event} ],
  "findings": [ "the federation save S1 is in progress: a join raises SaveInProgress" ] }
```

- A federation execution that does not exist is not an error: the report says so
  (`federation_exists: false`), which is what a join refused with `FederationExecutionDoesNotExist` needs.

**`GET /v1/federations/{f}/traffic/stream` [R]** streams what federates send, live.

- Filters: `class=<qualified name>` (repeatable; subclasses included), `kind=update,interaction,register,delete`.
- Records:

```json
{ "seq": 1, "kind": "update", "time": "...", "federate": 2, "object": "101",
  "class": "Food.Drink.Soda", "timestamp": "10" | null, "tag": "hex",
  "values": { "Flavor": {Value} } }
{ "kind": "interaction", "class": "CustomerTransactions.FoodServed", "federate": 2,
  "parameters": { "TimelinessOk": {Value} }, "timestamp": null, "tag": "hex" }
{ "kind": "register", "object": "101", "name": "...", "class": "...", "federate": 2 }
{ "kind": "delete", "object": "101", "federate": 2, "timestamp": null }
```

- Records come from the calls the engine accepted (Update Attribute Values, Send Interaction, Register,
  Delete), taken after the call returns, and only while a stream reads them.
- Class names are qualified from the root (`HLAobjectRoot.Food.Drink.Soda`), as everywhere in the API;
  `class=` takes them with or without the root. Every record also carries `federation`.
- The traffic is not kept: the stream takes no `since`.
- This replaces the old observer federate of `microrti-cli monitor`.

### 3.5 Federates

The paths below are relative to `/v1/federations/{f}/federates`.

**`GET …` [R]**

```json
{ "handle": 2, "name": "Waiter", "type": "Waiter", "host": "192.168.1.20", "session": "5f0c2a9b13d4e877",
  "joined_at": "...", "regulating": false, "constrained": false }
```

**`GET …/{h}` [R]** returns the list record, plus:
- `peer`, `transport`;
- `modules`: the designators it brought;
- `counters`: the MOM counters, as numbers:
  - `updates_sent`, `reflections_received`, `interactions_sent`, `interactions_received`;
  - `directed_interactions_sent`, `directed_interactions_received`;
  - `objects_registered`, `objects_discovered`, `objects_updated`, `objects_reflected`, `objects_deleted`,
    `objects_removed`;
- `time`: the row of `/time`;
- `switches`: `convey_region_designator_sets`, `service_reporting`, `exception_reporting`,
  `send_service_reports_to_file`, `attribute_scope_advisory`, `attribute_relevance_advisory`,
  `object_class_relevance_advisory`, `interaction_relevance_advisory`, `automatic_resign_action`,
  `asynchronous_delivery` (HLA 4 has no Convey Producing Federate switch);
- `federate_state`;
- `save_state`, `restore_state`;
- `sync_points`: `[{label, status}]`.

**`GET …/{h}/declarations` [R]**

- `?scope=user|mom|all` (default `all`).
- Shape:

```json
{ "object_classes": [ { "class": {handle,name}, "attribute": {handle,name},
                        "published": true, "subscribed": "active|passive|null",
                        "order": "...", "transportation": "...", "update_rate": "..." | null } ],
  "interaction_classes": [ { "class": {handle,name}, "published": true, "subscribed": "active|passive|null",
                             "order": "...", "transportation": "..." } ],
  "directed_interactions": [ { "object_class": {...}, "interaction_class": {...}, "published": true, "subscribed": true } ] }
```

**`GET …/{h}/ddm` [R]**

```json
{ "regions": [ { "handle": "5", "extents": [ { "dimension": {handle,name}, "lower": 0, "upper": 10 } ] } ],
  "object_subscriptions": [ { "class": {...}, "attribute": {...}, "region": "5" | null, "update_rate": null, "mode": "active|passive" } ],
  "interaction_subscriptions": [ { "class": {...}, "region": "5" | null, "mode": "active|passive" } ],
  "update_associations": [ { "object": "101", "attribute": {...}, "region": "5" } ] }
```

**`GET …/{h}/known-objects` [R]**

- Paginated; `total` is the count.

```json
{ "handle": "101", "name": "...", "registered_class": {...}, "known_class": {...}, "owned_attributes": [ {handle,name} ] }
```

**`GET …/{h}/performance` [R]**

- Measured by the server. Each `windows` entry holds averages over 1 s, 10 s and 60 s. Rates are rounded to
  the hundredth, times in milliseconds to the thousandth (the microsecond).

```json
{ "windows": { "1s": { "calls_per_second": 0, "callbacks_per_second": 0,
                       "callback_response_ms_avg": 0 | null, "callback_response_ms_max": 0 | null,
                       "queue_ms_avg": 0 | null, "queue_ms_max": 0 | null }, "10s": {...}, "60s": {...} },
  "queue": { "callbacks_waiting": 0, "callbacks_awaiting_response": 0 },
  "totals": { "calls": 50, "callbacks": 120, "exceptions": 1 },
  "status": { "connection": "ok|inactive", "performance": "ok|warn", "reason": "..." | null } }
```

- `performance` is `warn` when callbacks have waited for more than 1 s on average over 10 s, or when more than
  1000 wait.

**`GET …/{h}/exceptions` [R]**

- The last 100 exceptions raised to this federate's calls, newest first.

```json
{ "time": "...", "service": "UpdateAttributeValues", "exception": "AttributeNotOwned", "message": "...", "hint": "..." }
```

- Hints come from a table of the server keyed by exception kind (for example, for `AttributeNotOwned`: check
  ownership with `federation object`).

**`GET …/{h}/trace` [R]** and **`PUT …/{h}/trace` [A]**

- The `PUT` takes and returns the configuration:

```json
{ "enabled": true, "services": ["UpdateAttributeValues", "group:time_management"] | [],
  "callbacks": true, "destination": "stream|file|both",
  "file": { "directory": "traces", "files_to_keep": 10, "max_file_size_mb": 100 } }
```

- An empty `services` means every service.
- Groups: `federation_management`, `declaration_management`, `object_management`, `ownership_management`,
  `time_management`, `ddm`, `support_services`, written `group:<name>`. Groups select calls; callbacks are
  selected by name (`ReflectAttributeValues`), or all of them with an empty `services`.
- Missing fields take their default: off, every service, callbacks, `stream`, and for `file` the
  `trace_directory` of the RID, 10 files, 100 MiB. `GET` returns the configuration with these filled in.
- `file` writes `trace-<federation>-<handle>-<start time>-<n>.jsonl` with rotation; `stream` feeds the
  stream only; `both` does both.

**`GET …/{h}/trace/stream` [R]**

```json
{ "seq": 1, "time": "...", "federate": 2, "direction": "call|callback", "service": "UpdateAttributeValues",
  "arguments": {...}, "result": {...} | null, "exception": { "kind": "...", "message": "..." } | null,
  "duration_us": 120 | null }
```

- `arguments` and `result` render the request and response messages as JSON. Handles carry their names where
  the engine knows them. Attribute and parameter values are `Value` objects.
- Every record also carries `federation` and `kind` (the same as `direction`).
- The structured form covers the services that carry data: Update Attribute Values, Send Interaction,
  Register Object Instance and Delete Object Instance, and the callbacks Discover Object Instance, Reflect
  Attribute Values, Receive Interaction and Remove Object Instance, each with its timed variant. The others
  are `{"debug": "<the protobuf message>"}`: complete and readable, but not a stable schema.
- The service captures a traced call into a bounded queue; a trace record lost to a busy disk or thread is
  counted, never waited for.
- Trace files hold the same records, one per line.

**`POST …/{h}/resign` [A]**

- Body: `{"resign_action": "<action>"}`; the action is mandatory.
- Resign Federation Execution (4.12) on behalf of the federate, through the path of the MOM interaction
  `HLAresignFederationExecution`. Its session stays connected.
- The federate is told with Federate Resigned (4.13), reason `resigned by the administrator of the RTI`. A
  federate that drops this callback learns it at its next call, from `FederateNotExecutionMember`.
- Answer: `{"resigned": true}`.

## 4. microrti-cli

### 4.1 Conventions

- `microrti-cli` is a client of this API. It never joins a federation.
  - `ping --fedpro` opens one Federate Protocol session, connects and disconnects, without joining.
  - `send` is removed.
  - `monitor` is replaced by `federation watch`.
- **Global options.**
  - `--rti URL`: the admin API. Default `http://127.0.0.1:15170`; environment `MICRORTI_RTI`.
  - `--token-file FILE`: environment `MICRORTI_TOKEN`.
  - `--json`: environment `MICRORTI_CLI_FORMAT=json`. JSON output is the API `data`, unchanged; a stream prints
    one record per line.
  - `--timeout SECONDS`: default 10.
  - TLS options: `--tls-trust-anchors FILE`, `--tls-insecure` for self-signed certificates on test benches.
- **Text output.** Aligned tables for lists, `key: value` blocks for records.
- **Exit codes.**

  | Code | Meaning |
  | --- | --- |
  | 0 | success |
  | 1 | failure |
  | 2 | bad command line |
  | 3 | not found |
  | 4 | refused: `unauthenticated`, `forbidden`, `origin_not_allowed` |
  | 5 | RTI unreachable, or the connection broke |
  | 6 | conflict: `federates_currently_joined`, `conflict` |

- **Errors.** On the standard error, one line `microrti-cli: <message>`, then `hint: <hint>` when there is one.
  With `--json`, the API error object goes to the standard error instead.
- **No prompts.** Destructive actions refuse to run without `--yes`.
- **Bounded streams.** `--follow`, with `--seconds N`, `--count N` (records), or both. Without a bound, a stream
  runs until Ctrl-C.
- **Self-description.**
  - `microrti-cli describe` prints, as JSON, the command tree (every command, argument and option, with its
    help) and the API's `openapi.json`.
  - `microrti-cli api METHOD PATH [--data JSON|@file]` calls any operation and prints the response.
- **Update notice.** It keeps its current behaviour.

### 4.2 Commands

| Command | API |
| --- | --- |
| `server info` | `GET /v1/server` |
| `server settings` | `GET /v1/server/settings` |
| `server env` | `GET /v1/server/environment` |
| `server auth` | `GET /v1/server/authorization` |
| `server log FILTER` | `PUT /v1/server/log` |
| `server dump` | `GET /v1/server/dump` |
| `server shutdown --yes [--grace SECONDS]` | `POST /v1/server/shutdown` |
| `health` | `GET /healthz` (exit 0 or 5) |
| `events [--level L] [--kind K]… [--federation F] [--federate H] [--session ID] [--host H] [--limit N] [--follow…]` | `/v1/events`, `/v1/events/stream` |
| `events show SEQ` | `GET /v1/events/{seq}` |
| `sessions list [--host H] [--federation F]` | `GET /v1/sessions` |
| `sessions show ID` | `GET /v1/sessions/{id}` |
| `sessions close ID --yes` | `DELETE /v1/sessions/{id}` |
| `federations list` | `GET /v1/federations` |
| `federation show F` | `GET /v1/federations/{f}` |
| `federation destroy F --yes [--force --resign-action A]` | `DELETE /v1/federations/{f}` |
| `federation fom F [--xml] [--out FILE]` | `GET …/fom` |
| `federation modules F` | `GET …/fom/modules` |
| `federation module F INDEX [--out FILE]` | `GET …/fom/modules/{i}` |
| `federation time F [--follow --interval SECONDS]` | `GET …/time`, polled |
| `federation sync-points F` | `GET …/sync-points` |
| `federation objects F [--class C] [--registered-by H\|rti] [--limit N]` | `GET …/objects` |
| `federation object F O` | `GET …/objects/{o}` (values shown decoded) |
| `federation lost F` | `GET …/lost-federates` |
| `federation diagnose-join F` | `POST …/diagnose-join` |
| `federation watch F [--class C]… [--kind K]… [--seconds N] [--count N]` | `GET …/traffic/stream` |
| `federates list F` | `GET …/federates` |
| `federate show F H` | `GET …/federates/{h}` |
| `federate declarations F H [--scope user\|mom\|all]` | `…/declarations` |
| `federate ddm F H` | `…/ddm` |
| `federate objects F H` | `…/known-objects` |
| `federate perf F H [--follow --interval SECONDS]` | `…/performance` |
| `federate exceptions F H` | `…/exceptions` |
| `federate trace F H [--services S]… [--no-callbacks] [--to stream\|file\|both] [--off] [--seconds N] [--count N]` | `PUT …/trace`, then `…/trace/stream` when the destination is a stream |
| `federate resign F H --resign-action A --yes` | `POST …/resign` |
| `ping [--count N] [--fedpro ADDRESS]` | `GET /healthz` and `GET /v1/server`; with `--fedpro`, one Federate Protocol session per count |
| `api METHOD PATH [--data …]` | any operation |
| `describe` | command tree and `openapi.json` |

- `H` is a federate handle or, with `--by-name`, a federate name.
- `C` is a class handle or qualified name.

## 5. What the implementation settled

- `GET /v1/federations/{f}/time` and the other lists that follow an order of their own (modules, sync points,
  lost federates, exceptions) are paginated by position; the others by handle, name or sequence number.
- `GET /v1/sessions/{id}` adds `messages_waiting` to `queue`.
- `service_exception` events: at most one per session, service and exception every 10 s; `details.count`
  says how many failures it stands for. Every exception of a joined federate is kept in
  `…/federates/{h}/exceptions` all the same.
- `session_opened.details` adds the transport; `fom_url_failed.details` carries `url` (when the call named
  one), `urls` and `error`, the message the federate received (never the full message of the log, which
  may quote a module read by URL); `federate_resigned` by the administrator has `by_rti` and `by_admin`.
- `GET /v1/server/dump` follows the views of the engine (`federate_type` in `identity`), completed with the
  detail of each federate and of each session as the API shows them.
- `trace_directory`, like every path of the RID file, is relative to the directory of the file; its default
  `traces` is relative to the working directory.
- The server name is the RID key `name`; the RID refuses unknown keys in `[admin]`, the two forms of one token,
  equal reader and admin tokens, and tokens with characters an HTTP header cannot carry.
- `microrti-cli`: an answer `400` exits with status 2 (the command line asked for something the API refuses);
  `MICRORTI_TOKEN` holds the token itself, and `--token-file` wins over it; `server shutdown` and `describe`
  accept the answers with or without an envelope; `--json` of an XML document prints `{"fom": "..."}` or
  `{"module": "..."}`; `events --follow` also filters on its side.

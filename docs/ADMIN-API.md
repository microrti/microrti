# MicroRTI administration API, version 1

The HTTP administration API of the MicroRTI server, and `microrti-cli`, its client. The server serves it
when its RID has an `[admin]` table with `listen` (`crates/microrti/microrti.example.toml` documents every
key). Its schema is protobuf: the package `microrti.admin.v1` in
`crates/microrti-admin-proto/proto/microrti/admin/v1/`, which every document of the API follows as
ProtoJSON (2.3). `GET /v1/openapi.json` describes every operation of a running server with the JSON
Schemas of these messages. Clause numbers refer to IEEE Std 1516.1-2025. Section 5 lists what the
implementation settled beyond the first version of this document.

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
   - JSON everywhere, a schema of record (protobuf, served as ProtoJSON), deterministic order.
   - Coded errors with a hint.
   - Cursor pagination, and streams bounded by time or count.

## 2. Access

### 2.1 Listener

The listener is off by default. It is configured in the RID:

```toml
[admin]
listen = "127.0.0.1:15170"          # "http://IP:PORT" or "https://IP:PORT"; a bare IP:PORT is http
reader_token_file = "reader.token"  # or reader_token_env = "VARIABLE"
admin_token_file = "admin.token"    # or admin_token_env = "VARIABLE"; neither token: one is generated (2.2)
allowed_origins = []                # browser origins allowed to call the API
last_values = 100000                # attribute values kept (0 = no last-value cache)
event_log_capacity = 10000          # events kept in memory
event_log_directory = ""            # empty: no event files; else JSON lines with rotation
event_log_files_to_keep = 10
event_log_max_file_size_mb = 100
trace_directory = "traces"          # the only directory traces are written in (relative to the working directory)
page = true                         # the administration page, at the root of the listener (2.4)
```

Command-line overrides: `--admin-listen`, `--admin-token-file`, `--admin-reader-token-file`.

- `https` uses the certificate of the `tls` and `wss` listeners (`tls_certificate_chain`, `tls_private_key`, or
  `tls_self_signed`). An `http` listener that other hosts reach starts with a warning in the log: the tokens
  travel in clear.
- `RtiServer` serves the API too, so a program that embeds the server gets it.
- The listener appears in `GET /v1/server` and in `RunningServer::listeners()` as transport `admin` (or
  `admin-tls`).

### 2.2 Authentication and roles

- **Tokens.** A request carries `Authorization: Bearer <token>`.
  - The reader token grants the role `reader`: every `GET` and every stream.
  - The admin token grants `admin`: everything, actions included.
  - A page token (2.4) grants the role of whoever signed in to the page.
  - Tokens are compared in constant time and never logged.
  - Every request needs a token, except `GET /healthz`, which answers `{"status":"ok"}`, the files of the
    administration page, which hold no data, and `POST /v1/page/token`, which wants a ticket (2.4). A missing
    or wrong token gives `401 unauthenticated`; a valid token with too low a role gives `403 forbidden`.
- **Generated token.** When the settings give no token, neither the reader's nor the admin's, the server
  generates an admin token at each start: 64 hexadecimal digits, 256 random bits.
  - It leaves it, with a line end, in the file `admin-<address>-<port>.token`
    (`admin-127.0.0.1-15170.token`, `admin-__1-15170.token` for `[::1]:15170`). On Linux the name of the
    host comes next (`admin-127.0.0.1-15170-kitchen.token`): hosts that share a home directory each have a
    `127.0.0.1`, and the token of one is not for what listens on another. The directory is
    `.microrti/tokens` in the home directory of its user (`microrti\tokens` in the local application data on
    Windows), or the one that the environment variable `MICRORTI_TOKEN_DIRECTORY` names.
  - Only that user can read it: the file has the mode `0600`, and the directory `0700` when the server
    creates it. The server leaves the rights of a directory that exists as they are, and does not start
    when that directory belongs to another user or when other users can write in it.
  - The file is there before the server says that it listens, its path is in the log, and it is removed when
    the server stops. `microrti-cli` finds it by itself; any other client reads it. With curl, off the
    command line, which every user of the host sees:
    `printf 'Authorization: Bearer %s' "$(cat FILE)" | curl -H @- http://127.0.0.1:15170/v1/server`.
  - A program that embeds the server has its path in `RunningServer::admin_token_file()`.
  - The listener must be on a loopback address. An address other hosts reach, without a token in the
    settings, is a startup error; so is a file that cannot be written.
  - A system service or a container often runs as a user without a home directory, or without the right to
    write in it: the server does not start there until it is given a token (`admin_token_file`,
    `admin_token_env`) or, in `MICRORTI_TOKEN_DIRECTORY`, a directory of that user. For systemd,
    `RuntimeDirectory=microrti` with `Environment=MICRORTI_TOKEN_DIRECTORY=/run/microrti`. The loopback
    address of a container is its own: reached from outside, the API listens on another address, with a
    token.
- **Hosts.** A listener on a loopback address answers a request only when the host it asks for (the target
  of the request when it is a whole URI, else `Host`) is an IP address, `localhost`, or the host of one of
  `allowed_origins` (a reverse proxy); otherwise, on every path, `403 host_not_allowed`. A web page whose
  name is made to lead to this host (DNS rebinding) thus reaches nothing. A request that names no host
  passes: it does not come from a browser.
- **Browsers.** A request with an `Origin` header is refused with `403 origin_not_allowed`, unless its value
  is in `allowed_origins` or is the origin of the API itself: the scheme of the listener and the host the
  request asks for, to the letter. Requests without `Origin` (curl, the CLI) pass. No cookies are used, so
  there is no CSRF.

### 2.3 Common rules

- **Base path.** Everything is under `/v1`, except `/healthz` and the administration page (2.4).
- **Format: ProtoJSON.** Every JSON document, request bodies included, is ProtoJSON (the JSON mapping of
  protobuf) of a message of the schema `microrti.admin.v1`; the message is named below for each resource.
  The server writes it with two options of the ProtoJSON writer, which every ProtoJSON reader accepts:
  - the field names of the schema (`logical_time`), not their lowerCamelCase form;
  - every field without presence, even at its default: `0`, `false`, `""`, `[]`, `{}`.
  - A field with presence (a message, an `optional` field, a member of a `oneof`) is **absent** when it
    has no value; the server never writes `null`.
  - Integers of 64 bits (`int64`, `uint64`) are strings of decimal digits; integers of 32 bits are numbers.
  - Enumerations are the names of their values, in lower case (`granted`, `cancel_then_delete_then_divest`).
  - Octets are lowercase hexadecimal strings (`tag`, `raw`), not base64.
  - Request bodies are read as ProtoJSON too: field names of the schema or lowerCamelCase, integers of 64 bits
    as numbers or strings, unknown fields refused.
  - XML documents (the FDD, the FOM modules) stay XML.
- **Envelope.** Every JSON response but `/healthz`, the OpenAPI document, the errors and the streams is a
  `…Response` message: `{"as_of": "...", "revision": "42", "data": {...}}`.
  - `as_of` is the RFC 3339 UTC timestamp of the snapshot; `revision` grows with every engine call, tick and
    session end.
  - A list is a `…Page` under `data`: `{"items": [...], "next_cursor": "opaque", "total": n}`; `next_cursor`
    is absent on the last page.
- **Pagination.** Every list takes `?limit=` (default 100, from 1 to 1000) and `?cursor=` (the `next_cursor`
  of the previous page). `total` counts what the filters keep, whatever the page.
- **Parameters.** A query parameter an operation does not know is refused (`400 invalid_parameter`), so that a
  misspelt filter is not silently ignored.
- **Errors.** Status and the message `ErrorBody`: `{"error": {"code": "snake_case", "message": "...",
  "hint": "...", "command": "..."}}`.
  - `hint` says what to do about it, and `command` is the command of `microrti-cli` that does it or tells more;
    each is absent when there is none. The capitals of a command (`F`, `H`) are for its reader to replace: the
    server never puts there a name that comes from a federate, since the line is made to be pasted.

  | Code | Status |
  | --- | --- |
  | `bad_request`, `invalid_parameter` | 400 |
  | `unauthenticated` | 401 |
  | `forbidden`, `origin_not_allowed`, `host_not_allowed` | 403 |
  | `not_found`, `federation_not_found`, `federate_not_found`, `object_not_found`, `session_not_found`, `event_not_found`, `module_not_found`, `trace_rule_not_found` | 404 |
  | `method_not_allowed` (the path exists, not with this method) | 405 |
  | `payload_too_large` (a body above 64 KiB) | 413 |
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
    64 bits (object instances, regions) are strings of decimal digits, `"9223372036854775808"`: MOM object
    instances have handles from 2^63 on. Paths take the same digits.
- **Exact numbers.** Integers of 64 bits are strings, so that a reader that holds numbers as doubles
  (JavaScript, exact up to 2^53) loses nothing; this covers handles, logical times, counters, sequence
  numbers and the revision. Floating-point numbers are numbers, written exactly.
- **Known issue: floating-point values that are not finite.** ProtoJSON writes them as `"NaN"`,
  `"Infinity"` and `"-Infinity"`, but pbjson 0.9, the ProtoJSON writer of the server, writes `null`
  ([influxdata/pbjson#106](https://github.com/influxdata/pbjson/issues/106); a fix is proposed in
  [#165](https://github.com/influxdata/pbjson/pull/165)). Until a release of pbjson has the fix, such a value
  of an attribute, a parameter or an `HLAfloat64Time` comes out as `null`.
- **Logical time.** The message `LogicalTime`: `{"integer": "10"}` for `HLAinteger64Time` (and its
  intervals), `{"float": 10.5}` for `HLAfloat64Time`. The field is absent for an undefined or infinite bound
  (for example GALT when no federate is regulating). The representation is given once per federation, as
  `time_representation`.
- **Values (attribute or parameter octets).** The message `Value`:
  - `raw`: the octets in lowercase hex;
  - `decoded`: the message `HlaValue`, the value decoded by the FOM data type; absent when it is not decoded.
    One member per kind of value: `boolean`, `int32`, `uint32`, `int64`, `uint64`, `float`, `octet`,
    `character`, `text`, `bytes` (hex), `enumerator` (`{name, <number>}`), `array` (`{items}`), `record`
    (`{fields: [{name, value}]}`, in the order of the data type), `variant` (`{discriminant, alternative,
    value}`), `handle` (hex) and `raw` (hex). The data type gives an integer its member, never the number:
    a basic representation of 32 bits or less is `int32` or `uint32`, a number (`{"int32": 7}`); one of 33
    to 64 bits is `int64` or `uint64`, a string (`{"int64": "7"}` for an `HLAinteger64BE` that holds 7).
    The number of an enumerator follows the representation of its data type the same way:
    `{"enumerator": {"name": "Cola", "int32": 101}}`;
  - `error`: why it is not decoded; absent when it is.

  The decoded values of one response share one budget of 4 MiB of memory in the server: those of one
  object (`GET …/objects/{o}`), of every object of every federation execution in `GET /v1/server/dump`, of
  one record of traffic or of a trace (each record of a stream is a response of its own here): the FOM modules, which federates supply, decide what a value decodes
  into, and a few octets per attribute could otherwise make a response of hundreds of megabytes. Each
  value is decoded in turn, in the order of the response, and counted before it is allocated; a value
  that would go past what is left is not decoded and says `not decoded: the decoded values of one
  response take 4194304 octets of memory at most, and this one would go past what is left (its octets are
  in raw)` in `error`, as every value after the budget is spent does; `raw` is always there. The decoded
  part of a response is then at most about 24 MiB of JSON (six octets per octet of memory, for texts made
  of control characters), plus `raw`, twice the octets of the values. One value alone also stays within
  what the codec allows it (4 MiB plus 512 octets per octet of the value).
- **Rate limit.** At most 50 requests per second per client address and kind of request; above that,
  `429 rate_limited`. Three kinds are counted apart:
  - those for the administration page (its files and `POST /v1/page/token`), unless the browser says that a
    page of another site sent them (`Sec-Fetch-Site`) and they are not an address that was opened
    (`Sec-Fetch-Dest: document`): whoever took a ticket cannot keep the browser it was for from presenting it
    by using up the rest;
  - the others with an `Authorization` header;
  - the others without: a web page, which cannot send that header, does not use up what the operator of the
    same host may ask for.
- **Texts.** The standard sets no limit to the names, labels and tags that federates choose, and the engine
  takes them whole. What the server keeps for an administrator has one: every text of an event, and of a lost
  federate or a raised exception, is cut at 1 KiB, ending with `…`; a list of texts in the details of an event
  keeps 64 of them and says how many more there were; the `debug` of a trace record and the message of its
  exception are cut at 4 KiB; each field of a line of the log at 1 KiB. The name of a federation execution or
  of a federate cut that way goes on after the `…` with `#` and 32 hexadecimal digits of the SHA-256 of the
  whole name: two names that begin with the same kibibyte stay apart. A shorter name that already ends that
  way (`…#` and 32 lowercase hexadecimal digits) gets a fingerprint of its own the same way, so that no name
  is shown as another one. A filter of the event log on a name finds the events of the federation execution
  of that whole name, and those that show that very name: a text that is the whole name of one federation
  execution and the name shown for another finds both.
- **Streams.**
  - Server-Sent Events by default: `id: <seq>`, `event: <kind>`, `data: <json>`.
  - With `Accept: application/x-ndjson`: one JSON object per line, each with `seq` and `kind`.
  - A quiet Server-Sent Events stream sends a comment line every 15 s, so that proxies keep it open.
  - A stream starts from now, or from `?since=<seq>` (or `Last-Event-ID`) when the records are still buffered.
  - Records lost to a slow reader are reported as the message `Dropped`: `{"kind": "dropped", "count": "n"}`.
  - `?max_seconds=` and `?max_records=` end the stream from the server side.
- **Self-description.** `GET /v1/openapi.json` (role `reader`) returns an OpenAPI 3.1 document of the whole
  API. Its schemas are generated from the `.proto` files, comments included, in their ProtoJSON form: a
  field without presence is required, an integer of 64 bits a string with a pattern of digits.

### 2.4 The administration page

The listener serves a page for a browser at its root, `http://127.0.0.1:15170/`, unless the RID has
`page = false`. `microrti-cli page` opens it, signed in.

- **Files.** `/`, `/ui/app.css`, `/ui/app.js` and `/ui/icon.svg`, part of the server. They go to whoever asks,
  without a token, since they hold no data: the page shows what it reads from this API with the token of its
  user, and does nothing that the API does not do.
- **What it may reach.** Its own files and the API of its own origin, nothing else: its
  `Content-Security-Policy` says so, no other page can show it in a frame or keep a window on it, and
  addresses never leave it (`Referrer-Policy: no-referrer`). It is asked for again each time
  (`Cache-Control: no-cache`), so that it is always the one of the server that runs.
- **Signing in.** Whoever has a token gives the page another one, which is good for less:
  1. `microrti-cli page` asks for a ticket with its token, and opens `http://127.0.0.1:15170/#ticket=<ticket>`.
     What comes after `#` is not sent to the server, and the page takes it off the address.
  2. The page exchanges the ticket for a page token, which has the role of the caller of the first step.

  So the token that `microrti-cli` uses is never in an address, in the history of a browser or on a command
  line. Without a ticket, the page asks its user for a token.

**`POST /v1/page/ticket` [R]** — `PageTicket`

```json
{ "ticket": "64 hexadecimal digits", "expires_at": "..." }
```

- A ticket is good once, for 60 seconds.

**`POST /v1/page/token`**, without a token — body `PageTokenRequest`, `{"ticket": "..."}`; answer `PageToken`

```json
{ "token": "64 hexadecimal digits", "role": "reader|admin", "expires_at": "..." }
```

- The page token goes in `Authorization: Bearer` as the others do. It is good for 12 hours, or until the
  server stops. One that comes from a ticket that was asked for with a page token ends with that one: a page
  token cannot be made to last.
- A ticket that is unknown or too old is `401 unauthenticated`, and an `access_refused` event.
- **A ticket presented again withdraws what it gave**, as an authorization code of OAuth does (RFC 6749,
  4.1.2). While the browser starts, the ticket may be on its command line, which the other users of the host
  can read: one of them may be the first to present it. So, within the 60 seconds of the ticket and for as
  long as the token it gave is good, presenting it again ends that token at once, and with it the tokens and
  tickets that came of it and the streams that any of them reads. The answer is `401 unauthenticated`, whose
  message says so, and the event an `access_refused` whose `reason` is `ticket_reused`. Of two requests that
  present a ticket at once, one gets a token, and the other ends it. Whoever was signed in runs
  `microrti-cli page` again.
- The server keeps the HMAC-SHA-256 of tickets and page tokens, in memory, never their text; at most 8 tickets
  and 32 page tokens of each role, the oldest of the same role going first.
- The page of another origin can neither ask for a ticket nor exchange one, unless the origin is in
  `allowed_origins` (2.2).
- With `page = false`, both answer `404 not_found`.
- On macOS, where every user sees the arguments of every program, `microrti-cli page` has the browser open a
  file that only its user reads (`page-….html` in the directory of the token files, 2.2), which sends it to the
  address and is removed five seconds later. On Windows, which does not show the arguments of the programs of
  others, and on Linux, where a confined browser (a snap) could not read such a file, the browser gets the
  address: there it may be on its command line while it starts. `microrti-cli page --print` writes the
  address, to be pasted in the browser.

**`DELETE /v1/page/token` [R]** — `PageTokenEnded`, `{"ended": true}`: signs out. The page token of the
request ends, with the streams it reads. `{"ended": false}` for any other token, which stays good. A page token
also ends its streams when its time is up, or when it goes to make room for another.

## 3. Resources

Role in brackets: `R` reader, `A` admin.

### 3.1 Server

**`GET /v1/server` [R]** — `Server`

```json
{ "name": "microrti", "version": "0.7.0", "commit": "abc1234",
  "started_at": "...", "uptime_seconds": 12.5,
  "listeners": [ { "transport": "tcp|tls|ws|wss|admin|admin-tls", "endpoint": "tcp://127.0.0.1:15164" } ],
  "authorization": { "enabled": false, "authorizer": "HLAauthorizer" },
  "counts": { "sessions": 3, "connected": 2, "federates": 2, "federations": 1 },
  "totals": { "sessions_opened": "10", "sessions_lost": "1", "calls": "1234", "callbacks": "2345" },
  "log_level": "info",
  "license": "Apache-2.0" }
```

- `commit` is absent when the build does not know it.

- `name` comes from a new RID setting `name` (default `"microrti"`).

**`GET /v1/caller` [R]** — `Caller`, `{"role": "reader|admin"}`: what the token of the request may do.

**`GET /v1/overview` [R]** — `Overview`: what to look at first, in one answer and of one moment.

```json
{ "counts": { "sessions": 3, "connected": 2, "federates": 2, "federations": 1 },
  "federations": [ {
    "federation": { "name": "Restaurant", "time_representation": "HLAinteger64Time", "federates": 2 },
    "time": [ {TimeRow} ],
    "sync_points": [ {SyncPoint} ],
    "save": {SaveInProgress}, "restore": {RestoreInProgress},
    "lost_federates": 1,
    "load": [ { "handle": 2, "calls_per_second": 12.5, "callbacks_per_second": 40.0,
                "callback_response_ms_avg": 0.2, "callbacks_waiting": "0",
                "status": { "connection": "ok", "performance": "ok" } } ] } ] }
```

- Federation executions in the order of their names. `time`, `sync_points`, `save`, `restore` and
  `lost_federates` are as in the resources of the federation execution (3.4); `sync_points` only has those
  that federates have not reached yet, and `save` and `restore` are absent when there is none in progress.
- `load` is the essence of the performance of each joined federate (3.5), in the order of `time`: the rates and
  the response time over the last 10 seconds. `callback_response_ms_avg` is absent without a measure,
  `callbacks_waiting` once the session layer no longer knows the session.
- It costs one snapshot, whatever the number of federates, and no list of objects.

**`GET /v1/server/settings` [R]** — `Settings`

```json
{ "rid_file": "/path/microrti.toml",
  "settings": [ { "key": "rti_timeout_heart", "value": { "number": 180.0 },
                  "source": "default|rid|environment|command_line|api", "runtime_changeable": false } ] }
```

- One row per effective setting of `ServerSettings`, with the `[admin]` table included. `rid_file` is
  absent without a RID file.
- `value` is a `SettingValue`, one member by the type of the setting: `text`, `integer` (a string of
  digits), `number`, `flag`, `texts` (`{"items": [...]}`) or `map` (`{"entries": {...}}`); it is absent
  for a setting without value.
- Secrets are always `{"text": "<redacted>"}` when set, absent when not: the password, the passwords of
  `authorization.federation_passwords` (`{"map": {"entries": {"Name": "<redacted>"}}}`) and the tokens
  (`admin.reader_token`, `admin.admin_token`). The value of `admin.admin_token` is `{"text": "<generated>"}`
  when the server generated it.
- Only `log_level` is `runtime_changeable`; its value is the filter in force, and its source `api` once
  `PUT /v1/server/log` changed it. A filter taken from `RUST_LOG` has the source `environment`.

**`GET /v1/server/environment` [R]** — `Environment`

```json
{ "host": { "name": "...", "os": "macos", "arch": "aarch64", "cpus": 8, "memory_bytes": "17179869184",
            "addresses": ["192.168.1.10"] },
  "process": { "pid": 123, "executable": "/usr/local/bin/microrti", "working_directory": "/srv",
               "user": "rti", "resident_memory_bytes": "9000000" },
  "build": { "rustc": "1.88.0", "target": "aarch64-apple-darwin", "features": ["..."] } }
```

- `memory_bytes`, `resident_memory_bytes`, `user`, `executable`, `working_directory` and `rustc` are absent
  where the system does not tell them.

- Environment variables are **never** shown.

**`PUT /v1/server/log` [A]** — body and answer `LogFilter`

- Body: `{"filter": "info" | "debug" | "microrti_fedpro=trace,info"}`, the same syntax as `RUST_LOG`.
- Response: `{"filter": "..."}`.
- The change takes effect at once and lasts until the process ends.
- A filter the logger refuses is `400 invalid_parameter`. The `microrti` binary changes its own filter; a
  program that embeds the server gives its own (`RunningServer::set_log_control`), or the answer is
  `501 not_implemented`.

**`GET /v1/server/authorization` [R]** — `Authorization`

```json
{ "enabled": true, "authorizer": "HLAauthorizer", "federations_with_own_password": ["Restaurant"] }
```

- The RID takes `[authorization.federation_passwords]`: `Name = "password"`, `Name_file = "file"` or
  `Name_env = "VARIABLE"`. Create, Destroy and Join Federation Execution on such a federation execution
  accept only its password; Connect accepts the global password and each of these.
- A federation without its own password uses the global one.

**`GET /v1/server/dump` [A]** — `Dump`

- The whole inspection view in one JSON document, for diagnosis, built from the messages of the resources
  below: `server`, `authorization`, `sessions` (`SessionDetail`), and `federations`, each with
  `federation`, `modules`, `time`, `sync_points`, `objects` (with their last values) and `federates`
  (`{federate, declarations, ddm, known_objects}`).

**`POST /v1/server/shutdown` [A]**

- Body: `ShutdownRequest`, `{"grace_seconds": 5}`, optional.
- Answers `202` with `ShuttingDown`, `{"shutting_down": true}` (in the envelope), then stops the server the way SIGTERM does, after
  the grace period (at most 3600 s; a signal cuts it short).
- The `microrti` binary stops itself; a program that embeds the server takes the request
  (`RunningServer::on_stop_request`), or the answer is `501 not_implemented`.

### 3.2 Event log

**`GET /v1/events` [R]**

- Filters: `since=<seq>`, `level=info|warn|error` (that level and above), `kind=<kind>[,<kind>]`,
  `federation=`, `federate=<handle>`, `session=<id>`, `host=`.
- Newest first; paginated.

An event, the message `Event`:

```json
{ "seq": "17", "time": "...", "level": "info|warn|error", "kind": "federate_joined",
  "message": "federate Waiter (type Waiter) joined Restaurant", "host": "192.168.1.20",
  "session": "5f0c2a9b13d4e877", "federation": "Restaurant", "federate": { "handle": 2, "name": "Waiter" },
  "details": { "federate_joined": { "federate_type": "Waiter", "join_milliseconds": "12" } },
  "hint": "...", "command": "microrti-cli ..." }
```

- `host`, `session`, `federation`, `federate`, `hint` and `command` (2.3) are absent when they do not apply.
- The events of a session name the federation execution and the federate that is joined on it, if any.
- `details` holds one member, named by the kind, with the fields of that kind (the messages of
  `EventDetails` in `events.proto`).

**`GET /v1/events/{seq}` [R]** returns one event. **`GET /v1/events/stream` [R]** streams them live.

Kinds, with the fields of their details:

| Kind | Level | `details` |
| --- | --- | --- |
| `server_started`, `server_stopping` | info | `{version, listeners}` |
| `session_opened` | info | `{transport, peer}` |
| `session_closed` | info | `{reason}` |
| `session_inactive` | warn | `{transport, silent_seconds, cause}`: no heartbeat within `RTI_TIMEOUT_HEART` |
| `session_resumed` | info | `{transport, resent}` |
| `session_lost` | warn | `{cause}` |
| `connect_refused` | warn | `{reason, transport}`: authorization refused, unsupported protocol version… |
| `tls_handshake_failed`, `protocol_error` | warn | `{transport, peer, error}`; also a connection dropped because its address has more than `tls_handshakes_per_address` in their handshakes |
| `origin_refused` | warn | `{transport, peer, origin}`: a browser page whose origin is not in `websocket_allowed_origins` |
| `federation_created` | info | `{time_representation, modules: [designator]}` |
| `federation_destroyed` | info | `{by_admin}` |
| `federate_joined` | info | `{federate_type, join_milliseconds}` |
| `federate_resigned` | info | `{resign_action, by_rti, by_admin}` |
| `federate_lost` | warn | `{cause}` |
| `sync_point_registered` | info | `{label}`; `federate` is the one that registered it (4.14) |
| `sync_point_synchronized` | info | `{label, unsuccessful}`: every federate has reached it (4.18); `unsuccessful` holds the handles of those that did without success |
| `trace_limit_reached` | warn | `{rule, limit}`: a trace rule has all the files it keeps (`kept_files`), or the server writes as many traces as it does at once (`open_files`); see 3.6 |
| `fom_url_read` | info | `{urls}` |
| `fom_url_failed` | warn | `{url, urls, error}` |
| `save_requested`, `save_completed`, `save_failed`, `restore_requested`, `restore_completed`, `restore_failed` | info, or warn for the failures | `{label, reason}`; see below |
| `service_exception` | warn | `{service, exception, message, count}`, with `hint` and `command` when the server has them |
| `diagnostic_report` | info | `{report}` (the report of `diagnose-join`) |
| `log_filter_changed` | info | `{filter}` |
| `admin_action` | info | `{action, target, role}` and, by action, `grace_seconds`, `enabled`, `resign_action`, `force`, `resigned`: every successful admin action. The actions are `set_log_filter`, `shutdown`, `close_session`, `set_trace`, `resign`, `destroy_federation`, `add_trace_rule` and `remove_trace_rule`; `host` is the address it comes from; `federation`, `federate` and `session` name what it acted on, absent for the server itself |
| `access_refused` | warn | `{reason, method, path, count}`, with `origin` or `asked_host` when it is the cause: requests this API refused. `reason` is `unauthenticated`, `forbidden`, `origin_not_allowed`, `host_not_allowed` or `ticket_reused` (2.4) |

- `save_requested` and `restore_requested` name the federate that asked; the events of the end, the
  federation execution alone, once, when the RTI tells its federates (4.23, 4.32).
  - `reason` is the reason the federates are told, in lower case (`federate_reported_failure_during_save`,
    `save_aborted`), with what went wrong after `rti_unable_to_save:`; for a restore that is refused at
    once (4.28), why.
  - A save that another request or a restore replaces before any federate is instructed has no end.
- `access_refused`: the first refusal is an event at once; then the refusals of the same address for the same
  reason are one event a minute at most.
  - `count` says how many requests it stands for; the rest describes the last of them. `path` is without the
    query; the texts the caller gave are cut at 128 characters, and the token it presented is never shown.
  - `host` is the address of the client. The server follows 16 pairs of address and reason at once; the
    refusals of the others share one event per reason, without `host`. So there are never more than 21 of
    these events a minute, in memory, in the streams and in the event files.
  - These events take a tenth of `event_log_capacity` at most, so that they never drive the others out: the
    oldest of them goes first. The numbers of the events kept may then have gaps.
- When `event_log_directory` is set, every event is also written as one JSON line (the same `Event`) to
  `events-<start time>-<n>.jsonl`, with rotation by `event_log_max_file_size_mb` and `event_log_files_to_keep`.
  A file that exists is never written over, nor a symbolic link followed: the next number is taken.

### 3.3 Sessions

**`GET /v1/sessions` [R]** — `SessionPage`

- Filters: `host=`, `federation=`.

```json
{ "id": "5f0c2a9b13d4e877", "transport": "tcp", "peer": "192.168.1.20:53122", "local": "0.0.0.0:15164",
  "state": "active|inactive|resuming|closing", "opened_at": "...", "last_activity_at": "...",
  "connected": true, "federate": { "federation": "Restaurant", "handle": 2, "name": "Waiter" } }
```

- `federate` is absent when no federate is joined on the session; `transport`, `peer`, `local`, `state`,
  `opened_at` and `last_activity_at` are absent once the session layer no longer knows the session.

**`GET /v1/sessions/{id}` [R]** — `SessionDetail`: the same record, plus:

```json
{ "counters": { "messages_in": "100", "messages_out": "200", "bytes_in": "5000", "bytes_out": "9000",
                "calls": "50", "callbacks": "120", "callback_responses": "120",
                "heartbeats_in": "10", "heartbeat_responses_out": "10", "resumes": "0" },
  "queue": { "callbacks_waiting": "0", "bytes_waiting": "0", "callbacks_awaiting_response": "0",
             "messages_waiting": "0" },
  "configuration": { "configuration_name": "", "rti_address": "", "additional_settings": "",
                     "credentials_type": "HLAplainTextPassword" } }
```

- `configuration` is absent before Connect, `credentials_type` without credentials.

- The data of credentials is never shown.
- The RTI never sends heartbeats of its own (12.13.4.5.3); `heartbeat_responses_out` counts its answers.

**`DELETE /v1/sessions/{id}` [A]**

- Ends the session as `RTI_TIMEOUT_PURGE` would: a federate still joined is lost (`federate_lost`, `HLAreportFederateLost`).
- Answers `Closed`, `{"closed": true}`.

### 3.4 Federations

**`GET /v1/federations` [R]** — `FederationSummaryPage`

```json
{ "name": "Restaurant", "time_representation": "HLAinteger64Time", "federates": 3,
  "created_at": "...", "created_by": { "session": "5f0c2a9b13d4e877", "host": "..." } }
```

- `created_at` and `created_by` are absent when the server did not see the creation.

**`GET /v1/federations/{f}` [R]** — `Federation`

```json
{ "name": "Restaurant", "time_representation": "HLAinteger64Time", "hla_version": "1516-2025",
  "created_at": "...", "created_by": {...}, "mim": "designator", "modules": 3,
  "switches": { "auto_provide": false, "advisories_use_known_class": true,
                "delay_subscription_evaluation": false, "non_regulated_grant": false, "allow_relaxed_ddm": false },
  "automatic_resign_action": "cancel_then_delete_then_divest",
  "federates": [ { "handle": 1, "name": "Waiter", "type": "Waiter", "host": "192.168.1.20",
                   "session": "5f0c2a9b13d4e877", "transport": "tcp" } ],
  "save": { "in_progress": { "label": "...", "time": { "integer": "10" }, "state": "requested|in_progress|failing",
                             "instructed": 0, "failure": "save_aborted",
                             "since": "...", "unfinished": [1, 2] },
            "last": { "label": "...", "time": { "integer": "10" } }, "next": { "label": "...", "time": { "integer": "20" } } },
  "restore": { "in_progress": { "label": "...", "state": "in_progress|failing", "failure": "restore_aborted",
                                "since": "...", "unfinished": [1] } },
  "sync_points": 2, "objects": 15, "regions": 0 }
```

- `extended_merge` is absent until it is defined against 1516.2-2025, clause 7.
- `in_progress`, `last`, `next`, a `time` of a save without timestamp and a `failure` that did not happen
  are absent.
- `since` is the moment of the request, absent when the server did not see it; `unfinished` the handles of the
  federates that have not reported the end of their save (4.22) or of their restore (4.31): those it waits for.
- `regions` counts the regions of the federation execution.

**`DELETE /v1/federations/{f}` [A]** destroys the federation.

- Without query parameters, it is Destroy Federation Execution (4.6): with joined federates, the answer is
  `409 federates_currently_joined` with the list.
- `?created_at=` says which federation execution is meant, by its `created_at` as `GET` gives it, to the
  letter. When the one of this name is another by now (destroyed and created again), nothing is done:
  `409 conflict`. The check and the action are one step of the engine.
- With `?force=true&resign_action=<action>`, it resigns every joined federate in handle order with that action
  (as `…/federates/{h}/resign` does), then destroys.
- `resign_action` is mandatory with `force`. Its values: `unconditionally_divest_attributes`, `delete_objects`,
  `cancel_pending_ownership_acquisitions`, `delete_objects_then_divest`, `cancel_then_delete_then_divest`,
  `no_action`.
- Answer: `Destroyed`, `{"destroyed": true, "resigned": [handles]}`.

**`GET /v1/federations/{f}/fom` [R]** — `Fom`

- The merged FDD as JSON:
  - `object_classes`: a tree of `{handle, name, qualified_name, attributes: [{handle, name, data_type, order, transportation, update_type, update_condition}], children}`, with the attributes each class declares;
  - `interaction_classes`: a tree of `{handle, name, qualified_name, parameters: [{handle, name, data_type}], order, transportation, children}`;
  - `dimensions`: `[{handle, name, upper_bound}]`, `upper_bound` a string of digits (64 bits);
  - `transportation_types`, `update_rates`, `switches` (the Automatic Resign Directive in snake case),
    `data_types` (names and kinds), `modules` (a count).
  - `order`, `update_type` and the kinds of data types are the names of the OMT (`Receive`, `TimeStamp`,
    `Conditional`, `FixedRecord`).
- With `?format=xml` or `Accept: application/xml`, the merged FDD document (the value of `HLAcurrentFDD`).

**`GET /v1/federations/{f}/fom/modules` [R]** — `ModulePage`

```json
{ "index": 0, "designator": "...", "brought_by": { "service": "create|join", "federate": 2 },
  "is_mim": false, "contributed": true, "bytes": "12345" }
```

- The engine keeps the designators given at the creation and by each joined federate, not which federate
  loaded a module first: `brought_by.federate` is, for `create`, the joined federate on the connection that
  created the federation execution, and for `join` the joined federate with the lowest handle that gave the
  designator; absent when none qualifies any more.

**`GET /v1/federations/{f}/fom/modules/{index}` [R]** returns the module content as received (XML).

**`GET /v1/federations/{f}/time` [R]** — `TimeRowPage`

- One row per joined federate, in handle order. This is enough to draw a time graph.

```json
{ "handle": 1, "name": "Waiter", "regulating": true, "regulation_pending": false,
  "constrained": true, "constrained_pending": false,
  "logical_time": { "integer": "10" }, "lookahead": { "integer": "1" },
  "galt": { "integer": "11" }, "lits": { "integer": "12" },
  "state": "granted|advancing",
  "request": { "kind": "tar|tara|nmr|nmra|fqr", "time": { "integer": "12" } },
  "asynchronous_delivery": false,
  "queues": { "receive_order": 0, "timestamp_order": 0 }, "grants": "7",
  "held_by": [3], "state_since": "..." }
```

- `lookahead` is absent when the federate does not regulate, `galt` and `lits` when they are undefined or
  infinite, `request` when the federate is granted, `grants` and `state_since` when the server does not know its
  session.
- `held_by`: the handles of the federates that keep this one from the advance it asked for. They are the
  time-regulating federates that its GALT comes from, as long as that is what holds it back (8.1.6). The list is
  empty when the federate waits for nothing, or for something else, such as a federation save. A regulating
  federate that itself waits in a Next Message Request, and only relays the promise of another, is not named:
  that other one is.
- `state_since`: since when the federate is granted or advancing: its last grant or its last request, its join
  before any.

**`GET /v1/federations/{f}/sync-points` [R]** — `SyncPointPage`

```json
{ "label": "ReadyToRun", "tag": "hex", "registered_by": 1, "scope": "federation|federates",
  "members": [1, 2, 3], "achieved": [1, 2], "unsuccessful": [], "pending": [3],
  "state": "announced|synchronized" }
```

**`GET /v1/federations/{f}/objects` [R]** — `ObjectSummaryPage`

- Filters: `class=<handle or qualified name>` (subclasses included), `registered_by=<handle>` or
  `registered_by=rti` (the MOM instances).
- `total` is the instance count.

```json
{ "handle": "101", "name": "HLAobjectInstance101",
  "class": { "handle": 7, "name": "HLAobjectRoot.Food.Drink.Soda" },
  "registered_by": { "federate": { "handle": 2, "name": "Waiter" } } }
```

- `registered_by` is `{"rti": true}` for the instances of the MOM; the `name` of a federate is absent
  once it has resigned.

**`GET /v1/federations/{f}/objects/{o}` [R]** — `ObjectDetail`: the same record, plus:

```json
{ "attributes": [ { "handle": 1, "name": "Flavor", "owner": 2,
                    "ownership": "owned|owned_by_rti|unowned|divesting|acquiring", "acquirers": [],
                    "transportation": "HLAreliable", "order": "Receive",
                    "last_value": { "value": {Value}, "updated_at": "...", "producer": 2,
                                    "timestamp": { "integer": "10" } } } ],
  "known_by": [ { "federate": 3, "known_class": { "handle": 7, "name": "HLAobjectRoot.Food.Drink" } } ] }
```

- `last_value` comes from the last-value cache: the last update that the engine accepted for that attribute.
  It is absent when the cache is off or has nothing; its `timestamp` is absent for an update without one.
- `ownership` is `owned_by_rti` for the attributes of the MOM instances (11.2); `owner` is then absent.
- The cache keeps at most `last_values` entries (instance attributes); when it is full, the entry updated
  longest ago goes. The entries of an instance go when Delete Object Instance deletes it, those of a
  federation execution when it is destroyed or restored (the RTI saves no value, and after a restore a
  handle may be the one of another instance). The values are decoded when they are read.

**`GET /v1/federations/{f}/lost-federates` [R]** — `LostFederatePage`

```json
{ "handle": 4, "name": "Cook", "type": "Cook", "host": "...", "lost_at": "...", "cause": "..." }
```

- The history is kept in memory, at most 1000 entries per federation, newest first.

**`POST /v1/federations/{f}/diagnose-join` [R]**

- Returns `DiagnoseJoin`, `{"report": {...}}` (a `JoinReport`), also logged as a `diagnostic_report` event:

```json
{ "federation": "Restaurant", "federation_exists": true, "joined_federates": 3,
  "save_in_progress": {...}, "restore_in_progress": {...},
  "authorization": { "enabled": true, "authorizer": "HLAauthorizer", "federation_has_own_password": false },
  "reading_fom_urls": [ { "session": "5f0c2a9b13d4e877", "service": "JoinFederationExecution",
                          "urls": ["https://..."], "elapsed_seconds": 2.5 } ],
  "calls_reading_fom_urls_elsewhere": 0,
  "recent_join_exceptions": [ {event} ],
  "findings": [ "the federation save S1 is in progress: a join raises SaveInProgress" ] }
```

- A federation execution that does not exist is not an error: the report says so
  (`federation_exists: false`), which is what a join refused with `FederationExecutionDoesNotExist` needs.

**`GET /v1/federations/{f}/traffic/stream` [R]** streams what federates send, live: `TrafficRecord`.

- Filters: `class=<qualified name>` (repeatable; subclasses included),
  `kind=update,interaction,directed_interaction,register,delete`.
- `values=false`: the records without the values of their attributes or parameters (`values` and `parameters`
  empty), for a view that does not show them.
- Records:

```json
{ "seq": "1", "kind": "update", "time": "...", "federation": "Restaurant", "federate": 2,
  "federate_name": "Cook", "class": "HLAobjectRoot.Food.Drink.Soda", "timestamp": { "integer": "10" },
  "object": "101", "object_name": "Soda 1", "tag": "hex", "values": { "Flavor": {Value} }, "parameters": {} }
{ "kind": "interaction", "class": "HLAinteractionRoot.CustomerTransactions.FoodServed", "federate": 2,
  "tag": "hex", "values": {}, "parameters": { "TimelinessOk": {Value} } }
{ "kind": "directed_interaction", "class": "HLAinteractionRoot.ServerAction.TakeOrder", "object": "103",
  "federate": 2, "tag": "hex", "values": {}, "parameters": {} }
{ "kind": "register", "object": "101", "name": "...", "class": "...", "federate": 2 }
{ "kind": "delete", "object": "101", "federate": 2, "tag": "hex" }
```

- `timestamp` is absent for a message without timestamp, `name` for a registration without name, `object`
  for an interaction; a directed interaction (6.14) has the object instance it is sent to, and its
  interaction class in `class`. `values` and `parameters` are always there, empty when the kind has none.
  `object_name` goes with `object`, `federate_name` with `federate`, when the server knows the names.

- Records come from the calls the engine accepted (Update Attribute Values, Send Interaction, Send
  Directed Interaction, Register, Delete), taken after the call returns, and only while a stream reads
  them. The instances that the resign action of a federate deletes give no `delete` record.
- Class names are qualified from the root (`HLAobjectRoot.Food.Drink.Soda`), as everywhere in the API;
  `class=` takes them with or without the root. Every record also carries `federation`.
- The traffic is not kept: the stream takes no `since`.
- This replaces the old observer federate of `microrti-cli monitor`.

### 3.5 Federates

The paths below are relative to `/v1/federations/{f}/federates`.

A federation restore gives each federate the handle and the name of the saved one it takes over (4.30), as
soon as it begins and whatever its end. The API knows the federate by these from then on, and what it
keeps of it follows: its trace and the streams of it, its exceptions, its performance. Events, lost
federates and the names of trace files keep the handle of their time.

**`GET …` [R]** — `FederateSummaryPage`

```json
{ "handle": 2, "name": "Waiter", "type": "Waiter", "host": "192.168.1.20", "session": "5f0c2a9b13d4e877",
  "joined_at": "...", "regulating": false, "constrained": false }
```

**`GET …/{h}` [R]** — `FederateDetail`: the list record, plus:
- `peer`, `transport`;
- `modules`: the designators it brought;
- `counters`: the MOM counters, strings of digits (64 bits):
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

**`GET …/{h}/declarations` [R]** — `Declarations`

- `?scope=user|mom|all` (default `all`).
- Shape:

```json
{ "object_classes": [ { "class": {handle,name}, "attribute": {handle,name},
                        "published": true, "subscribed": "active|passive", "subscribed_with_regions": false,
                        "order": "...", "transportation": "...", "update_rate": "..." } ],
  "interaction_classes": [ { "class": {handle,name}, "published": true, "subscribed": "active|passive",
                             "subscribed_with_regions": false, "order": "...", "transportation": "..." } ],
  "directed_interactions": [ { "object_class": {...}, "interaction_class": {...}, "published": true,
                               "subscribed": "by_ownership|universal" } ] }
```

- `subscribed` is absent when there is no subscription, `update_rate` for the default rate.

**`GET …/{h}/ddm` [R]** — `Ddm`

```json
{ "regions": [ { "handle": "5", "specification": true,
                 "extents": [ { "dimension": {handle,name}, "lower": 0, "upper": 10, "pending": { "lower": 1, "upper": 2 } } ] } ],
  "object_subscriptions": [ { "class": {...}, "attribute": {...}, "region": "5", "update_rate": "...", "mode": "active|passive" } ],
  "interaction_subscriptions": [ { "class": {...}, "region": "5", "mode": "active|passive" } ],
  "update_associations": [ { "object": "101", "attribute": {...}, "region": "5", "in_effect": true } ] }
```

- `region` is absent for a subscription without region, `lower` and `upper` for a template, `pending` when
  no bound waits to be committed.

**`GET …/{h}/known-objects` [R]** — `KnownObjectPage`

- Paginated; `total` is the count.

```json
{ "handle": "101", "name": "...", "registered_class": {...}, "known_class": {...}, "owned_attributes": [ {handle,name} ] }
```

**`GET …/{h}/performance` [R]** — `Performance`

- Measured by the server. `windows` holds the averages over the last 1, 10 and 60 seconds, in that order.
  Rates are rounded to the hundredth, times in milliseconds to the thousandth (the microsecond).

```json
{ "windows": [ { "seconds": 1, "calls_per_second": 0.0, "callbacks_per_second": 0.0,
                 "callback_response_ms_avg": 0.2, "callback_response_ms_max": 0.5,
                 "queue_ms_avg": 0.1, "queue_ms_max": 0.3 },
               { "seconds": 10, ... }, { "seconds": 60, ... } ],
  "queue": { "callbacks_waiting": "0", "callbacks_awaiting_response": "0" },
  "totals": { "calls": "50", "callbacks": "120", "exceptions": "1" },
  "status": { "connection": "ok|inactive", "performance": "ok|warn", "reason": "..." } }
```

- The averages and maxima are absent without a measure in the window; `reason` when all is well.

- `performance` is `warn` when callbacks have waited for more than 1 s on average over 10 s, or when more than
  1000 wait.

**`GET …/{h}/exceptions` [R]** — `RaisedExceptionPage`

- The last 100 exceptions raised to this federate's calls, newest first.

```json
{ "time": "...", "service": "UpdateAttributeValues", "exception": "AttributeNotOwned", "message": "...",
  "hint": "...", "command": "microrti-cli federation object F O" }
```

- Hints and commands (2.3) come from a table of the server keyed by exception kind; absent for a kind about
  which there is nothing to say but the message.

**`GET …/{h}/trace` [R]** and **`PUT …/{h}/trace` [A]** — `TraceConfig`; the body of `PUT` is a
`TraceConfigRequest`

- The `PUT` takes and returns the configuration:

```json
{ "enabled": true, "services": ["UpdateAttributeValues", "group:time_management"] | [],
  "callbacks": true, "destination": "stream|file|both",
  "file": { "directory": "traces", "files_to_keep": 10, "max_file_size_mb": "100" } }
```

- An empty `services` means every service.
- Groups: `federation_management`, `declaration_management`, `object_management`, `ownership_management`,
  `time_management`, `ddm`, `support_services`, written `group:<name>`. Groups select calls; callbacks are
  selected by name (`ReflectAttributeValues`), or all of them with an empty `services`.
- Missing fields take their default: off, every service, callbacks, `stream`, and for `file` the
  `trace_directory` of the RID, 10 files, 100 MiB. `GET` returns the configuration with these filled in.
- `file.directory` is the `trace_directory` of the RID or a directory inside it, created when it is missing;
  anything else is `400 invalid_parameter`. `..` is refused, and the symbolic links of the path are resolved
  first. What `GET` returned is always accepted.
- `federate_name`, in the body of `PUT`, says which federate is meant: when another one has this handle by
  now, nothing is done (`409 conflict`).
- `file` writes `trace-<federation>-<handle>-<start time>-<membership>-<n>.jsonl` with rotation, where
  `<federation>` keeps the letters and digits of the name, the rest `_`, and `<membership>` is the number of
  the join of the federate since the server started, so that no other trace has these names: rotation deletes the oldest files of
  this trace only. `stream` feeds the stream only; `both` does both. Every `PUT` that writes to files starts a
  new one, after those there are. The file of a federate that resigned or was lost is written to its end and
  closed.
- One thread of the server renders and writes every trace. At most 64 traces are written to files at the same
  time: one more is `409 conflict`. What waits for that thread is bounded (8192 captures, 64 MiB), as are the
  records kept for `since` (1024, 64 MiB). A trace stream reads only what is kept: a reader that falls more
  than that behind, or stops reading, loses the records the trace has let go, told as `Dropped`, and holds
  nothing more in the server.
- A federate can be traced before it joins: 3.6.

**`GET …/{h}/trace/stream` [R]** — `TraceRecord`

```json
{ "seq": "1", "time": "...", "federation": "Restaurant", "federate": 2, "kind": "call|callback",
  "direction": "call|callback", "service": "UpdateAttributeValues",
  "arguments": { "object": { "handle": "101", "class": "HLAobjectRoot.Food.Drink.Soda" }, "tag": "hex",
                 "values": { "Flavor": {Value} }, "parameters": {} },
  "result": { "object": "101" }, "exception": { "kind": "...", "message": "..." },
  "duration_us": "120" }
```

- `arguments` (`TraceArguments`) is the content of the call or the callback; `result` (`TraceResult`) the
  answer of a call that succeeded; `exception` the exception it raised; `duration_us` the time a call took.
  Each is absent when it does not apply. Handles carry their names where the engine knows them. Attribute
  and parameter values are `Value` messages.
- The structured form covers the services that carry data: Update Attribute Values, Send Interaction,
  Send Directed Interaction, Register Object Instance and Delete Object Instance, and the callbacks Discover
  Object Instance, Reflect Attribute Values, Receive Interaction, Receive Directed Interaction and Remove
  Object Instance, each with its timed variant. A directed interaction has its interaction class in
  `class` and the object instance it is sent to in `object`. The others
  are `{"debug": "<the protobuf message>"}`: complete and readable, but not a stable schema.
- The service captures a traced call into a bounded queue; a trace record lost to a busy disk or thread is
  counted, never waited for.
- Trace files hold the same records, one per line.

**`POST …/{h}/resign` [A]**

- Body: `ResignRequest`, `{"resign_action": "<action>", "federate_name": "..."}`; the action is mandatory.
  `federate_name`, optional, says which federate is meant: when another one has this handle by now (it left,
  and another joined), nothing is done, `409 conflict`. The check and the resignation are one step of the
  engine.
- Resign Federation Execution (4.12) on behalf of the federate, through the path of the MOM interaction
  `HLAresignFederationExecution`. Its session stays connected.
- The federate is told with Federate Resigned (4.13), reason `resigned by the administrator of the RTI`. A
  federate that drops this callback learns it at its next call, from `FederateNotExecutionMember`.
- Answer: `Resigned`, `{"resigned": true}`.

### 3.6 Trace rules

A federate that fails while it starts has left before anyone can ask for its trace, and one that is started
again has another handle. A trace rule says which federates to trace from the moment they join, Join Federation
Execution (4.11) included.

**`GET /v1/trace-rules` [R]** — `TraceRulePage`, in the order the rules were added

```json
{ "id": 1, "federation": "Restaurant", "federate_name": "Waiter", "federate_type": "Waiter",
  "config": { "enabled": true, "services": [], "callbacks": true, "destination": "file", "file": {...} },
  "created_at": "..." }
```

**`POST /v1/trace-rules` [A]** — body `TraceRuleRequest`, answer `TraceRule`

- `federation`, `federate_name` and `federate_type` choose the federates: those that agree, to the letter, with
  each of these that is given. Each is optional; a rule that gives none is for every federate. An empty one is
  `400 invalid_parameter`.
- `config` is the `TraceConfigRequest` of `PUT …/federates/{h}/trace`, under the same checks, but for `enabled`:
  absent, it is `true`, and `false` is refused; and for `federate_name`, refused too.
- The files of a rule are those of all the federates it traces: `trace-rule-<id>-<start time>-<n>.jsonl`, one
  line per record, each with its `federation` and `federate`. So a federate that joins and leaves again and
  again costs no file of its own, and a rule has at most `files_to_keep` files of `max_file_size_mb`. When the
  oldest has to go, an event `trace_limit_reached` (`limit: kept_files`) says so, once per rule; when the
  server writes as many traces as it does at once (64), what the rule traces is not written, which the same
  event says (`limit: open_files`): remove the rule and add it again once others have ended. Its files are
  opened at the first record, closed when the rule is removed and no federate it traces is left.
- At most 100 rules, kept in memory until the server stops; one more is `409 conflict`.
- A rule is for the federates that join from then on. When several match a federate, the one added last counts.
  A `PUT …/federates/{h}/trace` on the federate replaces what the rule set.
- The trace begins with the call to Join Federation Execution when it succeeds, without the content of the FOM
  modules it carries.

**`DELETE /v1/trace-rules/{rule}` [A]** — `TraceRuleRemoved`, `{"removed": true}`

- The federates it has had traced stay traced. A rule that does not exist is `404 trace_rule_not_found`.

## 4. microrti-cli

### 4.1 Conventions

- `microrti-cli` is a client of this API. It never joins a federation.
  - `ping --fedpro` opens one Federate Protocol session, connects and disconnects, without joining.
  - `send` is removed.
  - `monitor` is replaced by `federation watch`.
- **Global options.**
  - `--rti URL`: the admin API. Default `http://127.0.0.1:15170`; environment `MICRORTI_RTI`.
  - `--token-file FILE`: the file of the token; else the environment variable `MICRORTI_TOKEN`, the token
    itself; else the file of the token that a server on this host generated (2.2), when the host of `--rti`
    is a loopback address or `localhost`. That last token never goes anywhere else.
    - On Unix that file only counts when it is a regular file of this user, not a symbolic link, without
      rights for anybody else, in a directory of this user where nobody else may write. Otherwise there is no
      token, and the hint of the `401` says why.
  - No proxy for a loopback address or `localhost`. Another host is reached through the one that the
    environment names (`ALL_PROXY`, `HTTPS_PROXY`, `HTTP_PROXY`, but for the hosts of `NO_PROXY`), which
    reads the token of a request over `http`.
  - `--json`: environment `MICRORTI_CLI_FORMAT=json`. JSON output is the API `data`, unchanged: ProtoJSON of
    the schema, integers of 64 bits as strings, exact for any reader; a stream prints one record per line.
  - `--timeout SECONDS`: default 10.
  - TLS options: `--tls-trust-anchors FILE`, `--tls-insecure` for self-signed certificates on test benches.
- **Text output.** Aligned tables for lists, `key: value` blocks for records.
  - Names and messages come from federates and servers. On the standard output and the standard error, the
    control characters and the Unicode characters that change the direction of writing are written out
    (`\u001b`, `\n`), so that none of them acts on the terminal.
  - Two outputs stay as the server sent them: that of `--json`, and an XML document that goes to a file or
    to a pipe.
  - `events` shows the host of each event: the address of the client it comes from, when there is one.
- **Exit codes.**

  | Code | Meaning |
  | --- | --- |
  | 0 | success |
  | 1 | failure |
  | 2 | bad command line |
  | 3 | not found |
  | 4 | refused: `unauthenticated`, `forbidden`, `origin_not_allowed`, `host_not_allowed` |
  | 5 | RTI unreachable, or the connection broke |
  | 6 | conflict: `federates_currently_joined`, `conflict` |

- **Errors.** On the standard error, one line `microrti-cli: <message>`, then `hint: <hint>` and
  `command: <command>` when there are some (2.3). With `--json`, the API error object goes to the standard error instead.
- **No prompts.** Destructive actions refuse to run without `--yes`.
- **Bounded streams.** `--follow`, with `--seconds N`, `--count N` (records), or both. Without a bound, a stream
  runs until Ctrl-C.
- **Self-description.**
  - `microrti-cli describe` prints, as JSON, the command tree (every command, argument and option, with its
    help), the schema of the API (`schema`: the package and the text of its `.proto` files) and the API's
    `openapi.json`.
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
| `trace-rules list` | `GET /v1/trace-rules` |
| `trace-rules add [--federation F] [--federate-name N] [--federate-type T] [--services S]… [--no-callbacks] [--to stream\|file\|both]` | `POST /v1/trace-rules` |
| `trace-rules remove RULE` | `DELETE /v1/trace-rules/{rule}` |
| `page [--print]` | `POST /v1/page/ticket`, then the page opens in the browser (2.4) |
| `ping [--count N] [--fedpro ADDRESS]` | `GET /healthz` and `GET /v1/server`; with `--fedpro`, one Federate Protocol session per count |
| `api METHOD PATH [--data …]` | any operation |
| `describe` | command tree and `openapi.json` |

- `H` is a federate handle or, with `--by-name`, a federate name.
- `C` is a class handle or qualified name.
- `trace-rules add` feeds the stream (`--to stream`) unless told otherwise; `federate trace F H` follows it.
- With `--by-name`, `federate resign` and `federate trace` send the name as `federate_name`.
- `page` prints the address when no browser opens, or with `--print`, which opens none; with `--json`,
  `{"opened": true}`, or `{"opened": false, "url": "...", "expires_at": "..."}`. With the token that a server on
  this host left (2.2), the address has the IP address of that server, even if `--rti` says `localhost`:
  another user could listen on the other address of that name. The browser does not inherit `MICRORTI_TOKEN`.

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

# microrti-cli

`microrti-cli`, the administration and supervision tool of the MicroRTI server. It is a client of the
administration API of the server, an HTTP listener that the RID of the server turns on (`[admin] listen`, or
`--admin-listen`). It reads the state of the server, its sessions, federation executions and federates,
follows the event log and the traffic of a federation, and runs a few actions. It never joins a federation,
so it cannot disturb a simulation. It is made for people and for programs, AI agents first: stable JSON
output, precise exit statuses, no prompts, and a self-description.

```sh
cargo install microrti-cli
microrti-cli --rti http://127.0.0.1:15170 federations list
```

The releases on GitHub also have archives for macOS, Windows and Linux, and installers:
`curl --proto '=https' --tlsv1.2 -LsSf https://github.com/microrti/microrti/releases/latest/download/microrti-cli-installer.sh | sh`
on macOS and Linux, `powershell -ExecutionPolicy Bypass -c "irm https://github.com/microrti/microrti/releases/latest/download/microrti-cli-installer.ps1 | iex"`
on Windows.

| Command | What it does |
| --- | --- |
| `server info`, `settings`, `env`, `auth`, `dump` | the server: identity, effective settings, host and process, authorization, everything at once |
| `server log FILTER`, `server shutdown --yes` | change the log filter; stop the server |
| `health` | whether the API answers (exit status 0 or 5) |
| `events [--follow]` | the event log, filtered by level, kind, federation, federate, session, host |
| `sessions list`, `show ID`, `close ID --yes` | the Federate Protocol sessions |
| `federations list` | the federation executions |
| `federation show`, `fom`, `modules`, `module`, `time`, `sync-points`, `objects`, `object`, `lost`, `diagnose-join` | one federation execution, its FOM, logical time, objects with their last values decoded |
| `federation watch F` | what the federates send, live, values decoded |
| `federation destroy F --yes [--force --resign-action A]` | Destroy Federation Execution |
| `federates list F` | the joined federates |
| `federate show`, `declarations`, `ddm`, `objects`, `perf`, `exceptions`, `trace` | one federate |
| `federate resign F H --resign-action A --yes` | Resign Federation Execution on behalf of a federate |
| `trace-rules list`, `add`, `remove RULE` | the federates to trace from the moment they join |
| `page [--print]` | open the administration page of the server in a browser, signed in; `--print` writes its address |
| `ping [--fedpro ADDRESS]` | how fast the API answers; with `--fedpro`, one Federate Protocol session without joining |
| `api METHOD PATH [--data JSON]` | any operation of the API |
| `describe` | every command and option, and the OpenAPI document of the server, as JSON |

Text output is aligned tables and `key: value` blocks; `--json` (or `MICRORTI_CLI_FORMAT=json`) prints the
`data` of the API unchanged, one object per line for streams. Exit statuses: 0 success, 1 failure, 2 bad
command line, 3 not found, 4 refused, 5 server unreachable, 6 conflict. Actions refuse to run without
`--yes`.

The server wants a token. On its own host, the user who runs it has nothing to do: a server whose settings
give no token generates one and leaves it in a file that only its user reads, where the tool finds it when
`--rti` is a loopback address or `localhost`. That token is sent to the address of that server and nowhere
else. `page` signs the browser in with a ticket, good once and for a minute, never with the token. For any
other server, the token comes from `--token-file FILE` or from the environment variable
`MICRORTI_TOKEN`, which come first when they are given. A loopback address is never reached through a proxy;
another host is, when the environment names one (`ALL_PROXY`, `HTTPS_PROXY`, `HTTP_PROXY`, `NO_PROXY`), so use
`https://` there.

In text, the control characters and the Unicode characters that change the direction of writing, which a
federate may have put in its name, are written out (`\u001b`) instead of acting on the terminal.

At a terminal, at most once a day, the tool asks GitHub for the latest release of MicroRTI and says on the
standard error when a newer one exists, with the command that updates it. It never asks with `--json`, in
a script (standard output or error not a terminal), when `CI` is set, or when `MICRORTI_NO_UPDATE_CHECK`
is set to anything but an empty string or `0`. `microrti-cli --help` and `microrti-cli <command> --help`
describe every option.

The library of this crate holds the client of the administration API (`admin`) and the connection options
and session of a federate (`session`, for `ping --fedpro`), which the example federates of
`microrti-examples` use too.

Part of [MicroRTI](https://microrti.org), an open-source implementation of HLA 4 (IEEE Std
1516-2025, 1516.1-2025 and 1516.2-2025) in Rust. Licensed under Apache-2.0.

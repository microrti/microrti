# microrti-cli

`microrti-cli`, an operator tool for an HLA 4 RTI. It speaks only the standard Federate Protocol
(IEEE 1516.1-2025, 12.13), over TCP, TLS, WebSocket or secure WebSocket, so it works with MicroRTI and with
any other RTI that serves the protocol.

```sh
cargo install microrti-cli
microrti-cli --rti tcp://localhost:15164 list
```

The releases on GitHub also have archives for macOS, Windows and Linux, and installers:
`curl --proto '=https' --tlsv1.2 -LsSf https://github.com/microrti/microrti/releases/latest/download/microrti-cli-installer.sh | sh`
on macOS and Linux, `powershell -ExecutionPolicy Bypass -c "irm https://github.com/microrti/microrti/releases/latest/download/microrti-cli-installer.ps1 | iex"`
on Windows.

| Command | What it does |
| --- | --- |
| `list` | the federation executions, with their logical time representation |
| `members FEDERATION` | the federates joined to a federation execution, with their federate type |
| `destroy FEDERATION` | destroys a federation execution that has no joined federates |
| `monitor FEDERATION` | joins as an observer and prints every discover, reflect, interaction and remove, decoded with the FOM |
| `send FEDERATION CLASS [NAME=VALUE]...` | joins, sends one interaction and resigns |
| `ping` | connects and disconnects; the exit status tells whether the RTI answers |

Every command takes `--json` for one JSON object per line, and `monitor` stops after `--seconds` or
`--events`, so scripts and other programs can use the tool without a terminal. The password of an RTI that
requires one comes from `--password` or the environment variable `MICRORTI_PASSWORD`.

At a terminal, at most once a day, the tool asks GitHub for the latest release of MicroRTI and says on the
standard error when a newer one exists, with the command that updates it. It never asks with `--json`, in
a script (standard output or error not a terminal), when `CI` is set, or when `MICRORTI_NO_UPDATE_CHECK`
is set to anything but an empty string or `0`. `microrti-cli --help`
and `microrti-cli <command> --help` describe every option and the syntax of values.

The library of this crate (`session`, `model`, `observer`) is what the tool is made of; the example
federates of `microrti-examples` use it too.

Part of [MicroRTI](https://github.com/microrti/microrti), an implementation of HLA 4 (IEEE Std
1516-2025, 1516.1-2025 and 1516.2-2025) in Rust. Licensed under Apache-2.0.

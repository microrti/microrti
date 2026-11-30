# microrti-server

The `microrti` binary: an HLA 4 Run-Time Infrastructure that serves federates over the standard Federate Protocol on TCP, TLS, WebSocket and secure WebSocket.

```sh
cargo install microrti-server
microrti --listen tcp://127.0.0.1:15164
```

`microrti --help` lists the options; `microrti.example.toml` in the repository documents every key of the configuration file.

Part of [microrti](https://github.com/microrti/microrti), an implementation of the HLA 4 Federate
Interface Specification (IEEE Std 1516.1-2025) in Rust. Licensed under Apache-2.0.

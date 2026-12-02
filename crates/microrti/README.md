# microrti

The `microrti` binary: an HLA 4 Run-Time Infrastructure that serves federates over the standard Federate Protocol on TCP, TLS, WebSocket and secure WebSocket.

```sh
cargo install microrti
microrti --listen tcp://127.0.0.1:15164
```

`microrti --help` lists the options; `microrti.example.toml` in the repository documents every key of the configuration file.

A federate gives its FOM modules by content (the client libraries of MicroRTI, Rust and Python, send the content of a local file) or by URL. The server reads no file a federate names by URL or path: such a module is refused with `CouldNotOpenFOM` (`CouldNotOpenMIM` for a MIM), unless `fom_url_directory` (`--fom-url-directory`) names a directory, from which alone they are then read.

Part of [MicroRTI](https://github.com/microrti/microrti), an implementation of HLA 4 (IEEE Std
1516-2025, 1516.1-2025 and 1516.2-2025) in Rust. Licensed under Apache-2.0.

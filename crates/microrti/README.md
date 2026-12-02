# microrti

The `microrti` binary: an HLA 4 Run-Time Infrastructure that serves federates over the standard Federate Protocol on TCP, TLS, WebSocket and secure WebSocket.

```sh
cargo install microrti
microrti --listen tcp://127.0.0.1:15164
```

`microrti --help` lists the options; `microrti.example.toml` in the repository documents every key of the configuration file.

A federate gives its FOM modules by content (the client libraries of MicroRTI, Rust and Python, send the content of a local file) or by URL. By default the server reads every module named by a `file:`, `http:` or `https:` URL: a `file:` URL names a file of the host of the RTI, an `http:` or `https:` URL is downloaded by the RTI (within `fom_url_timeout`, 30 s by default, at most 64 MiB, at most 5 redirections). A path without a scheme is not a URL and is refused with `CouldNotOpenFOM` (`CouldNotOpenMIM` for a MIM). Only the federate that names a slow module waits for it.

Any federate that reaches the RTI can therefore have it read the files its process may read and request any address its host reaches, inside its network too: the content never comes back in a message, but a valid FOM module becomes part of the FDD the MOM shows, and a failure tells something about the host and its network. When federates from outside a trusted network can reach the RTI, restrict it: `fom_urls = "none"` (`--fom-urls none`) reads none, federates send the content of their modules; `fom_url_directory` (`--fom-url-directory`) reads only the files of one directory, named by `file:` URLs.

Part of [MicroRTI](https://github.com/microrti/microrti), an implementation of HLA 4 (IEEE Std
1516-2025, 1516.1-2025 and 1516.2-2025) in Rust. Licensed under Apache-2.0.

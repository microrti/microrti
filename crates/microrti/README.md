# microrti

The `microrti` binary: an HLA 4 Run-Time Infrastructure that serves federates over the standard Federate Protocol on TCP, TLS, WebSocket and secure WebSocket.

```sh
cargo install microrti
microrti --listen tcp://127.0.0.1:15164
```

`microrti --help` lists the options; `microrti.example.toml` in the repository documents every key of the configuration file.

With `--admin-listen 127.0.0.1:15170` (or an `[admin]` table in the configuration file) it also serves an HTTP administration API: the state of the server, its sessions, federation executions and federates as JSON, its event log, the traces of federates and the traffic of a federation as streams, and a few actions (close a session, resign a federate, destroy a federation execution, change the log filter, stop). It is not a federate and does not slow a federation down. `microrti-cli` is its client; `GET /v1/openapi.json` describes every operation, and `docs/ADMIN-API.md` in the repository the whole API.

A federate gives its FOM modules by content (the client libraries of MicroRTI, Rust and Python, send the content of a local file) or by URL. By default the server reads every module named by a `file:`, `http:` or `https:` URL: a `file:` URL names a file of the host of the RTI, an `http:` or `https:` URL is downloaded by the RTI directly (the proxy settings of the environment, `http_proxy`, `HTTPS_PROXY` and the like, are not followed), following at most 5 redirections. A path without a scheme is not a URL and is refused with `CouldNotOpenFOM` (`CouldNotOpenMIM` for a MIM).

Limits: a module read by URL is at most 8 MiB (real FOM modules weigh from a few KiB to a MiB or two; a module sent by content may weigh up to 64 MiB, the default message size); one Create or Join Federation Execution reads at most 64 modules by URL (the URLs beyond are not even looked at) and 16 MiB in all, within one time limit for all of them (`fom_url_timeout`, 30 s by default, at most an hour); the RTI reads for at most 8 such calls at once, on threads of its own, and a call keeps its reader until the RTI has executed it, so that at most 8 × 16 MiB = 128 MiB read by URL wait in memory; the others wait in turn within their time limit. A federate that sends its modules by content never waits for a download, nor does any other service. With the default `all`, one federate can keep the 8 readers busy (calls that name slow or silent servers) and make the URL reads of the other federates wait until their time limit; there is no limit per address, which a federate behind the same address translation as others would defeat. Federates that send their modules by content are not concerned; restrict the reading when that matters. The messages of the exceptions quote nothing of what was read by URL (no header, no name or value of a document); the server log has the full message at `debug`, and an `info` line for every call that reads, with the number of its URLs and the (at most 64) it reads. The credentials a URL may carry (`user:password@`) are masked in every designator the RTI shows (MOM, log): the standard asks for the URL as supplied (4.1.4.2) and is silent on credentials.

Any federate that reaches the RTI can therefore have it read the files its process may read and request any address its host reaches, inside its network too: the content never comes back in an exception, but a valid FOM module becomes part of the FDD, which the MOM reports like every module, and a failure tells something about the host and its network. Restrict it when federates from outside a trusted network can reach the RTI (the server warns at start when the reading is open and a listener accepts other hosts): `fom_urls = "none"` (`--fom-urls none`) reads none, federates send the content of their modules; `fom_url_directory` (`--fom-url-directory`) reads only the files of one directory, named by `file:` URLs. With authorization (`[authorization]`), only the federates the authorization service lets create or join make the RTI read: it is asked before anything is read, and again when the service executes, so it must decide without side effects.

`https:` verifies servers against the trust store of the system. A host without one (a container image without its certificate package) fails every `https:` module: give `fom_url_root_certificates` (`--fom-url-root-certificates`) a PEM file of the certificates to trust, or set `SSL_CERT_FILE` on Linux.

Part of [MicroRTI](https://microrti.org), an open-source implementation of HLA 4 (IEEE Std
1516-2025, 1516.1-2025 and 1516.2-2025) in Rust. Licensed under Apache-2.0.

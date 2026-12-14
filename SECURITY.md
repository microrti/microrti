# Security policy

## Reporting a vulnerability

Report a vulnerability privately, through the "Report a vulnerability" button of the Security tab of this
repository (<https://github.com/microrti/microrti/security/advisories/new>), not in a public issue. The
same applies to the Python client, in its own repository
(<https://github.com/microrti/microrti-python/security/advisories/new>).

Say which version you used, what an attacker needs (network access to which listener, a password, a token
of the administration API), and how to reproduce the problem. The report and the discussion stay private
until a fixed release is out; the advisory then says what was affected and which release fixes it.

## Supported versions

Fixes go into the next release of the latest minor version. While the major version is 0, older minor
versions are not maintained: move to the latest release to get a fix.

## Scope

The server `microrti`, `microrti-cli`, the Rust crates of this repository and the Python package
`microrti`. The open-source Java and C++ Federate Protocol libraries that the documentation shows are
third-party projects; report their problems to them.

# Test keys and certificates

Throw-away keys and certificates made for the tests of `microrti-fedpro`: each file shows one format the
TLS listener accepts or must refuse with a clear message (PKCS#8, PKCS#1 and SEC1 keys, encrypted keys,
a key with explicit curve parameters, an X.509 version 1 certificate). They protect nothing and are used
nowhere else. They are not part of the package published on crates.io.

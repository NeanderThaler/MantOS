# Host ACME client

`acme-host` is a host-side helper for issue #330. It uses `acme-lib` 0.9.1; OpenSSL and blocking HTTP are host dependencies, not MantOS dependencies.

```sh
cargo run --manifest-path tools/acme-host/Cargo.toml -- \
  --email admin@example.com \
  --domain example.com \
  --output /secure/certificate-store \
  --challenge-dir /www/.well-known/acme-challenge \
  --directory letsencrypt-staging
```

The default directory is Let's Encrypt staging. `--directory letsencrypt` selects production only after the public DNS name, public HTTP-01 endpoints, renewal process, and rate-limit implications have been configured. A custom ACME directory URL can be supplied for a local test CA.

The helper writes each HTTP-01 token/proof into `--challenge-dir`. That directory must be reachable over plain HTTP at `/.well-known/acme-challenge/<token>`; writing a file alone does not make it public. The issued P-256 `cert.pem` and `key.pem` are written to `--output`, with owner-only key permissions on Unix. The output directory is set to owner-only permissions on Unix because the ACME account and order state, including private keys, are persisted there.

The host utility was tested with WSL Rust 1.100; its dependency graph requires a recent Rust toolchain (Rust 1.89 or newer).

No public certificate is requested by the tests. Certificate validation, renewal, and secure delivery of the private key to MantOS remain deployment tasks.

# Reverse proxy

`reverseproxy` is a separate, standard-library Rust program for local TLS testing. It accepts a TLS 1.3 byte stream and forwards the decrypted bytes to a plain-HTTP upstream. It does not parse or modify HTTP requests and does not change the existing `webserver` program.

## Usage

```text
reverseproxy [--port PORT] [--certificate PEM] [--key PEM] [--upstream IP:PORT]
```

The defaults are:

| Option | Default |
| --- | --- |
| `--port` | `443` |
| `--certificate` | `/MantOS/conf/cert.pem` |
| `--key` | `/MantOS/conf/key.pem` |
| `--upstream` | `10.0.2.15:80` (PC QEMU guest address) |

For example, with a locally issued test certificate and key already stored on the MantOS disk:

```text
/bin/reverseproxy --port 443 --certificate /MantOS/conf/cert.pem --key /MantOS/conf/key.pem --upstream 10.0.2.15:80
```

The upstream must be a numeric `IP:PORT` address. `--help` prints the usage line. Invalid options, unreadable or oversized PEM files, missing keys, and unavailable secure randomness are reported before the listener starts. The program does not request client certificates and has no option to disable certificate or hostname checks.

TLS uses `rustls` 0.23 with `rustls-pure` 0.15.6. The provider is restricted to TLS 1.3, X25519, and AES-128-GCM-SHA256. This is for the local test described in issue #330. ACME issuance and persistent production key storage are separate host-side work.

## Connection limits

Each connection uses fixed 2,048-byte buffers, at most four concurrent connections, a five-second upstream connect timeout, nonblocking socket I/O with a 1 ms poll delay, and a 30-second idle timeout. Rustls buffering is limited to 2,048 bytes. Both directions are closed when a connection ends or fails. The listener remains available for later connections.

## Tests and builds

Run the host tests from the repository root:

```sh
cargo test --locked --manifest-path programs/reverseproxy/Cargo.toml --target x86_64-unknown-linux-gnu
```

The integration tests generate a self-signed ECDSA P-256 certificate and key with `rcgen` in temporary directories. They test TLS 1.3 forwarding, wrong-hostname rejection, upstream refusal, bad arguments, and missing certificates. No private key is committed.

Build the PC program with:

```sh
make reverseproxy_image
```

Build the standalone ARMv6 program with:

```sh
python3 programs/reverseproxy/build_std.py armv6-unknown-mantos /tmp/reverseproxy
```

Run the isolated PC TLS test with:

```sh
make qemu-reverseproxy-check
```

The test copies the disk, generates a temporary P-256 certificate, starts the real webserver and proxy, and verifies both a valid HTTPS request and rejection of a wrong hostname. It uses QEMU user networking only.

The host-side `tools/acme-host` helper uses `acme-lib` for ACME issuance. It defaults to Let's Encrypt staging and writes HTTP-01 challenges plus `cert.pem` and `key.pem`; see its README for the required challenge-directory and certificate-delivery steps. No public certificate is requested by the tests.

The build helper uses the MantOS `std` adapter and its cached target files; it can build that adapter first with `bash tools/std/build.sh`. The proxy is deliberately not in the default ARM program list or `system.rs` image registration. Adding it to the combined `mantos-system` image exceeded its `0x300000` window, so the default Pi build remains unchanged.

The locked host suite passes 7 tests. The x86_64 and standalone ARMv6 builds pass, and the default `make arm-system` image remains within its limit. `make qemu-reverseproxy-check` passes a real MantOS PC QEMU HTTPS request and wrong-hostname rejection. ARMv6 runtime and physical hardware have not been tested.

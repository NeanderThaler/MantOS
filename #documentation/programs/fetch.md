# fetch

`fetch [-6] URL [FILE]` downloads an HTTP or HTTPS resource. `http://` may be
omitted. Without `FILE`, the response body is written to the console. With
`FILE`, the complete body is collected in memory and written only after a
successful download, so a truncated response does not replace an existing file.
The limit is 16 MiB.

```text
fetch http://example.com/
fetch https://example.com/
fetch -6 https://example.com/
fetch 192.168.178.27:8000/hello /tmp/hello
fetch https://[fd42:6::2]:8443/path
```

Use `-6` to request AAAA records for names, including redirects. The HTTP `Host`
header still carries the name. DNS uses the configured IPv4 resolver on MantOS.
Enclose numeric IPv6 addresses in brackets. The optional port follows the
closing bracket and defaults to 80 for HTTP and 443 for HTTPS. The `Host` header
keeps the brackets.

The client sends `GET` with `Host`, `User-Agent: MantOS`, `Accept: */*`, and
`Connection: close`. It supports HTTP/1.0 and HTTP/1.1, content-length,
chunked, and connection-delimited bodies, informational responses, and up to
five redirects. Relative and scheme-relative redirects retain the current
scheme; HTTP can redirect to HTTPS, but an HTTPS-to-HTTP redirect is rejected.
A response without data for 30 seconds is reported as timed out.

HTTPS is provided by the SDK's opt-in `std-https` implementation using the
maintained `rustls` and `rustls-pure` crates with TLS 1.3, X25519, and
AES-128-GCM (TLS 1.2 and other suites are not enabled). Certificate-chain,
hostname, and validity-time verification are always enabled; there is no insecure
mode. The production default is the maintained `webpki-roots` 1.0.12 Mozilla
root set embedded in the SDK, so normal MantOS HTTPS does not require a root-store
file or `MANTOS_FETCH_ROOT_STORE`.

For focused tests only, `MANTOS_FETCH_ROOT_STORE` can select a DER trust anchor
or a PEM bundle of trust anchors (at most 1 MiB). On non-MantOS hosts this
override is compiled in; on MantOS it requires the separate `std-https-test`
feature in a test binary. Production fetch builds do not enable that feature.
The focused tests generate throwaway certificates outside the repository; they
are not production trust anchors. Without the override, a private test CA is
rejected by the embedded Mozilla roots.

On MantOS, certificate time checks use the SDK's UTC `date()` call and reject an
unknown/zero date. Randomness comes only from the SDK's hardware-only
`secure_random` backend through `mantos_https_random_backend!()`. Missing time or
RNG support fails HTTPS rather than falling back to an insecure source. Plain
HTTP does not require TLS configuration, UTC time, or RNG support.
`MANTOS_FETCH_NOW` is a host-test-only UTC override (or a `std-https-test`
override), not a production MantOS runtime override.

For file downloads, progress is shown about once per second. The final line
reports bytes, elapsed seconds, and KB/s. A non-200 status, connection error,
invalid response, oversized body, or failed write produces an error and exit
status 1; only a complete successful download returns 0.

Build with `make fetch_image`. The PC target uses the std adapter and the shared
`tools/std/https_build.sh` machinery with the large static linker script, then
keeps the legacy artifact path expected by the PC disk manifest. Normal ARM
kernel images do not embed `/bin/fetch`; programs use the SDK's `fetch` API.
The optional RTL8188CUS Wi-Fi HTTP trial includes a std-built `/bin/fetch` for
its handoff test. Fetch calls `mantos_sdk::fetch`; the HTTP parser and TLS
transport live in the SDK rather than in fetch-local modules.

Run the focused host checks from WSL with:

```sh
python3 programs/fetch/tests/https_host.py
```

The test scripts require OpenSSL on the host. They generate a short-lived CA and
server certificate in a temporary directory; no private key is stored in the
repository.

They cover HTTP, chunked responses, redirects, verified HTTPS with DER and PEM
test roots, wrong-host rejection, rejection of a private CA by the embedded
Mozilla roots, missing TLS time configuration, and truncated-file safety. They
do not start QEMU. Automatic root updates and revocation remain limitations.
ARM and QEMU runtime validation are not part of the host check.

For a focused PC runtime check, `programs/fetch/tests/fetch_qemu.py` builds a
separate `std-https-test` fetch for its private CA and a test-only launcher that
sets `MANTOS_FETCH_ROOT_STORE` only for the HTTPS child process. The supplied
production fetch remains installed for the plain-HTTP check. It installs the
pinned root and both fetch variants into a disposable image, starts one TLS
server and one HTTP server, and runs one QEMU VM with current UTC,
`-cpu qemu64,+rdrand`, and user networking with `restrict=off`. The script
checks exact response bytes and removes its temporary disk/build directory;
pass `--work-dir` outside the repository to retain the script copy, serial log,
QEMU stderr, and JSON result. It does not change production fetch defaults.

For direct SDK API validation, `programs/fetch/tests/sdk_https_qemu.py` builds a
small test-only client using `https::get`, `https::get_with_family`, and
`mantos_https_random_backend!`. It checks both APIs against separate local TLS
servers. Its optional production-fetch check invokes `/bin/fetch` through a
launcher that removes `MANTOS_FETCH_ROOT_STORE` and `MANTOS_FETCH_NOW`, so a
public download verifies the embedded Mozilla roots without test overrides. Use
`--skip-public` to run only the deterministic local checks. The script retains
its copy, build logs, serial log, and JSON result in `--work-dir` outside the
repository.

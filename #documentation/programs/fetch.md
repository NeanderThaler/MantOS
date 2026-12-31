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

HTTPS uses the maintained `rustls` and `rustls-pure` crates with TLS 1.3,
X25519, and AES-128-GCM (TLS 1.2 and other suites are not enabled in this
initial integration). Certificate-chain, hostname, and validity-time
verification are always enabled; there is no insecure mode. Set
`MANTOS_FETCH_ROOT_STORE` to the path of a DER trust anchor or a PEM bundle of
trust anchors (at most 1 MiB). No root certificate is embedded in `fetch`, and
HTTPS fails with a distinct error if the store is absent or invalid. The focused
tests generate throwaway certificates outside the repository; they are not
production trust anchors.

On MantOS, certificate time checks use the SDK's UTC `date()` call and reject an
unknown/zero date. Randomness comes only from the SDK's hardware-only
`secure_random` backend. Missing time or RNG support fails HTTPS rather than
falling back to an insecure source. Plain HTTP does not require TLS
configuration, UTC time, or RNG support. `MANTOS_FETCH_NOW` is a host-test-only
UTC override, not a MantOS runtime override.

For file downloads, progress is shown about once per second. The final line
reports bytes, elapsed seconds, and KB/s. A non-200 status, connection error,
invalid response, oversized body, or failed write produces an error and exit
status 1; only a complete successful download returns 0.

Build with `make fetch_image`. The target uses the std adapter and the shared
`tools/std/https_build.sh` machinery with the large static linker script, then
keeps the legacy artifact path expected by the PC disk manifest. `copystuff`
installs `/bin/fetch`. The fetch-local HTTP parser uses std TCP; the SDK is used
for MantOS DNS, UTC, randomness, and related platform services.

Run the focused host checks from WSL with:

```sh
python3 programs/fetch/tests/https_host.py
```

Both test scripts require OpenSSL on the host. They generate a short-lived CA and
server certificate in a temporary directory; no private key is stored in the
repository.

They cover HTTP, chunked responses, redirects, verified HTTPS, DER and PEM
roots, wrong-host rejection, missing TLS configuration, and truncated-file
safety. They do not start QEMU. Production root-store policy, automatic root
updates, revocation, and public-certificate testing remain limitations of this
initial integration. ARM and QEMU runtime validation are not part of the host
check.

For a focused PC runtime check, `programs/fetch/tests/fetch_qemu.py` builds a
test-only launcher that sets `MANTOS_FETCH_ROOT_STORE` only for the HTTPS child
process. It installs the pinned root and fetch into a disposable image, starts
one TLS server and one HTTP server, and runs one QEMU VM with current UTC,
`-cpu qemu64,+rdrand`, and user networking with `restrict=off`. The script
checks exact response bytes and removes its temporary disk/build directory;
pass `--work-dir` outside the repository to retain the script copy, serial log,
QEMU stderr, and JSON result. It does not change production fetch defaults.

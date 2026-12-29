# fetch

`fetch [-6] URL [FILE]` downloads an HTTP resource. `http://` may be omitted. Without
`FILE`, the response body is written to the console. With `FILE`, the complete
body is collected in memory and written only after a successful download, so a
truncated response does not replace an existing file. The limit is 16 MiB.

```text
fetch http://example.com/
fetch -6 http://example.com/
fetch 192.168.178.27:8000/hello /tmp/hello
fetch http://[fd42:6::2]:8000/path
```

Use `-6` to request AAAA records for names, including redirects. The HTTP `Host`
header still carries the name. DNS uses the configured IPv4 resolver.
Enclose numeric IPv6 addresses in brackets. The optional port follows the
closing bracket and defaults to 80. The `Host` header keeps the brackets.

The client sends `GET` with `Host`, `User-Agent: MantOS`, `Accept: */*`, and
`Connection: close`. It supports HTTP/1.0 and HTTP/1.1, content-length,
chunked, and connection-delimited bodies, informational responses, and up to
five redirects. HTTPS is not supported. A response without data for 30 seconds
is reported as timed out.

For file downloads, progress is shown about once per second. The final line
reports bytes, elapsed seconds, and KB/s. A non-200 status, connection error,
invalid response, oversized body, or failed write produces an error and exit
status 1; only a complete successful download returns 0.

The SDK's [HTTP module](../../programs/sdk/src/http.rs) uses the `alloc` feature.
Build with `make fetch_image`; `copystuff` installs `/bin/fetch`. The Raspberry
Pi system image includes the same program.

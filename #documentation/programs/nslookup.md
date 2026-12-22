# nslookup

`nslookup NAME [SERVER]` looks up the IPv4 addresses of a name and prints the
server, the name, and up to eight addresses. It exits with status 0 on success
and 1 on an error. `SERVER` is a dotted-quad IPv4 address; without it, the
address supplied by DHCP or the fixed network configuration is used. DNS uses
UDP port 53.

```text
nslookup example.com
nslookup example.com 10.0.2.3
```

A numeric IPv4 address is printed without sending a query. `localhost` is an
error because this network stack does not provide loopback. Names contain only
ASCII letters, digits, `-`, `_`, and dots; labels are 1–63 bytes and the name is
at most 253 bytes, with one optional final dot.

The resolver makes three attempts with 1, 2, and 4 second timeouts. Each attempt
uses a new query number and UDP source port. The numbers are mixed from timer
ticks, process ID, a counter, and a stack address; they are not cryptographically
random. Answers must have the matching number and question and come from the
connected DNS server. CNAME chains and compressed names are handled without
heap allocation. Unrelated packets are ignored while waiting; a malformed
matching answer is reported as `BadAnswer`.

The program is built by `make nslookup_image` and installed as `/bin/nslookup`
by `copystuff`. See [Networking](../network.md) and the [SDK guide](sdk.md).

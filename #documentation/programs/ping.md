# ping

`ping [-6] [-c COUNT] ADDRESS|NAME` sends ICMP echo requests once per second. The
default is four requests; `-c 0` runs until the process is interrupted. Numeric
IPv4 and IPv6 addresses are used directly. For a name, `ping` requests an IPv4
address (A) by default. Use `-6` to request an IPv6 address (AAAA) through the
configured IPv4 DNS server. Off-link IPv6 targets use the router learned from advertisements.

```text
ping 10.0.2.2
ping -c 3 10.0.2.2
ping -c 0 example.com
ping -c 1 fe80::2
ping -6 -c 1 printer.example
```

A reply is printed with two decimal places in milliseconds, for example
`Reply from 10.0.2.2: number 1, 0.42 ms`. The shortest, average, and longest
times in the summary use the same format.
A request without an answer after one second prints `No answer to number N`.
Late answers are counted if they arrive before the final summary. After the
last request, the program waits up to one second for remaining answers.

The summary contains sent and received counts, lost percentage, and shortest,
average, and longest round-trip times. The exit status is 0 if at least one
reply arrived, 1 otherwise, and 130 after Ctrl+C. Usage, DNS, missing-address, missing-cable, and
missing-route errors are reported on the console. Pinging the machine's own
address is answered locally, even without a network adapter.

The kernel keeps eight fixed process entries, each with sixteen request slots
and a fixed 32-byte payload. A reply is accepted only when its checksum, type
and code, identifier, source address, sequence, and payload all match. Duplicate
replies are ignored, and process exit releases the entry. Destination
unreachable messages are not implemented.

Ctrl+C lets `ping` print its usual summary and then end with status 130. The
first Ctrl+C asks the program to handle it; a second unanswered Ctrl+C still
ends a program immediately so that a hung program can always be stopped.

The program is built by `make ping_image` and installed as `/bin/ping` by
`copystuff`. See [Networking](../network.md) and the [SDK guide](sdk.md).

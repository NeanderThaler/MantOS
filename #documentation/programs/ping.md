# ping

`ping [-c COUNT] ADDRESS|NAME` sends ICMP echo requests once per second. The
default is four requests; `-c 0` runs until the process is interrupted. A name
is resolved through the same DNS client as `nslookup`. Numeric IPv4 addresses
are used directly.

```text
ping 10.0.2.2
ping -c 3 10.0.2.2
ping -c 0 example.com
```

A reply is printed as `Reply from 10.0.2.2: number 1, under 10 ms` when it
arrives in the same 10 ms tick, or with the measured milliseconds otherwise.
A request without an answer after one second prints `No answer to number N`.
Late answers are counted if they arrive before the final summary. After the
last request, the program waits up to one second for remaining answers.

The summary contains sent and received counts, lost percentage, and shortest,
average, and longest round-trip times. The exit status is 0 if at least one
reply arrived and 1 otherwise. Usage, DNS, missing-address, missing-cable, and
missing-route errors are reported on the console. Pinging the machine's own
address is answered locally, even without a network adapter.

The kernel keeps eight fixed process entries, each with sixteen request slots
and a fixed 32-byte payload. A reply is accepted only when its checksum, type
and code, identifier, source address, sequence, and payload all match. Duplicate
replies are ignored, and process exit releases the entry. Destination
unreachable messages are not implemented.

Ctrl+C currently makes the kernel terminate the foreground process with status
130; it does not deliver a signal to the program. Consequently an interrupted
`ping -c 0` cannot print its summary. Adding a summary on Ctrl+C requires a
separate signal/delivery design.

The program is built by `make ping_image` and installed as `/bin/ping` by
`copystuff`. See [Networking](../network.md) and the [SDK guide](sdk.md).

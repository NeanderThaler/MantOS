#!/usr/bin/env python3
"""Add wall-clock timings to the offline DNS QEMU cases."""

import time
import dns_qemu_test as dns

original = dns.run_case


def timed(process, serial, name, server, expected, timeout=20):
    started = time.monotonic()
    result = original(process, serial, name, server, expected, timeout)
    print(f"DNS {name}: {time.monotonic() - started:.6f} s", flush=True)
    return result


dns.run_case = timed
dns.main()

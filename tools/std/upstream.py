"""Build a small stdtest module from the unpatched nightly-2026-12-01 rust-src."""

import hashlib
from pathlib import Path
import re
import sys


# Review attributes and dependencies again when updating the pinned toolchain.
# These tests take no arguments, return (), and have no ignore/should_panic on MantOS.
CASES = {
    "src/thread/tests.rs": ("test_unnamed_thread", "test_named_thread"),
    "tests/thread.rs": ("available_parallelism", "sleep_until"),
    "tests/sync/barrier.rs": ("test_barrier",),
    "src/fs/tests.rs": ("file_open_not_found", "read_dir_not_found"),
    "src/net/udp/tests.rs": ("test_timeout_zero_duration",),
    "tests/time.rs": ("instant_monotonic", "instant_elapsed"),
    "src/process/tests.rs": ("test_interior_nul_in_progname_is_error", "test_process_output_fail_to_start"),
}

DIGESTS = {
    "src/thread/tests.rs": "a4b3aed2d9ee93b8a90e7ddfb233e22b41c196445b83fad6d5740d471dfdb4a7",
    "tests/thread.rs": "323842f1684289048834fab22ffb2ba193222ebcf66fcdd2c9b17fef18300a9c",
    "tests/sync/barrier.rs": "ea93e0eb4f050c153966a0918e4c99bcefeafb7be2a9ed8977e0f5a59ecb0af4",
    "src/fs/tests.rs": "bb32de6f61443f7d77567940f7ae2c878d33ade1966417c4e2e92354700d2346",
    "src/net/udp/tests.rs": "36bcf1c75316009c675fa5c42a0bc4bc31d3861269bbc568b1caa69238c818da",
    "src/net/tests.rs": "6484b7f1d81be5faf88b19fa6a33277ed5753fac32508a790e87bcbb51047c76",
    "tests/time.rs": "dab3fa3fda7c92e542c68e5b51c4ec67a99c39342c59484f4399bd5995b3715a",
    "src/process/tests.rs": "cbdc35929712c29d448822aea19780cb1f7db5c82cc055d0a79c08ebcaee66fe",
}

IMPORTS = '''use std::fs::{self, File};
use std::io::ErrorKind;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::process::Command;
use std::sync::mpsc::{channel, TryRecvError};
use std::sync::{Arc, Barrier};
use std::thread::{self, Builder};
use std::time::{Duration, Instant};
'''


def source(root, relative):
    data = (root / relative).read_bytes()
    if hashlib.sha256(data).hexdigest() != DIGESTS[relative]:
        raise ValueError(f"rust-src changed: review {relative} before updating the test selection")
    return data.decode("utf-8")


def block(text, header):
    # Only reviewed items whose closing delimiter starts in column zero.
    matches = re.findall(r"^" + re.escape(header) + r".*?^\}", text, re.M | re.S)
    if len(matches) != 1:
        raise ValueError(f"expected one upstream item: {header}")
    return matches[0]


def generate(root):
    net = source(root, "src/net/tests.rs")
    start = net.index("pub const LOCALHOST_IP4:")
    items = [IMPORTS, net[start:net.index(";", start) + 1]]
    calls = []
    for path, names in CASES.items():
        text = source(root, path)
        if path == "src/net/udp/tests.rs":
            items.append(block(text, "macro_rules! t {"))
        for name in names:
            items.append(block(text, f"fn {name}() {{"))
            calls.append(f'    {name}();\n    println!("upstream ok {name}");')
    return "\n\n".join(items) + "\n\npub fn run() {\n" + "\n".join(calls) + '\n    println!("upstream complete");\n}\n'


def verify(output):
    expected = [f"upstream ok {name}" for names in CASES.values() for name in names]
    lines = output.splitlines()
    actual = [line for line in lines if line.startswith("upstream ")]
    if actual != expected + ["upstream complete"] or any(
        line.startswith(("Program ended with status", "Program stopped by a fault")) for line in lines
    ):
        raise RuntimeError(f"incomplete Rust std test run: {output!r}")


if __name__ == "__main__":
    Path(sys.argv[2]).write_text(generate(Path(sys.argv[1])), encoding="utf-8")

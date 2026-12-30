"""Offline peers for the std socket and resolver tests."""

from contextlib import contextmanager
import socket
import struct
import subprocess

from dns_qemu_test import DnsPeer, question_name, response, wait_serial
from ping_qemu_test import type_ping_command as type_command
from qemu_regression import _mcopy, _stop_process


def check_pc_dns(disk, run_dir):
    # The regular user network would forward queries to the host resolver.
    network = run_dir / "dns-network.yml"
    network.write_text("address: 10.0.2.15/24\ngateway: 10.0.2.2\ndns: 10.0.2.2\n")
    _mcopy(disk, str(network), "::/MantOS/conf/network.yml")
    serial = run_dir / "dns-serial.log"
    serial.unlink(missing_ok=True)
    peer = DnsPeer()
    command = [
        "qemu-system-x86_64", "-display", "none", "-monitor", "stdio", "-no-shutdown",
        "-serial", f"file:{serial}", "-drive", f"file={disk},format=raw,snapshot=on",
        "-netdev", f"socket,id=net0,connect=127.0.0.1:{peer.port}", "-device", "e1000,netdev=net0",
    ]
    peer.start()
    try:
        process = subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.DEVNULL)
        try:
            wait_serial(serial, process, lambda data: b"K> " in data, "the boot shell")
            type_command(process, "msh\n")
            wait_serial(serial, process, lambda data: b"msh> " in data, "msh")
            type_command(process, "/bin/stdtest dns-test\n")
            wait_serial(serial, process, lambda data: b"dns ok" in data, "std DNS")
        finally:
            _stop_process(process)
    finally:
        peer.close()
    check_queries(peer.counts)


def check_queries(queries):
    if not {"normal.test", "cname.test"}.issubset(queries):
        raise RuntimeError(f"missing DNS queries: {queries}")
    print("dns ok: A and CNAME")


@contextmanager
def arm_udp_peer(user):
    queries = set()
    port = 18081

    def reply(segment):
        source, target, length, _ = struct.unpack_from("!4H", segment)
        data = segment[8:length]
        if target == 53:
            name = question_name(data)
            queries.add(name)
            answer = response(data, name)
        elif target == port and data == b"ping":
            answer = b"pong"
        else:
            return
        user.send_ip(17, struct.pack("!4H", target, source, len(answer) + 8, 0) + answer)

    user.udp_handler = reply
    try:
        yield port, queries
    finally:
        user.udp_handler = None


def check_arm_network(user, system):
    with arm_udp_peer(user) as (port, queries):
        user.expect("/tmp/stdtest dns-test", "dns ok\r\n")
        check_queries(queries)
        user.expect(f"/tmp/stdtest udp-test {port} {socket.inet_ntoa(system.NEIGHBOR)}", "udp ok\r\n")
    print("udp ok: ping/pong")

    user.telnet.send(b"/tmp/stdtest listen-test 18080\r\n")
    user.telnet.wait_for(b"listen ready 18080\r\n")
    connection = system.Connection(user, 18080)
    try:
        connection.send(b"GET / HTTP/1.0\r\n\r\n")
        data = connection.wait_for(b"hello")
        if data != b"HTTP/1.0 200 OK\r\nContent-Length: 5\r\n\r\nhello":
            raise RuntimeError(f"unexpected std TCP response: {data!r}")
    finally:
        connection.close()
    output = user.telnet.wait_for(b"msh> ")
    if b"listen ok" not in output:
        raise RuntimeError(f"std listener failed: {output!r}")
    print("tcp ok: GET and response")

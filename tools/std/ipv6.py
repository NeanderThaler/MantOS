"""Isolated Ethernet peer for stdtest ipv6-test. No host IP forwarding."""
import argparse
import os
from pathlib import Path
import shutil
import struct
import subprocess
import sys
import tempfile
import time
from ipaddress import IPv6Address

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'tools'))
sys.path.insert(0, str(ROOT / 'tools/checks/arm'))
sys.path.insert(0, str(ROOT / 'tools/qemu'))
from dns_qemu_test import DnsPeer, PEER_MAC, checksum, wait_serial
from ping_qemu_test import type_ping_command
from qemu_regression import _mcopy, _stop_process

PEER = IPv6Address('fe80::2').packed
GROUP = IPv6Address('ff02::1:ff00:2').packed


def pseudo(src, dst, protocol, data):
    return src + dst + struct.pack('!II', len(data), protocol) + data


class Wire:
    def __init__(self, routed=False):
        self.routed = routed
        self.seen = set()

    def receive(self, frame, send):
        guest, dst = frame[22:38], frame[38:54]
        protocol = frame[20]
        data = frame[54:54 + int.from_bytes(frame[18:20], 'big')]
        assert checksum(pseudo(guest, dst, protocol, data)) == 0

        def emit(kind, segment, source=PEER):
            offset = {58: 2, 17: 6, 6: 16}[kind]
            check = checksum(pseudo(source, guest, kind, segment)) or 65535
            segment = segment[:offset] + struct.pack('!H', check) + segment[offset+2:]
            header = struct.pack('!IHBB', 6 << 28, len(segment), kind, 255)
            send(header + source + guest + segment)

        if protocol == 58 and data[0] == 133:
            if not self.routed:
                return
            assert frame[21] == 255 and data[1] == 0 and guest[:8] == PEER[:8]
            assert dst == IPv6Address('ff02::2').packed and frame[:6] == b'\x33\x33' + dst[-4:]
            prefix = IPv6Address('fd42:6::').packed
            self.address = prefix[:8] + guest[8:]
            ra = struct.pack('!BBHBBHII', 134, 0, 0, 64, 0, 1800, 0, 0)
            ra += b'\x01\x01' + PEER_MAC
            ra += struct.pack('!BBBBIII', 3, 4, 64, 0xc0, 3600, 1800, 0) + prefix
            emit(58, ra)
            self.seen.add('RS')
            return
        if protocol == 58 and data[0] == 135 and guest == bytes(16):
            assert frame[21] == 255 and len(data) == 24
            if self.routed and data[8:24] == self.address:
                self.seen.add('DAD')
            return

        def udp(payload):
            emit(17, struct.pack('!HHHH', 18081, self.udp_port, len(payload)+8, 0) + payload)

        def tcp(src, dest, seq, ack, flags, payload=b''):
            emit(6, struct.pack('!HHIIBBHHH', src, dest, seq, ack & 0xffffffff,
                                80, flags, 8192, 0, 0) + payload, dst)

        if protocol == 58 and data[0] == 135:
            assert dst == GROUP and frame[21] == 255 and data[8:24] == PEER
            assert frame[:6] == b'\x33\x33' + GROUP[-4:]
            assert data[24:] == b'\x01\x01' + frame[6:12]
            if not self.routed:
                self.seen.add('NS')
            emit(58, struct.pack('!BBHI', 136, 0, 0, 0x60000000) + PEER + b'\x02\x01' + PEER_MAC)
            if self.routed:
                return
            emit(58, b'\x80\0\0\0\x12\x34\0\1echo6')
            return
        assert frame[:6] == PEER_MAC
        if self.routed:
            assert guest == self.address and dst == IPv6Address('2001:db8:42::80').packed
            assert protocol == 6
        else:
            assert guest[:8] == PEER[:8] and guest != PEER and dst == PEER
        if protocol == 58:
            assert data[0] == 129 and data[4:] == b'\x12\x34\0\1echo6'
            self.seen.add('echo')
        elif protocol == 17:
            self.udp_port, port, length, check = struct.unpack('!4H', data[:8])
            assert port == 18081 and length == len(data) and check
            if data[8:] == b'udp-six':
                self.seen.add('UDP')
                udp(b'six-udp')
            else:
                assert data[8:] == b'listening'
                tcp(18083, 18082, 800, 0, 2)
        elif protocol == 6:
            src, dest, seq, ack, size, flags = struct.unpack('!HHIIBB', data[:14])
            payload = data[(size >> 4)*4:]
            if self.routed:
                assert dest == 80
                if flags == 2:
                    tcp(dest, src, 500, seq+1, 18)
                elif payload:
                    assert ack == 501 and payload.startswith(b'GET / HTTP/1.1\r\nHost: routed.test\r\n')
                    self.seen.add('HTTP')
                    body = b'routed IPv6 works'
                    reply = b'HTTP/1.1 200 OK\r\nContent-Length: %d\r\n\r\n' % len(body) + body
                    tcp(dest, src, ack, seq+len(payload), 24, reply)
                elif flags & 1:
                    tcp(dest, src, ack, seq+1, 17)
            elif flags == 2 and dest == 18081:
                tcp(dest, src, 500, seq+1, 18)
            elif flags == 18 and src == 18082:
                assert ack == 801 and dest == 18083
                tcp(dest, src, 801, seq+1, 16)
                tcp(dest, src, 801, seq+1, 24, b'server-six')
            elif payload and dest == 18081:
                assert payload == b'client-six' and ack == 501
                self.seen.add('client')
                tcp(dest, src, ack, seq+len(payload), 24, b'six-client')
            elif payload and dest == 18083:
                assert payload == b'six-server' and ack == 811
                self.seen.add('listener')
                tcp(dest, src, ack, seq+len(payload), 16)
                udp(b'confirmed')
            elif flags & 1:
                tcp(dest, src, ack, seq+1, 17)

    def verify(self):
        expected = {'RS', 'DAD', 'HTTP'} if self.routed else {'NS', 'echo', 'UDP', 'client', 'listener'}
        assert self.seen == expected, self.seen
        print('PASS: IPv6', sorted(self.seen))


def pc(directory, disk, binary=None):
    wire = Wire(routed=binary is None)

    class Peer(DnsPeer):
        def frame(self, frame, connection):
            def send(packet):
                reply = frame[6:12] + PEER_MAC + b'\x86\xdd' + packet
                connection.sendall(struct.pack('!I', len(reply)) + reply)
            if frame[12:14] == b'\x86\xdd':
                wire.receive(frame, send)
            else:
                super().frame(frame, connection)

    image = directory / 'test.img'
    shutil.copyfile(disk, image)
    if binary:
        _mcopy(image, str(binary), '::/bin/stdtest')
    settings = directory / 'network.yml'
    settings.write_text('address: 10.0.2.15/24\ngateway: 10.0.2.2\ndns: 10.0.2.2\n')
    _mcopy(image, str(settings), '::/MantOS/conf/network.yml')
    serial = directory / 'serial.log'
    peer = Peer()
    peer.start()
    try:
        process = subprocess.Popen([
            'qemu-system-x86_64', '-display', 'none', '-monitor', 'stdio', '-no-shutdown',
            '-serial', f'file:{serial}', '-drive', f'file={image},format=raw,snapshot=on',
            '-netdev', f'socket,id=n,connect=127.0.0.1:{peer.port}', '-device', 'e1000,netdev=n',
        ], stdin=subprocess.PIPE, stdout=subprocess.DEVNULL)
        try:
            wait_serial(serial, process, lambda data: b'K> ' in data, 'boot')
            type_ping_command(process, 'msh\n')
            wait_serial(serial, process, lambda data: b'msh> ' in data, 'msh')
            if wire.routed:
                from fetch_qemu_test import command
                deadline = time.monotonic() + 12
                while b'IPv6: fd42:6:' not in command(process, serial, 'ip'):
                    if peer.error or time.monotonic() >= deadline:
                        raise RuntimeError('SLAAC did not complete')
                    time.sleep(0.25)
                output = command(process, serial, 'fetch -6 http://routed.test/')
                assert b'routed IPv6 works' in output
            else:
                for command, expected in [('/bin/stdtest dns-test', b'dns ok'),
                                          ('/bin/stdtest ipv6-test', b'ipv6 payloads ok')]:
                    type_ping_command(process, command+'\n')
                    wait_serial(serial, process, lambda data: expected in data, command, 30)
        finally:
            _stop_process(process)
    finally:
        peer.close()
    wire.verify()


def arm(directory, binary):
    import check_system as system
    from check_native_log import device_tree
    from std.network import check_arm_network
    from dns_qemu_test import question_name, response
    system.PASSWORD = os.urandom(16).hex().encode()
    wire = Wire()
    subprocess.run([sys.executable, 'tools/build/arm_build.py', '--system', '--serial-network',
                    '--seconds', '0', '--dns', '.'.join(map(str, system.NEIGHBOR))],
                   cwd=ROOT, env=dict(os.environ, MANTOS_PASSWORD=system.PASSWORD.decode()), check=True)
    image = ROOT / 'kernel/arm/rust/target/kernel/armv6-none-eabi/mantos-system-serial.bin'
    stick = directory / 'stick.img'
    system.make_usb_fat32(stick)
    subprocess.run(['mcopy', '-o', '-i', f'{stick}@@4096', str(binary), '::/stdtest'], check=True)

    def session(user):
        user.expect('cat < /usb/stdtest > /tmp/stdtest', '')
        check_arm_network(user, system)
        def dns(segment):
            source, target, length, _ = struct.unpack_from('!4H', segment)
            if target == 53:
                query = segment[8:length]
                answer = response(query, question_name(query))
                user.send_ip(17, struct.pack('!4H', 53, source, len(answer)+8, 0) + answer)

        user.udp_handler = dns
        user.ipv6_handler = lambda frame: wire.receive(frame, lambda data: user.send(0x86dd, data))
        output = user.command('/tmp/stdtest ipv6-test')
        assert 'ipv6 payloads ok' in output, output

    user = system.StickUser(directory, session)
    user.thread.start()
    user.machine = system.System('qemu-system-arm', image, device_tree(), directory, user, storage=stick)
    try:
        user.thread.join(180)
        assert not user.thread.is_alive(), 'ARM timeout'
        assert user.error is None, user.error
    finally:
        user.machine.process.kill()
        user.machine.process.wait()
    wire.verify()


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('stdtest', nargs='?', type=Path, help='omit with --disk for routed fetch')
    parser.add_argument('--disk', type=Path, help='PC disk; omit to build and run ARMv6')
    args = parser.parse_args()
    if not args.disk and not args.stdtest:
        parser.error('provide --disk or an ARM stdtest binary')
    with tempfile.TemporaryDirectory() as temporary:
        if args.disk:
            pc(Path(temporary), args.disk, args.stdtest)
        else:
            arm(Path(temporary), args.stdtest)

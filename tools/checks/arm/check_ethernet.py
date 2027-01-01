"""Run the ARM Ethernet image against a deterministic B+ peripheral model."""

import argparse
import io
import json
import os
from dataclasses import dataclass
from pathlib import Path
import socket
import struct
import sys

from unicorn import Uc, UC_ARCH_ARM, UC_MODE_ARM, UC_HOOK_MEM_READ, UC_HOOK_MEM_WRITE
from unicorn.arm_const import UC_CPU_ARM_1176, UC_ARM_REG_R2

from check_probe import ACT, GPIO, PM, TIMER, read_symbols

sys.path.insert(0, str(Path(__file__).resolve().parents[3] / "tools/pi"))
import pi_boot_trace
import pi_diagnostics


BASE = 0x8000
DT = 0x1000000
MAIL = 0x2000B880
USB = 0x20980000
MAC = bytes.fromhex("020000000001")


@dataclass(frozen=True)
class Network:
    ips: bytes = bytes.fromhex("c0000201 c0000202")
    peer: bytes = bytes.fromhex("020000000002")
    run_id: int = 0x01020304


CHALLENGE_MAGIC = b"MTCH0001"
ACK_MAGIC = b"MTACK001"


def _internet_checksum(data):
    if len(data) % 2:
        data += b"\0"
    total = sum(value for value, in struct.iter_unpack("!H", data))
    while total > 0xFFFF:
        total = (total >> 16) + (total & 0xFFFF)
    return (~total) & 0xFFFF


def _challenge_frame(network, run_id, token):
    payload = CHALLENGE_MAGIC + struct.pack("!I", run_id) + token
    udp = struct.pack("!HHHH", 5000, 5001, len(payload) + 8, 0) + payload
    pseudo = network.ips[4:] + network.ips[:4] + b"\0\x11" + udp[4:6] + udp
    udp = udp[:6] + struct.pack("!H", _internet_checksum(pseudo) or 0xFFFF) + udp[8:]
    ip = bytearray(20)
    ip[0] = 0x45
    ip[2:4] = struct.pack("!H", len(udp) + 20)
    ip[8] = 64
    ip[9] = 17
    ip[12:20] = network.ips[4:] + network.ips[:4]
    ip[10:12] = struct.pack("!H", _internet_checksum(bytes(ip)))
    return MAC + network.peer + b"\x08\x00" + bytes(ip) + udp


def device_tree(ram=0x1C000000, reserve=False):
    """Build just the firmware-supplied nodes the trial consumes."""
    nodes = bytearray()
    strings = bytearray()

    def words(*values):
        return struct.pack(f">{len(values)}I", *values)

    def pad(data):
        return data + bytes(-len(data) % 4)

    def prop(name, value):
        nodes.extend(words(3, len(value), len(strings)) + pad(value))
        strings.extend(name + b"\0")

    nodes.extend(words(1, 0))
    prop(b"compatible", b"raspberrypi,model-b-plus\0brcm,bcm2835\0")
    prop(b"#address-cells", words(1))
    prop(b"#size-cells", words(1))
    nodes.extend(words(1) + pad(b"soc\0"))
    prop(b"ranges", words(0x7E000000, 0x20000000, 0x2000000))
    prop(b"dma-ranges", words(0x80000000, 0, 0x20000000, 0x7E000000, 0x20000000, 0x2000000))
    nodes.extend(words(2, 1) + pad(b"memory@0\0"))
    prop(b"reg", words(0, ram))
    nodes.extend(words(2, 2, 9))
    reserved = words(0, BASE if reserve else 0, 0, 4096, 0, 0, 0, 0)
    start = 40 + len(reserved)
    end = start + len(nodes)
    header = words(0xD00DFEED, end + len(strings), start, end, 40, 17, 16, 0, len(strings), len(nodes))
    return header + reserved + nodes + strings


class Lan9514:
    """Control, hub and NIC replies. Addresses 1 and 2 are assigned by the guest."""

    def __init__(self, fault, network):
        self.fault = fault
        self.network = network
        self.hub_reset = False
        self.port_change = 1
        self.configured = set()
        self.registers = {}
        self.frames = []
        self.received = []
        self.sent_arp = False
        self.arp_replied = False
        self.mant_frames = 0
        self.challenge_polls = 0
        self.ack_frames = 0
        self.challenge_token = os.urandom(20) if not fault else None
        self.phy = [0] * 32
        self.phy[18] = 0x00C1
        self.phy[31] = 0x18
        self.phy_reset_pending = False
        self.phy_reset_cleared = False
        self.phy_reset_reads = 0
        self.phy_writes = []
        self.events = []

    def phy_read(self, reg):
        if reg == 0 and self.phy_reset_pending:
            value = self.phy[0]
            self.phy_reset_reads += 1
            self.events.append(("phy-read", reg, value))
            self.phy_reset_pending = False
            self.phy_reset_cleared = True
            self.phy[0] = 0
            return value
        value = self.phy[reg]
        if reg == 1:
            if self.fault == "link-down":
                value = 4 if self.phy[1] == 4 else 0
                self.phy[1] = 4
            else:
                value = 0x24
                self.phy[1] = value
        self.events.append(("phy-read", reg, value))
        return value

    def phy_write(self, reg, value):
        value &= 0xFFFF
        if reg == 18:
            assert value == 0x00E1
        elif reg == 4:
            assert value == 0x01E1
        elif reg == 0:
            assert value in (0x8000, 0x1200)
        self.phy_writes.append((reg, value))
        self.events.append(("phy-write", reg, value))
        self.phy[reg] = value
        if reg == 0 and value == 0x8000:
            self.phy_reset_pending = True
            self.phy_reset_cleared = False

    def check_link(self):
        assert self.phy_writes == [(18, 0x00E1), (0, 0x8000), (4, 0x01E1), (0, 0x1200)]
        assert self.phy_reset_reads >= 1 and self.phy_reset_cleared
        assert self.phy[0] == 0x1200 and self.phy[4] == 0x01E1
        assert self.phy[18] == 0x00E1 and self.phy[31] & 0x1C in (0x14, 0x18)
        assert self.phy[1] & 0x24 == 0x24
        assert self.registers[0x100] & 0x10000C == 0x10000C
        assert self.registers[0x10] & 4
        reset_write = self.events.index(("phy-write", 0, 0x8000))
        advertise = self.events.index(("phy-write", 4, 0x01E1))
        control = self.events.index(("phy-write", 0, 0x1200))
        assert reset_write < advertise < control
        reset_reads = [i for i, event in enumerate(self.events)
                       if event[0] == "phy-read" and event[1] == 0]
        assert any(reset_write < i < advertise and self.events[i][2] & 0x8000
                   for i in reset_reads)
        assert any(reset_write < i < advertise and not self.events[i][2] & 0x8000
                   for i in reset_reads)
        status_reads = [i for i, event in enumerate(self.events)
                        if event[0] == "phy-read" and event[1] == 1]
        special_reads = [i for i, event in enumerate(self.events)
                         if event[0] == "phy-read" and event[1] == 31]
        mac_writes = [i for i, event in enumerate(self.events)
                      if event[0] == "register-write" and event[1] == 0x100]
        assert status_reads and special_reads and mac_writes
        assert control < min(status_reads) < min(special_reads) < min(mac_writes)

    def verify_effects(self):
        self.check_link()
        assert self.registers[0x108] == int.from_bytes(MAC[:4], "little")
        assert self.registers[0x104] == int.from_bytes(MAC[4:], "little")
        assert self.registers[0x100] == 0x18000C  # Full duplex, all multicast, TX and RX
        assert self.registers[0x10] == 4
        assert self.registers[0x14] == 0x1000
        assert self.registers[0x20] == 0
        assert self.registers[0x120] == 0x8100
        assert self.registers[0x130] == 0

    def control(self, address, setup, data):
        rt, req, value, index, size = setup
        if (rt, req) == (0x80, 6):
            if value == 0x100:
                assert address == 0
                if not self.hub_reset:
                    return bytes.fromhex("12010002 09000240 24041495 00020000 0001")
                product = 0xEC00 if self.fault != "wrong-nic" else 0x9999
                return bytes.fromhex("12010002 ff000140 2404") + struct.pack("<H", product) + bytes.fromhex("000200000001")
            assert value == 0x200 and address in (1, 2)
            # Both alternate settings and the NIC endpoints observed on this B+.
            if address == 1:
                return bytes.fromhex("09022900010100e001 090400000109000100 0705810301000c "
                                     "090400010109000200 0705810301000c")[:size]
            return bytes.fromhex("09022700010100e001 0904000003ff00ff00 07058102000200 07050202000200 07058303100004")[:size]
        if (rt, req) == (0, 5):
            assert address == 0 and value == (2 if self.hub_reset else 1)
        elif (rt, req) == (0, 9):
            assert value == 1
            self.configured.add(address)
        elif (rt, req) == (0xA0, 6):
            assert value == 0x2900 and address == 1 and 1 in self.configured
            return bytes.fromhex("0929050d00320102ff")
        elif (rt, req) == (0xA3, 0):
            assert address == 1 and index == 1
            return struct.pack("<HH", 0x503 if self.hub_reset else 0x101, self.port_change)
        elif rt == 0x23:
            assert address == 1 and index == 1
            if req == 1:
                self.port_change &= ~(1 << (value - 16))
            elif req == 3 and value == 4:
                self.hub_reset, self.port_change = True, 16
            else:
                assert (req, value) == (3, 8)
        elif (rt, req) == (0xC0, 0xA1):
            assert address == 2 and 2 in self.configured and size == 4
            if index == 0x14:
                self.registers[index] &= ~8
            elif index == 0x20:
                self.registers[index] &= ~0x10
            elif index == 0x114 and self.registers.get(index, 0) & 1:
                val = self.registers[index]
                reg = (val >> 6) & 31
                if not val & 2:
                    self.registers[0x118] = self.phy_read(reg)
                self.registers[index] = val & ~1
            return struct.pack("<I", self.registers.get(index, 0))
        elif (rt, req) == (0x40, 0xA0):
            assert address == 2 and 2 in self.configured and size == 4
            val, = struct.unpack("<I", data)
            assert index in (0x10, 0x14, 0x20, 0x100, 0x104, 0x108, 0x114, 0x118, 0x120, 0x130)
            if index in (0x14, 0x20):
                val &= ~0x18
            if index == 0x114:
                assert val >> 11 == 1
                reg = (val >> 6) & 31
                if val & 2:
                    self.phy_write(reg, self.registers[0x118] & 0xFFFF)
            self.registers[index] = val
            self.events.append(("register-write", index, val))
        else:
            raise AssertionError(f"Unexpected setup {setup} for {address}")
        return b""

    def bulk(self, ep, incoming, data):
        assert 2 in self.configured and self.registers[0x100] & 12 == 12
        assert self.registers[0x108] == int.from_bytes(MAC[:4], "little")
        assert self.registers[0x104] == int.from_bytes(MAC[4:], "little")
        if incoming:
            assert ep == 1
            if self.mant_frames < 6:
                assert self.mant_frames in (3, 4, 5)
                if self.mant_frames == 3:
                    assert not self.sent_arp
                    self.sent_arp = True
                    peer, ips = self.network.peer, self.network.ips
                    request = b"\xff" * 6 + peer + bytes.fromhex("0806 0001 0800 0604 0001")
                    request += peer + ips[4:] + bytes(6) + ips[:4]
                    return struct.pack("<I", 64 << 16) + request.ljust(64, b"\0")
                assert self.sent_arp and self.arp_replied
                return b""
            assert self.arp_replied and self.mant_frames == 6
            self.challenge_polls += 1
            assert self.challenge_polls <= 160
            if self.challenge_polls == 1:
                assert self.challenge_token is not None and len(self.challenge_token) == 20
                frame = _challenge_frame(self.network, self.network.run_id, self.challenge_token)
                self.received.append(frame)
                return struct.pack("<I", (len(frame) + 4) << 16) + frame + bytes(4)
            return b""
        assert ep == 2
        prefix, size = struct.unpack_from("<II", data)
        assert size == len(data) - 8 and prefix == (0x3000 | size)
        frame = data[8:]
        self.frames.append(frame)
        if frame[12:14] == b"\x08\x06":
            assert frame[:6] == self.network.peer and frame[6:12] == MAC
            self.arp_replied = True
        elif frame[12:14] == b"\x08\x00":
            if frame[42:46] == b"MANT":
                self.mant_frames += 1
            elif frame[42:50] == ACK_MAGIC:
                assert self.challenge_polls == 1 and len(self.received) == 1
                assert frame[50:54] == struct.pack("!I", self.network.run_id)
                assert frame[54:74] == self.challenge_token
                self.ack_frames += 1
        return b""


def checksum_ok(data):
    if len(data) % 2:
        data += b"\0"
    total = sum(v for v, in struct.iter_unpack("!H", data))
    while total > 0xFFFF:
        total = (total >> 16) + (total & 0xFFFF)
    return total == 0xFFFF


def verify_frames(frames, network, events_json=None, expected_ack=None, challenge_frame=None):
    """Validate actual USB TX bytes, optionally including one challenge ACK."""
    peer, ips = network.peer, network.ips
    replies = 0
    acknowledgements = []
    datagrams = []
    native_exchange = None
    if challenge_frame is not None:
        assert len(challenge_frame) == 74
        assert challenge_frame[:14] == MAC + peer + b"\x08\x00"
        challenge_ip = challenge_frame[14:34]
        challenge_udp = challenge_frame[34:]
        challenge_payload = challenge_udp[8:]
        assert challenge_ip[0] == 0x45 and challenge_ip[9] == 17
        assert challenge_ip[12:20] == ips[4:] + ips[:4]
        assert int.from_bytes(challenge_ip[2:4], "big") == len(challenge_frame) - 14
        assert checksum_ok(challenge_ip)
        assert struct.unpack("!HHH", challenge_udp[:6]) == (5000, 5001, len(challenge_udp))
        assert challenge_udp[6:8] != b"\0\0"
        assert checksum_ok(ips[4:] + ips[:4] + b"\0\x11" + challenge_udp[4:6] + challenge_udp)
        assert challenge_payload[:12] == CHALLENGE_MAGIC + struct.pack("!I", network.run_id)
        assert len(challenge_payload) == 32 and expected_ack == ACK_MAGIC + challenge_payload[8:]
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as rx, socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as tx:
        rx.bind(("127.0.0.1", 0))
        tx.bind(("127.0.0.1", 0))
        sequence = 0
        for frame in frames:
            assert frame[:12] == peer + MAC
            if frame[12:14] == b"\x08\x06":
                assert frame[14:] == bytes.fromhex("0001 0800 0604 0002") + MAC + ips[:4] + peer + ips[4:]
                replies += 1
                continue
            ip, udp = frame[14:34], frame[34:]
            assert frame[12:14] == b"\x08\x00" and ip[0] == 0x45 and ip[9] == 17
            assert ip[12:20] == ips and int.from_bytes(ip[2:4], "big") == len(frame) - 14
            assert checksum_ok(ip)
            assert struct.unpack("!HHH", udp[:6]) == (5001, 5000, len(udp))
            assert udp[6:8] != b"\0\0" and checksum_ok(ips + b"\0\x11" + udp[4:6] + udp)
            payload = udp[8:]
            if payload.startswith(ACK_MAGIC):
                assert expected_ack is not None and payload == expected_ack
                assert ip[4:6] == b"\0\x06"
                if challenge_frame is not None:
                    assert len(frame) == len(challenge_frame) == 74
                    assert frame[:6] == challenge_frame[6:12] == peer
                    assert frame[6:12] == challenge_frame[:6] == MAC
                    assert ip[12:20] == ips
                    assert challenge_frame[26:34] == ips[4:] + ips[:4]
                    assert ip[12:20] == challenge_frame[30:34] + challenge_frame[26:30]
                    assert udp[:4] == challenge_frame[36:38] + challenge_frame[34:36]
                    assert udp[:4] == struct.pack("!HH", 5001, 5000)
                    assert udp[4:6] == challenge_frame[38:40] == struct.pack("!H", len(udp))
                    assert udp[8:16] == ACK_MAGIC
                    assert challenge_frame[42:50] == CHALLENGE_MAGIC
                    assert udp[16:20] == challenge_frame[50:54] == struct.pack("!I", network.run_id)
                    assert udp[20:] == challenge_frame[54:74]
                acknowledgements.append(frame)
                continue
            assert pi_diagnostics.decode_datagram(payload).sequence == sequence
            sequence += 1
            tx.sendto(payload, rx.getsockname())
            datagrams.append({"hex": payload.hex(), "sender": tx.getsockname()[0]})
        assert sequence == 6
        assert len(acknowledgements) == (1 if expected_ack is not None else 0)
        if challenge_frame is not None:
            assert len(acknowledgements) == 1
            native_exchange = {
                "challenge_frame_hex": challenge_frame.hex(),
                "ack_frame_hex": acknowledgements[0].hex(),
            }
        events = pi_diagnostics.verify_trial(rx, tx.getsockname(), network.run_id, 2, stdout=io.StringIO())
    assert replies == 1 and [e.kind for e in events] == [1, 2, 3, 3, 3, 3]
    assert events[0].payload == "MantOS ARMv6 ethernet-v1"
    assert all(a.elapsed_ms <= b.elapsed_ms < 12000 for a, b in zip(events, events[1:]))
    if events_json is not None:
        evidence = {
            "ok": True,
            "datagrams": datagrams,
            "events": [vars(event) for event in events],
        }
        if native_exchange is not None:
            evidence["native_exchange"] = native_exchange
        with Path(events_json).open("x", encoding="utf-8") as stream:
            json.dump(evidence, stream, indent=2, sort_keys=True)
            stream.write("\n")
    print("Verified six MANT events via loopback and one peer-specific ARP reply"
          + (" and one challenge ACK" if expected_ack is not None else ""))


class Model:
    """Synchronous high-speed transfers, not a model of real bus timing."""

    def __init__(self, cpu, symbols, fault, network):
        self.cpu = cpu
        self.symbols = symbols
        self.fault = fault
        self.nic = Lan9514(fault, network)
        self.elapsed = 0
        self.powered = False
        self.watchdog = []
        self.led = []
        self.led_times = []
        self.regs = {
            0x00C: 0x1700,
            0x010: 1 << 31,  # reset idle
            0x014: 1,  # host mode
            0x040: 0x4F54280A,
            0x048: 0x228DDD50,  # GHWCFG2-4 read on the physical B+
            0x04C: 0x0FF000E8,
            0x050: 0x1FF00020,
            0x440: 1,  # connected, not enabled until reset
        }
        self.setup = None
        self.status_phase = False
        self.toggles = {1: 0, 2: 0, 17: 0, 18: 0}
        self.gusbcfg_writes = []
        self.hfir_writes = []
        self.nyet = None
        self.nyet_count = 0
        self.accepted_out = set()
        self.regs[0x404] = 60000
        self.mail_requests = []
        self.replies = []

    def dma(self, address, length):
        assert address >> 29 == 4, f"unexpected bus alias: {address:#x}"
        physical = address - 0x80000000
        assert self.symbols["__bss_start"] <= physical
        assert physical + length <= self.symbols["__bss_end"]
        return physical

    def mailbox(self, message):
        assert message & 15 == 8 and len(self.watchdog) == 3
        self.mail_requests.append(message)
        if self.fault == "no-mail":
            return
        # The other aliases reach the same RAM; only DMA is limited to one.
        addr = self.dma(message & 0x3FFFFFF0 | 0x80000000, 32)
        fields = list(struct.unpack("<8I", self.cpu.mem_read(addr, 32)))
        tag, value = fields[2], fields[5:7]
        assert fields[:2] == [32, 0] and fields[3:5] == [8, 0] and fields[7] == 0
        fields[1] = 0x80000000
        if tag == 1:
            fields[4:6] = 0x80000004, 0x6AA809C1
        elif tag == 0x10003:
            fields[4:7] = 0x80000006, *struct.unpack("<II", MAC + bytes(2))
        else:
            assert (tag, value) == (0x28001, [3, 1])
            fields[4] = 0x80000008
            self.powered = True
        self.cpu.mem_write(addr, struct.pack("<8I", *fields))
        # The address form of a reply is not guaranteed.
        self.replies.append(message & 0x3FFFFFFF)

    def channel(self, channel, char):
        regs = self.regs
        regs[channel] = char & 0x3FFFFFFF
        if self.fault == "stuck-channel":
            regs[channel + 8] = 0
            return
        if char & (1 << 30):
            regs[channel + 8] = 2
            return
        assert regs[0x440] & 5 == 5 and regs[8] & (1 << 5)
        incoming = bool(char & (1 << 15))
        address = (char >> 22) & 127
        ep = (char >> 11) & 15
        max_packet = char & 2047
        transfer = regs[channel + 16]
        if self.nyet is not None:
            assert (transfer >> 19) & 1023 == 1
            assert (transfer >> 29) & 3 == self.nyet[0]
        size = transfer & 0x7FFFF
        packets = (transfer >> 19) & 1023
        pid = (transfer >> 29) & 3
        ping = bool(transfer & (1 << 31))
        assert max_packet == (512 if ep else 64)
        assert packets == 1
        assert not ping or not incoming
        assert regs[0x404] & 0xFFFF == 7499
        assert regs[0x440] & 5 == 5 and regs[0x440] & 0x60000 == 0
        assert regs[0x00C] & 0x7 == 7 and (regs[0x00C] >> 10) & 0xF == 9
        ptr = self.dma(regs[channel + 20], size)
        data = bytes(self.cpu.mem_read(ptr, size)) if not incoming else b""
        reply = b""
        if ep:
            assert self.setup is None and address == 2 and (char >> 18) & 3 == 2
            direction = 16 if incoming else 0
            assert pid == self.toggles[ep + direction]
            if self.fault == "tx-stall" and not incoming:
                regs[channel + 8] = 0x0a
                return
            if not incoming and self.nyet_count == 0:
                self.nyet = (pid, data, channel)
                self.nyet_count = 1
                regs[channel + 8] = 0x42  # halted + NYET; packet not accepted
                return
            if not incoming and self.nyet is not None:
                assert self.nyet == (pid, data, channel)
                assert ping
                self.nyet = None
                self.nyet_count = 2
            if not incoming:
                accepted = (pid, data, channel)
                assert accepted not in self.accepted_out, "resend of accepted OUT packet"
                self.accepted_out.add(accepted)
            reply = self.nic.bulk(ep, incoming, data)
            if incoming and not reply:
                regs[channel + 8] = 0x12  # NAK + halted
                return
            self.toggles[ep + direction] ^= 2
        elif pid == 3:
            assert self.setup is None and not incoming and size == 8
            self.setup = struct.unpack("<BBHHH", data)
            self.status_phase = self.setup[-1] == 0
        else:
            assert self.setup and pid == 2
            length = self.setup[-1]
            if self.status_phase:
                assert incoming != bool(self.setup[0] & 128) and not data
                if length == 0:
                    self.nic.control(address, self.setup, b"")
                self.setup = None
            else:
                assert incoming == bool(self.setup[0] & 128)
                if not incoming:
                    assert len(data) == length
                reply = self.nic.control(address, self.setup, data)
                assert len(reply) == (length if incoming else 0)
                self.status_phase = True
        if incoming:
            assert len(reply) <= size
            self.cpu.mem_write(ptr, reply)
        used = len(reply) if incoming else size
        remaining = packets - max(1, (used + max_packet - 1) // max_packet)
        regs[channel + 16] = (size - used) | (remaining << 19) | ((pid ^ 2) << 29)
        regs[channel + 8] = 3  # transfer complete + halted

    def write(self, cpu, access, addr, size, value, user):
        if BASE <= addr < self.symbols["__stack_top"]:
            assert self.symbols["__bss_start"] <= addr and len(self.watchdog) == 3
            return
        assert size == 4
        if PM <= addr < PM + 4096:
            self.watchdog.append((addr - PM, value))
            return
        if GPIO <= addr < GPIO + 4096:
            assert len(self.watchdog) == 3
            self.led.append((addr - GPIO, value))
            self.led_times.append(self.elapsed)
            return
        if addr == MAIL + 0x20:
            self.mailbox(value)
            return
        assert self.powered and USB <= addr < USB + 65536, f"unexpected MMIO write {addr:#x}"
        off = addr - USB
        if off == 0x010:
            if value == 1:
                self.regs[off] = 1 if self.fault == "stuck-reset" else 1 << 31
                if self.fault != "stuck-reset":
                    self.regs[0x00C] = 0x1700
                    self.regs[0x404] = 60000
                    self.regs[0x014] = 1
            elif value & 0x30:
                self.regs[off] = 0
            else:
                self.regs[off] = 1 << 31
        elif off == 0x00C:
            assert value & 0x7 == 7 and (value >> 10) & 0xF == 9
            self.gusbcfg_writes.append(value)
            self.regs[off] = value
        elif off == 0x404:
            enabled = bool(self.regs[0x440] & 4)
            assert enabled and value & 0xFFFF == 7499
            assert self.regs[off] & 0xFFFF != 7499
            self.hfir_writes.append((self.regs[off], value, enabled))
            self.regs[off] = value
        elif off == 0x440:
            previous = self.regs[off]
            self.regs[off] = (value & 0x1100) | int(self.fault != "no-hub")
            if not value & 0x100 and previous & 0x104:
                self.regs[off] |= 4
        elif off == 0x014:
            self.regs[off] = 1
        elif 0x500 <= off < 0x700 and off % 32 == 8:
            self.regs[off] = self.regs.get(off, 0) & ~value
        elif 0x500 <= off < 0x700 and off % 32 == 0 and value & (1 << 31):
            self.channel(off, value)
        else:
            self.regs[off] = value

    def read(self, cpu, access, addr, size, value, user):
        if addr == TIMER + 4:
            self.elapsed += 100
            if self.elapsed >= 12_000_000:
                cpu.emu_stop()
            result = (0xFFFF0000 + self.elapsed) & 0xFFFFFFFF
        elif USB <= addr < USB + 65536:
            assert self.powered
            result = self.regs.get(addr - USB, 0)
        elif addr == MAIL + 0x18:
            result = 0 if self.replies else 1 << 30
        elif addr == MAIL:
            result = self.replies.pop(0)
        else:
            return
        cpu.mem_write(addr, struct.pack("<I", result))


def run(image, symbols, fault, expected, network, trace_dir=None, events_json=None, dtb=None):
    cpu = Uc(UC_ARCH_ARM, UC_MODE_ARM)
    cpu.ctl_set_cpu_model(UC_CPU_ARM_1176)
    cpu.mem_map(BASE, 65536)
    cpu.mem_write(BASE, image)
    if fault is None and dtb is not None:
        tree = dtb.read_bytes()
    else:
        tree = device_tree(0 if fault == "no-ram" else 0x1C000000, fault == "reserved")
    if fault == "bad-dma":
        tree = tree.replace(struct.pack(">III", 0x80000000, 0, 0x20000000),
                            struct.pack(">III", 0x40000000, 0, 0x20000000))
    cpu.mem_map(DT, (len(tree) + 4095) & ~4095)
    cpu.mem_write(DT, tree)
    cpu.reg_write(UC_ARM_REG_R2, DT)
    for page in (TIMER, PM, GPIO, MAIL & ~4095):
        cpu.mem_map(page, 4096)
    cpu.mem_map(USB, 65536)
    model = Model(cpu, symbols, fault, network)
    cpu.hook_add(UC_HOOK_MEM_WRITE, model.write)
    cpu.hook_add(UC_HOOK_MEM_READ, model.read, begin=TIMER)
    cpu.emu_start(BASE, BASE + len(image), count=5_000_000)
    result = int.from_bytes(cpu.mem_read(symbols["ETHERNET_RESULT"], 4), "little")
    assert model.watchdog == [(0x20, 0x5A000000), (0x24, 0x5A0C0000), (0x1C, 0x5A000020)]
    assert result == expected, (fault, model.elapsed, hex(result))
    if not fault:
        model.nic.verify_effects()
        assert model.nyet_count == 2 and model.nyet is None
        assert model.nic.challenge_polls == 1
        assert len(model.nic.received) == 1
        assert model.nic.received[0][42:] == (
            CHALLENGE_MAGIC + struct.pack("!I", network.run_id) + model.nic.challenge_token)
        assert len(model.nic.challenge_token) == 20
        assert model.nic.ack_frames == 1
        assert model.hfir_writes == [(60000, 0x1D4B, True)]
        assert len(model.gusbcfg_writes) >= 2
        assert all(value & 7 == 7 and (value >> 10) & 0xF == 9
                   for value in model.gusbcfg_writes)
    stage = {None: 0, "no-ram": 1, "reserved": 1, "bad-dma": 1, "no-mail": 2,
             "stuck-reset": 3, "no-hub": 3, "stuck-channel": 4, "wrong-nic": 4,
             "link-down": 5, "tx-stall": 6}[fault]
    assert model.led[:2] == [(0x2c, ACT), (0x10, 1 << 21)]
    finished = model.led_times[0]
    assert finished < 12_000_000
    # Decode the actual guest buffer. Do not synthesize records from the model.
    address = symbols["MANTOS_TRACE"]
    assert symbols["__bss_start"] <= address <= symbols["__bss_end"] - 512
    snapshot = bytes(cpu.mem_read(address, 512))
    records = pi_boot_trace.decode_trace(snapshot, expected_run=network.run_id)
    assert [r.stage for r in records] == list(range((stage or 6) + 1))
    assert records[0].detail == DT
    assert all(r.error is None for r in records[:-1])
    assert records[-1].error == (expected - 0x100 if fault else None)
    assert records[-1].elapsed_us <= finished
    if not fault or stage >= 5:
        assert records[4].detail == 0x020102  # address 2, bulk IN 1, OUT 2
    if not fault:
        assert records[-1].detail == 6
    if trace_dir is not None:
        with (trace_dir / f"sim-{network.run_id}-{fault or 'link-up'}.bin").open("xb") as stream:
            stream.write(snapshot)
    if fault:
        assert model.elapsed == 12_000_000
        assert len(model.led) >= 2 + 2 * stage
        for i, edge in enumerate(model.led[2:]):
            assert edge == (0x20 if i % 2 == 0 else 0x2C, ACT)
            gap = model.led_times[i + 2] - model.led_times[i + 1]
            delay = 950000 if i == 0 else 1200000 if i % (2 * stage) == 0 else 250000
            assert delay <= gap <= delay + 200, (fault, i, gap)
        assert not model.nic.frames, (fault, result)
        if fault in ("reserved", "no-ram", "bad-dma"):
            assert not model.powered
    else:
        assert model.led[2:] == [(0x20, ACT)]
        expected_ack = ACK_MAGIC + struct.pack("!I", network.run_id) + model.nic.challenge_token
        verify_frames(model.nic.frames, network, events_json, expected_ack, model.nic.received[0])
    print(f"ARM1176 {fault or 'link-up'}: result={result:#x} simulated us={finished}")


if __name__ == "__main__":
    if not __debug__:
        sys.exit("Run the Ethernet model with Python assertions enabled")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("image", type=Path)
    parser.add_argument("--kernel-elf", type=Path, required=True)
    parser.add_argument("--network", type=Path, help="offline endpoint fixture from a configured build")
    parser.add_argument("--dtb", type=Path, help="use firmware FDT bytes only for the link-up scenario")
    parser.add_argument("--trace-dir", type=Path, help="create a fresh directory of simulated RAM snapshots")
    parser.add_argument("--events-json", type=Path,
                        help="export verified diagnostic events and native challenge/ACK frames")
    args = parser.parse_args()
    binary = args.image.read_bytes()
    symbols = read_symbols(args.kernel_elf)
    network = Network()
    if args.network:
        network = Network(*struct.unpack("!8s6sI", args.network.read_bytes()))
    if args.trace_dir:
        args.trace_dir.mkdir(exist_ok=False)
    for fault, expected in (
        ("no-ram", 0x105), ("reserved", 0x105), ("bad-dma", 0x105),
        ("no-mail", 0x100), ("stuck-reset", 0x100), ("no-hub", 0x100),
        ("stuck-channel", 0x100), ("wrong-nic", 0x105), ("link-down", 0x107),
        ("tx-stall", 0x102), (None, 1),
    ):
        run(binary, symbols, fault, expected, network, args.trace_dir, args.events_json, args.dtb)

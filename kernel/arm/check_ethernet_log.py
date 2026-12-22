#!/usr/bin/env python3
"""Run the Ethernet image that logs to SD against a card and simulated networks.

The Unicorn model from check_ethernet.py supplies USB, hub and NIC behaviour and
its faults; this adds an SD card. QEMU then runs the same image on its own
BCM2835 SD host, without a NIC. After every run the whole card is compared: only
the next free log slots may change. Passing is not hardware evidence.
"""

import argparse
import os
from pathlib import Path
import re
import shutil
import struct
import subprocess
import sys
import tempfile

from unicorn import Uc, UC_ARCH_ARM, UC_HOOK_MEM_READ, UC_HOOK_MEM_WRITE, UC_MODE_ARM
from unicorn.arm_const import UC_CPU_ARM_1176, UC_ARM_REG_R2

import check_ethernet as eth
import check_native_log as sd
from check_probe import GPIO, PM, TIMER, read_symbols

RECORDS = 10
# The stage of each record when nothing fails.
STAGES = [1, 2, 2, 2, 3, 4, 5, 6]
LOG_UNUSABLE = 7
SDHOST = 0x20202000
BASE, WINDOW, DTB = 0x8000, 0x40000, 0x1BF00000
CARD_CSD = bytes.fromhex("400e00325b5900003a8f7f800a400087")  # read from the real card
R1_READY = 4 << 9 | 1 << 8


class SdHost:
    """Instant SD-host replies over a dictionary of nonzero sectors."""

    def __init__(self, sectors, writes_allowed=None):
        self.sectors = dict(sectors)
        self.writes_allowed = writes_allowed
        self.written = []
        self.regs = {}
        self.command = self.status = 0
        self.response = [0] * 4
        self.words = []
        self.target = None
        self.ready = False

    def read(self, offset):
        if offset == 0x00:
            return self.command
        if 0x10 <= offset < 0x20:
            return self.response[(offset - 0x10) // 4]
        if offset == 0x20:
            return self.status
        if offset == 0x34:
            if self.target is not None:
                return 3
            return min(16, len(self.words)) << 4 | (2 if self.words else 1)
        if offset == 0x40:
            return self.words.pop(0)
        return self.regs.get(offset, 0)

    def write(self, offset, value):
        if offset == 0x20:
            self.status &= ~value
        elif offset == 0x40:
            self.words.append(value)
            if len(self.words) == 128:
                self.sectors[self.target] = struct.pack("<128I", *self.words)
                self.target, self.words = None, []
        elif offset == 0x00 and value & 0x8000:
            self.command = value & ~0x8000
            self.execute(value & 0x3F, self.regs.get(0x04, 0))
        else:
            self.regs[offset] = value

    def execute(self, command, argument):
        reply = {0: 0, 3: 0x12340000, 7: R1_READY, 8: 0x1AA, 13: R1_READY, 17: R1_READY,
                 24: R1_READY, 41: 0x00300000 | self.ready << 31 | self.ready << 30, 55: 0x120}
        if command in (2, 9):
            self.response = list(struct.unpack(">4I", CARD_CSD))[::-1]
            return
        self.response = [reply[command], 0, 0, 0]
        if command == 41:
            self.ready = True
        elif command == 7:
            self.status |= 0x400
        elif command == 17:
            self.words = list(struct.unpack("<128I", self.sectors.get(argument, bytes(512))))
        elif command == 24:
            if self.writes_allowed is not None and len(self.written) >= self.writes_allowed:
                self.command |= 0x4000
                self.status |= 0x40
            else:
                self.target, self.words = argument, []
            self.written.append(argument)


class Model(eth.Model):
    def __init__(self, cpu, symbols, fault, network, card):
        super().__init__(cpu, symbols, fault, network)
        self.card = card
        self.fed = 0
        self.refreshes = []

    def write(self, cpu, access, addr, size, value, user):
        value &= 0xFFFFFFFF
        if BASE <= addr < self.symbols["__stack_top"]:
            assert self.symbols["__bss_start"] <= addr and len(self.watchdog) == 3
        elif SDHOST <= addr < SDHOST + 256:
            assert size == 4
            self.card.write(addr - SDHOST, value)
        elif PM <= addr < PM + 4096 and len(self.watchdog) == 3:
            self.refreshes.append((addr - PM, value))
            self.fed = self.elapsed
        elif GPIO <= addr < GPIO + 4096:
            # The first LED change after the result starts the final report.
            if int.from_bytes(cpu.mem_read(self.symbols["ETHERNET_RESULT"], 4), "little"):
                cpu.emu_stop()
        else:
            super().write(cpu, access, addr, size, value, user)

    def read(self, cpu, access, addr, size, value, user):
        if addr == TIMER + 4:
            self.elapsed += 100
            assert self.elapsed - self.fed < 12_000_000, "the watchdog would reset the board"
            cpu.mem_write(addr, struct.pack("<I", (0xFFFF0000 + self.elapsed) & 0xFFFFFFFF))
        elif SDHOST <= addr < SDHOST + 256:
            cpu.mem_write(addr, struct.pack("<I", self.card.read(addr - SDHOST)))
        else:
            super().read(cpu, access, addr, size, value, user)


def new_records(before, after, first, run_id, limit=RECORDS):
    """Check that only the next free slots changed, and return their records."""
    changed = sorted(lba for lba in before.keys() | after.keys()
                     if before.get(lba) != after.get(lba))
    used = [lba for lba in range(first, first + sd.prepare.MAX_SLOTS) if lba in before]
    assert changed == list(range(used[-1] + 1, used[-1] + 1 + len(changed))), changed
    assert len(changed) <= limit
    records = [sd.slots.decode_slot(after[lba]).record for lba in changed]
    assert all(r and r.run_id == run_id for r in records)
    assert [r.sequence for r in records] == list(range(len(records)))
    return records


def check_stages(records, stage, code):
    assert [r.stage for r in records] == [s for s in STAGES if s <= stage], records
    assert [r.error_code for r in records[:-1]] == [0] * (len(records) - 1)
    assert records[-1].error_code == (0 if code == 1 else code)


def simulate(name, image, symbols, network, tree, before, first, fault, stage, code,
             writes_allowed=None):
    cpu = Uc(UC_ARCH_ARM, UC_MODE_ARM)
    cpu.ctl_set_cpu_model(UC_CPU_ARM_1176)
    cpu.mem_map(BASE, WINDOW - BASE)
    cpu.mem_write(BASE, image)
    if fault == "bad-dma":
        old = struct.pack(">III", 0x80000000, 0, 0x20000000)
        assert old in tree
        tree = tree.replace(old, struct.pack(">III", 0x40000000, 0, 0x20000000))
    cpu.mem_map(DTB, len(tree) + 4095 & ~4095)
    cpu.mem_write(DTB, tree)
    cpu.reg_write(UC_ARM_REG_R2, DTB)
    for page in (TIMER, PM, GPIO, SDHOST, eth.MAIL & ~4095):
        cpu.mem_map(page, 4096)
    cpu.mem_map(eth.USB, 65536)
    card = SdHost(before, writes_allowed)
    model = Model(cpu, symbols, fault, network, card)
    cpu.hook_add(UC_HOOK_MEM_WRITE, model.write)
    cpu.hook_add(UC_HOOK_MEM_READ, model.read, begin=TIMER)
    cpu.emu_start(BASE, BASE + len(image))
    result = int.from_bytes(cpu.mem_read(symbols["ETHERNET_RESULT"], 4), "little")
    assert result == code, f"result {result:#x}, expected {code:#x}"
    assert model.watchdog == [(0x20, 0x5A000000), (0x24, 0x5A0C0000), (0x1C, 0x5A000020)]
    assert model.refreshes[::2] == [(0x24, 0x5A0C0000)] * (len(model.refreshes) // 2)
    assert model.refreshes[1::2] == [(0x1C, 0x5A000020)] * (len(model.refreshes) // 2)

    records = new_records(before, card.sectors, first, network.run_id)
    if stage == LOG_UNUSABLE:
        assert not records and not card.written and not model.powered
        return records
    # A refused write ends logging, never the network trial.
    if writes_allowed is not None:
        assert [r.stage for r in records] == STAGES[:writes_allowed]
        assert len(card.written) == writes_allowed + 1
    elif fault == "no-mail":
        # Three address forms are tried, each in its own buffer.
        assert [(r.stage, r.error_code) for r in records] == [(1, 0)] + [(2, code)] * 3
        assert [m >> 28 for m in model.mail_requests] == [8, 12, 4]
        assert len({m & 0x0FFFFFFF for m in model.mail_requests}) == 3
    else:
        check_stages(records, stage, code)
        assert len(card.written) == len(records)
    if fault is None:
        model.nic.verify_effects()
        ack = (eth.ACK_MAGIC + struct.pack("!I", network.run_id) + model.nic.challenge_token)
        eth.verify_frames(model.nic.frames, network, None, ack, model.nic.received[0])
    else:
        assert not model.nic.frames
    return records


def emulate(qemu, image, tree, base, first, run_id, stage, code, extra=()):
    """QEMU has no NIC, so the trial must stop at `stage` with real SD writes."""
    with tempfile.TemporaryDirectory(dir=base.parent) as name:
        card = Path(name) / "card.img"
        with card.open("wb") as stream:
            stream.truncate(sd.CARD_BYTES)
        before = sd.contents(base)
        sd.put(card, before)
        machine = sd.Machine(qemu, image, tree, card, Path(name),
                             result="ETHERNET_RESULT", extra=extra)
        _, light, reset_at, _ = machine.finish()
        records = new_records(before, sd.contents(card), first, run_id)
    check_stages(records, stage, code)
    assert light >= {(True, True), (False, False)}
    assert 58.5 <= reset_at - 30 * stage <= 60, reset_at
    return records


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--qemu", default="qemu-system-arm")
    parser.add_argument("--dtb", type=Path, help="device tree captured from the board")
    parser.add_argument("--mbr", type=Path, help="copy of the real card's first sector")
    parser.add_argument("--p3", type=Path, help="copy of the used start of the real p3")
    parser.add_argument("--network", nargs=3, metavar=("LOCAL_IP", "PEER_IP", "PEER_MAC"),
                        default=("192.0.2.1", "192.0.2.2", "02:00:00:00:00:02"))
    parser.add_argument("--run-id", type=int, default=0x4E455431)
    parser.add_argument("--show", action="store_true", help="print every record")
    args = parser.parse_args()
    os.environ["PATH"] += ":/usr/sbin:/sbin"
    for tool in (args.qemu, "mkfs.vfat", "readelf"):
        if not shutil.which(tool):
            sys.exit(f"Missing prerequisite: {tool}")
    tree = args.dtb.read_bytes() if args.dtb else sd.device_tree()
    with tempfile.TemporaryDirectory(prefix="mantos-ethernet-log-") as name:
        base = sd.build_card(Path(name), args.mbr, args.p3)
        with base.open("rb") as stream:
            location = sd.prepare.locate(stream)
        output = subprocess.run(
            [sys.executable, sd.ROOT / "kernel/arm/rust/build.py", "--ethernet", "--sd-log",
             "--local-ip", args.network[0], "--peer-ip", args.network[1],
             "--peer-mac", args.network[2], "--run-id", str(args.run_id),
             "--log-lba", str(location["first_lba"]), "--log-slots", str(location["slots"]),
             "--marker-run-id", str(location["marker_run_id"])],
            check=True, stdout=subprocess.PIPE, text=True).stdout
        print(output.splitlines()[-1])
        image = Path(re.search(r"^Trial image: (.*?) \(", output, re.M)[1])
        symbols = read_symbols(image.with_suffix(".elf"))
        config = (image.parents[1] / "network.bin").read_bytes()
        network = eth.Network(*struct.unpack("!8s6sI", config))
        first, before = location["first_lba"], sd.contents(base)
        old = sd.mlgr.encode_record(7, 0, 0, 0, 0, "old").ljust(512, b"\0")
        nearly_full = before | {first + n: old for n in range(1, location["slots"] - RECORDS + 1)}
        marker = before | {first: old}

        def model(label, fault, stage, code, card=before, writes_allowed=None):
            return label, lambda: simulate(label, image.read_bytes(), symbols, network, tree,
                                           card, first, fault, stage, code, writes_allowed)

        def qemu(label, stage, code, *extra):
            return label, lambda: emulate(args.qemu, image, tree, base, first, args.run_id,
                                          stage, code, extra)

        cases = [
            model("network works", None, 6, 1),
            model("card fails after two records", None, 6, 1, writes_allowed=2),
            model("no mailbox reply", "no-mail", 2, 0x100),
            model("USB reset stuck", "stuck-reset", 3, 0x100),
            model("no hub", "no-hub", 3, 0x100),
            model("USB channel stuck", "stuck-channel", 4, 0x100),
            model("wrong network chip", "wrong-nic", 4, 0x105),
            model("no link", "link-down", 5, 0x107),
            model("transmit stall", "tx-stall", 6, 0x102),
            model("bad device tree", "bad-dma", LOG_UNUSABLE, 0x105),
            model("too few free slots", None, LOG_UNUSABLE, 0x105, nearly_full),
            model("wrong marker", None, LOG_UNUSABLE, 0x105, marker),
            qemu("QEMU: no USB device", 3, 0x100),
            qemu("QEMU: device without high speed", 3, 0x105, "-drive", "if=none,id=u,format=raw,file=null-co://",
                 "-device", "usb-storage,drive=u"),
        ]
        failures = 0
        for label, case in cases:
            try:
                records = case()
                print(f"ok    {label}: {len(records)} records")
                if args.show:
                    for r in records:
                        print(f"        {r.stage} {r.error_code:#x} {r.elapsed_micros / 1e6:.2f}s {r.payload}")
            except Exception as exc:
                failures += 1
                print(f"FAIL  {label}: {type(exc).__name__}: {exc}")
    print(f"{len(cases) - failures}/{len(cases)} emulated scenarios passed; not hardware evidence")
    return bool(failures)


if __name__ == "__main__":
    if not __debug__:
        sys.exit("Run with Python assertions enabled")
    raise SystemExit(main())

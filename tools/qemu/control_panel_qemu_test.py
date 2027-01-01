#!/usr/bin/env python3
"""Graphical Control Panel keyboard-layout smoke test on a disposable PC image.

The test is intentionally a runtime check, not part of the offline unit suite.
It uses QMP stdio and a copied image. Screenshots are decoded with the same
8x16 font as the desktop; no reference image is needed.
"""

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import select
import shutil
import subprocess
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tools"))
sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "misc"))
from conformance import _prepare_x86_disk, _stop_process
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from kernel_set import DiskSets
from pc_boot_qemu_test import wait_for_serial

SCREEN = (1920, 1080)
FONT = (ROOT / "kernel/shared/assets/spleen-8x16.dat").read_bytes()
INK = (0xF1, 0xF7, 0xEE)
BACKGROUND = (0x07, 0x11, 0x0F)
SELECTION = (0x2B, 0x63, 0x49)
CURSOR_SHAPE = (
    (0x8000, 0x0000), (0xC000, 0x0000), (0xA000, 0x4000),
    (0x9000, 0x6000), (0x8800, 0x7000), (0x8400, 0x7800),
    (0x8200, 0x7C00), (0x8100, 0x7E00), (0x8080, 0x7F00),
    (0x83C0, 0x7C00), (0x9200, 0x6C00), (0xA900, 0x4600),
    (0xC900, 0x0600), (0x8480, 0x0300), (0x0480, 0x0300),
    (0x0300, 0x0000),
)
KEYS = {
    " ": "spc", "\t": "tab", "\n": "ret", ".": "dot", "-": "minus",
    "/": "slash", ":": "shift-semicolon",
}


class Picture:
    def __init__(self, data, width=None, height=None):
        header = re.match(rb"P6\s+(\d+)\s+(\d+)\s+255\s", data)
        if header is None:
            raise ValueError("not a binary PPM screenshot")
        self.width, self.height = map(int, header.groups())
        if self.width <= 0 or self.height <= 0:
            raise ValueError("empty PPM dimensions")
        if width is not None and (self.width, self.height) != (width, height):
            raise ValueError(f"unexpected screen size {self.width}x{self.height}")
        self.pixels = data[header.end():]
        if len(self.pixels) != self.width * self.height * 3:
            raise ValueError("truncated PPM pixel data")

    def pixel(self, x, y):
        if not (0 <= x < self.width and 0 <= y < self.height):
            return None
        at = (y * self.width + x) * 3
        return tuple(self.pixels[at:at + 3])

    def text(self, x, y, columns):
        """Decode one line of unoccluded 8x16 glyphs, or return None."""
        result = []
        for column in range(columns):
            left = x + column * 8
            cell = [[self.pixel(left + dx, y + dy) for dx in range(8)]
                    for dy in range(16)]
            if any(pixel is None for row in cell for pixel in row):
                return None
            background = cell[0][0]
            rows = bytes(
                sum(0x80 >> dx for dx in range(8) if cell[dy][dx] != background)
                for dy in range(16)
            )
            match = next((index for index in range(0, len(FONT), 16)
                          if FONT[index:index + 16] == rows), None)
            if match is None:
                return None
            index = match // 16
            result.append(chr(0x20 + index) if index < 96 else chr(0xA0 + index - 96))
        return "".join(result).rstrip()

    def has_text(self, x, y, text):
        return self.text(x, y, len(text)) == text

    def cursor(self):
        """Find the exact software arrow, ignoring unrelated ink pixels."""
        found = []
        ink = bytes(INK)
        at = self.pixels.find(ink)
        while at >= 0:
            if at % 3 == 0:
                y, x = divmod(at // 3, self.width)
                left, top = x - 1, y - 2
                if (left >= 0 and top >= 0 and left + 15 < self.width
                        and top + 15 < self.height
                        and self.pixel(left, top) == (0, 0, 0)
                        and self.pixel(left + 1, top + 2) == INK):
                    for row, (outline, fill) in enumerate(CURSOR_SHAPE):
                        for column in range(16):
                            bit = 0x8000 >> column
                            expected = (0, 0, 0) if outline & bit else INK if fill & bit else None
                            if expected is not None and self.pixel(left + column, top + row) != expected:
                                break
                        else:
                            continue
                        break
                    else:
                        found.append((left, top))
            at = self.pixels.find(ink, at + 3)
        return found


def key_for(character, layout="de"):
    shifted = character.isupper()
    character = character.lower()
    if layout == "de":
        if character in "yz":
            character = "z" if character == "y" else "y"
        punctuation = {"/": "shift-7", "-": "slash", ":": "shift-dot"}
    else:
        punctuation = {"/": "slash", "-": "minus", ":": "shift-semicolon"}
    key = punctuation.get(character, KEYS.get(character, character))
    if shifted and not key.startswith("shift-"):
        key = "shift-" + key
    return key


def send_key(machine, key):
    if key == "bspace":
        key = "backspace"
    keys = []
    if key.startswith("shift-"):
        keys.append({"type": "qcode", "data": "shift"})
        key = key[6:]
    keys.append({"type": "qcode", "data": key})
    machine.call("send-key", keys=keys, **{"hold-time": 40})


def send_text(machine, text, layout="de"):
    for character in text:
        send_key(machine, key_for(character, layout))


def screenshot(machine, path, expected=SCREEN):
    machine.call("screendump", filename=str(path))
    data = path.read_bytes()
    if expected is None:
        return Picture(data)
    return Picture(data, *expected)


class Machine:
    """One isolated QEMU process, controlled over QMP stdio."""

    def __init__(self, disk, serial, directory, qemu):
        self.serial = serial
        self.process = subprocess.Popen([
            qemu, "-machine", "pc,accel=tcg", "-m", "256M", "-display", "none",
            "-boot", "order=c,menu=off", "-monitor", "none", "-qmp", "stdio",
            "-no-shutdown", "-net", "none",
            "-serial", f"file:{serial}", "-drive", f"file={disk},format=raw,if=ide",
        ], cwd=ROOT, stdin=subprocess.PIPE, stdout=subprocess.PIPE, bufsize=0)
        self._qmp_buffer = b""
        try:
            self._readline(10)
            self.call("qmp_capabilities")
        except Exception:
            _stop_process(self.process)
            self.process.stdin.close()
            self.process.stdout.close()
            raise

    def _readline(self, timeout=10):
        deadline = time.monotonic() + timeout
        while b"\n" not in self._qmp_buffer:
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise TimeoutError("timeout waiting for QMP")
            if self.process.poll() is not None:
                raise RuntimeError("QEMU exited while waiting for QMP")
            ready, _, _ = select.select([self.process.stdout], [], [], remaining)
            if not ready:
                raise TimeoutError("timeout waiting for QMP")
            chunk = os.read(self.process.stdout.fileno(), 4096)
            if not chunk:
                raise RuntimeError("QEMU exited while waiting for QMP")
            self._qmp_buffer += chunk
        line, self._qmp_buffer = self._qmp_buffer.split(b"\n", 1)
        return line.decode("utf-8")

    def call(self, command, **arguments):
        request = json.dumps({"execute": command, "arguments": arguments}).encode() + b"\n"
        self.process.stdin.write(request)
        self.process.stdin.flush()
        while True:
            reply = json.loads(self._readline())
            if "return" in reply:
                return reply["return"]
            if "error" in reply:
                raise RuntimeError(f"QMP {command}: {reply['error']}")

    def wait_serial(self, predicate, description, timeout):
        return wait_for_serial(self.serial, self.process, predicate, description, timeout)

    def close(self):
        if self.process.poll() is None:
            try:
                self.call("quit")
                self.process.wait(timeout=5)
            except Exception:
                _stop_process(self.process)
        if self.process.stdin:
            self.process.stdin.close()
        if self.process.stdout:
            self.process.stdout.close()


def prepare(base, kernel, directory, mcopy=None):
    disk = _prepare_x86_disk(base, kernel, directory, "control-panel-smoke", "disk.img", mcopy)
    sets = DiskSets(disk, mcopy=mcopy)
    for name, contents in (
        ("desktop.yml", "screen:\n  width: 1920\n  height: 1080\n"),
        ("keyboard.yml", "layout: de\n"),
    ):
        source = directory / name
        source.write_text(contents, encoding="utf-8")
        sets.copy_in(source, f"/MantOS/conf/{name}")
    return disk


def graphics_ready(picture):
    return (picture.width, picture.height) == SCREEN


def console_ready(picture):
    # QEMU uses DISPI; leaving the desktop disables it and restores text mode.
    return not graphics_ready(picture)


def wait_picture(machine, directory, name, predicate, timeout=30, expected=SCREEN):
    deadline = time.monotonic() + timeout
    path = directory / f"{name}.ppm"
    while time.monotonic() < deadline:
        if machine.process.poll() is not None:
            raise RuntimeError(f"QEMU exited before {name}")
        picture = screenshot(machine, path, expected)
        if predicate(picture):
            return picture
        time.sleep(0.1)
    raise TimeoutError(f"timeout waiting for {name}; last screenshot {path}")


def move_to(machine, directory, name, x, y):
    """Move relatively in bounded steps and verify the visible pointer."""
    picture = wait_picture(machine, directory, name + "-before", lambda p: len(p.cursor()) == 1)
    current = picture.cursor()[0]
    # PS/2 negates QMP Y and the desktop negates the guest event again.
    while current != (x, y):
        dx, dy = x - current[0], y - current[1]
        step_x = max(-100, min(100, dx))
        step_y = max(-100, min(100, dy))
        machine.call("input-send-event", events=[
            {"type": "rel", "data": {"axis": "x", "value": step_x}},
            {"type": "rel", "data": {"axis": "y", "value": step_y}},
        ])
        expected = (current[0] + step_x, current[1] + step_y)
        picture = wait_picture(
            machine, directory, name + "-move",
            lambda p, expected=expected: p.cursor() == [expected])
        current = expected
    machine.call("input-send-event", events=[
        {"type": "btn", "data": {"button": "left", "down": True}},
    ])
    machine.call("input-send-event", events=[
        {"type": "btn", "data": {"button": "left", "down": False}},
    ])


def open_menu(machine, directory):
    # The kernel starts in text mode; wait for the desktop's graphics mode.
    wait_picture(machine, directory, "desktop",
                 lambda p: graphics_ready(p) and p.has_text(68, 1046, "MantOS"),
                 expected=None)
    move_to(machine, directory, "menu", 86, 1052)
    return wait_picture(machine, directory, "menu", lambda p: p.has_text(44, 857, "Control Panel"))


def open_control_panel(machine, directory):
    open_menu(machine, directory)
    move_to(machine, directory, "control-panel", 86, 862)  # Main-menu row index 6.
    wait_picture(machine, directory, "control-panel", lambda p: p.has_text(98, 63, "Control Panel"))
    send_key(machine, "f4")  # Fill the active window, avoiding a narrow editor.
    return wait_picture(machine, directory, "control-panel-full", lambda p: p.has_text(16, 54, "Control Panel"))


def select_layout(machine, directory, layout="de"):
    send_text(machine, "keyboard.layout", layout)
    wait_picture(machine, directory, "search", lambda p: p.has_text(24, 90, "keyboard.layout"))
    # The query schedules a storage read. Wait for the loaded editor before
    # moving focus from Search to Results and then into the combo box.
    wait_picture(machine, directory, "editor", lambda p:
                 p.has_text(184, 474, "Current")
                 and p.has_text(240, 474, layout)
                 and p.has_text(188, 152, "keyboard.layout")
                 and p.has_text(192, 494, layout))
    send_key(machine, "down")
    send_key(machine, "ret")


def timed_key_frame(machine, directory, name, key, predicate, timeout=30):
    started = time.monotonic()
    send_key(machine, key)
    picture = wait_picture(machine, directory, name, predicate, timeout=timeout)
    elapsed_ms = (time.monotonic() - started) * 1000
    print(f"PASS: {name} frame visible after {elapsed_ms:.0f} ms", flush=True)
    return picture


def run(machine, directory, timeout):
    machine.wait_serial(lambda data: b"K> " in data, "kernel prompt", timeout)
    send_text(machine, "desktop\n")
    machine.wait_serial(lambda data: b"desktop pid=" in data, "desktop start", timeout)
    open_control_panel(machine, directory)
    select_layout(machine, directory)
    timed_key_frame(machine, directory, "popup", "ret", lambda p:
                    p.has_text(188, 522, "de") and p.has_text(188, 546, "en"))
    timed_key_frame(machine, directory, "highlight", "down", lambda p:
                    p.pixel(300, 530) == BACKGROUND and p.pixel(300, 554) == SELECTION)
    timed_key_frame(machine, directory, "selected", "ret", lambda p:
                    p.has_text(192, 494, "en") and p.has_text(240, 474, "de"))
    send_key(machine, "tab")
    send_key(machine, "ret")  # Save.
    wait_picture(machine, directory, "saved", lambda p:
                 p.has_text(184, 522, "Saved. Applies at once.")
                 and p.has_text(240, 474, "en"))
    # Close and reopen the application, then read the value from its widgets.
    send_key(machine, "f9")
    wait_picture(machine, directory, "closed", lambda p:
                 not p.has_text(16, 54, "Control Panel")
                 and not p.has_text(98, 63, "Control Panel"))
    open_control_panel(machine, directory)
    select_layout(machine, directory, "en")
    send_key(machine, "f9")
    wait_picture(machine, directory, "closed-again", lambda p:
                 not p.has_text(16, 54, "Control Panel")
                 and not p.has_text(98, 63, "Control Panel"))
    # Leave the desktop and use the kernel's translated input as a second,
    # independent readback of the active layout. QEMU 'z' means y with German,
    # and z with English. Clear the unknown command with Backspace afterwards.
    send_key(machine, "f10")
    # Wait for the PC to restore VGA text mode before sending input to the kernel.
    wait_picture(machine, directory, "console", console_ready, expected=None)
    start = machine.serial.stat().st_size if machine.serial.exists() else 0
    # The kernel shell prints no new prompt when the desktop exits. Output in
    # this new serial range proves that the shell, not the desktop, got the keys.
    send_key(machine, "z")
    send_key(machine, "bspace")
    send_text(machine, "layout\n", "en")
    data = machine.wait_serial(
        lambda value: b"Keyboard layout: English" in value[start:],
        "translated key and layout readback", timeout)
    new_output = data[start:]
    if not re.search(rb"z\r?\n?layout\r?\nKeyboard layout: English", new_output):
        raise RuntimeError(f"English key translation or shell readback failed: {new_output!r}")
    start = machine.serial.stat().st_size
    send_text(machine, "msh\n", "en")
    machine.wait_serial(lambda data: b"msh> " in data[start:], "settings shell", timeout)
    start = machine.serial.stat().st_size
    send_text(machine, "settings get keyboard.layout\n", "en")
    data = machine.wait_serial(lambda value: b"msh> " in value[start:], "settings readback", timeout)
    if re.search(rb"(?m)^en\r?$", data[start:]) is None:
        raise RuntimeError(f"keyboard.layout was not persisted: {data[start:]!r}")
    print("PASS: Control Panel Save applies English input and persists keyboard.layout", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--disk", type=Path, required=True)
    parser.add_argument("--kernel", type=Path, required=True)
    parser.add_argument("--qemu", default="qemu-system-x86_64")
    parser.add_argument("--mcopy")
    parser.add_argument("--timeout", type=float, default=120)
    parser.add_argument("--artifacts", type=Path)
    args = parser.parse_args()
    with args.disk.open("rb") as stream:
        original_hash = hashlib.file_digest(stream, "sha256").hexdigest()
    with tempfile.TemporaryDirectory(prefix="control-panel-qemu-") as temporary:
        directory = Path(temporary)
        disk = prepare(args.disk, args.kernel, directory, args.mcopy)
        serial = directory / "serial.log"
        machine = Machine(disk, serial, directory, args.qemu)
        try:
            run(machine, directory, args.timeout)
        except Exception:
            if args.artifacts is not None:
                args.artifacts.mkdir(parents=True, exist_ok=True)
                try:
                    screenshot(machine, args.artifacts / "control-panel.ppm", expected=None)
                    shutil.copyfile(serial, args.artifacts / "control-panel.serial")
                except (OSError, RuntimeError, ValueError):
                    pass
            raise
        finally:
            machine.close()
        saved = directory / "saved-keyboard.yml"
        DiskSets(disk, mcopy=args.mcopy).copy_out("/MantOS/conf/keyboard.yml", saved)
        if b"layout: en" not in saved.read_bytes():
            raise RuntimeError("the disposable image does not contain layout: en")
        with args.disk.open("rb") as stream:
            if hashlib.file_digest(stream, "sha256").hexdigest() != original_hash:
                raise RuntimeError("the source image changed during the smoke test")
        print("PASS: the copied image persists keyboard.layout=en; source is unchanged", flush=True)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

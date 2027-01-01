"""Shows the log of MantOS on a Galaxy Tab S over USB and sends typed lines to
its shell. For Windows, with plain Python.

    py tools\\trials\\tablet\\usb_console.py [--port COM5] [--log FILE]

While MantOS runs, the tablet is a serial port with the USB IDs 1209:0001, for
which Windows uses usbser.sys. The script waits for it, also again after a
restart. Each line typed is sent with Enter; a line "^c" sends Ctrl+C to the
running program. Ctrl+C ends the script. Everything shown is also kept in a log
file, by default in target\\tab\\logs.
"""

import argparse
import codecs
import ctypes
import pathlib
import queue
import sys
import threading
import time
import winreg
from ctypes import wintypes

HARDWARE_ID = "VID_1209&PID_0001"
USB_DEVICES = r"SYSTEM\CurrentControlSet\Enum\USB"
MAXDWORD = 0xFFFFFFFF


def subkeys(path):
    with winreg.OpenKey(winreg.HKEY_LOCAL_MACHINE, path) as key:
        return [winreg.EnumKey(key, i) for i in range(winreg.QueryInfoKey(key)[0])]


def present_ports():
    try:
        with winreg.OpenKey(winreg.HKEY_LOCAL_MACHINE, r"HARDWARE\DEVICEMAP\SERIALCOMM") as key:
            return {winreg.EnumValue(key, i)[1] for i in range(winreg.QueryInfoKey(key)[1])}
    except OSError:
        return set()


def tablet_port():
    """The COM port of the tablet if it is connected now."""
    present = present_ports()
    for device in subkeys(USB_DEVICES):
        if not device.upper().startswith(HARDWARE_ID):
            continue
        for instance in subkeys(f"{USB_DEVICES}\\{device}"):
            path = f"{USB_DEVICES}\\{device}\\{instance}\\Device Parameters"
            try:
                with winreg.OpenKey(winreg.HKEY_LOCAL_MACHINE, path) as key:
                    port = winreg.QueryValueEx(key, "PortName")[0]
            except OSError:
                continue
            if port in present:
                return port
    return None


class DCB(ctypes.Structure):
    _fields_ = [("DCBlength", wintypes.DWORD), ("BaudRate", wintypes.DWORD),
                ("fBits", wintypes.DWORD), ("wReserved", wintypes.WORD),
                ("XonLim", wintypes.WORD), ("XoffLim", wintypes.WORD),
                ("ByteSize", wintypes.BYTE), ("Parity", wintypes.BYTE),
                ("StopBits", wintypes.BYTE), ("XonChar", ctypes.c_char),
                ("XoffChar", ctypes.c_char), ("ErrorChar", ctypes.c_char),
                ("EofChar", ctypes.c_char), ("EvtChar", ctypes.c_char),
                ("wReserved1", wintypes.WORD)]


class COMMTIMEOUTS(ctypes.Structure):
    _fields_ = [(name, wintypes.DWORD) for name in (
        "ReadIntervalTimeout", "ReadTotalTimeoutMultiplier", "ReadTotalTimeoutConstant",
        "WriteTotalTimeoutMultiplier", "WriteTotalTimeoutConstant")]


kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
kernel32.CreateFileW.restype = wintypes.HANDLE
kernel32.CreateFileW.argtypes = [wintypes.LPCWSTR, wintypes.DWORD, wintypes.DWORD,
                                 wintypes.LPVOID, wintypes.DWORD, wintypes.DWORD, wintypes.HANDLE]
for name in ("GetCommState", "SetCommState"):
    getattr(kernel32, name).argtypes = [wintypes.HANDLE, ctypes.POINTER(DCB)]
kernel32.SetCommTimeouts.argtypes = [wintypes.HANDLE, ctypes.POINTER(COMMTIMEOUTS)]
for name in ("ReadFile", "WriteFile"):
    getattr(kernel32, name).argtypes = [wintypes.HANDLE, wintypes.LPVOID, wintypes.DWORD,
                                        ctypes.POINTER(wintypes.DWORD), wintypes.LPVOID]
kernel32.CloseHandle.argtypes = [wintypes.HANDLE]


class Port:
    def __init__(self, name):
        self.handle = kernel32.CreateFileW(f"\\\\.\\{name}", 0xC0000000, 0, None, 3, 0, None)
        if self.handle == wintypes.HANDLE(-1).value:
            raise ctypes.WinError(ctypes.get_last_error())
        dcb = DCB(DCBlength=ctypes.sizeof(DCB))
        self.check(kernel32.GetCommState(self.handle, ctypes.byref(dcb)))
        # Binary, and DTR on: MantOS sends only while it is set.
        dcb.fBits = 1 | 1 << 4 | 1 << 12
        dcb.BaudRate, dcb.ByteSize, dcb.Parity, dcb.StopBits = 115200, 8, 0, 0
        self.check(kernel32.SetCommState(self.handle, ctypes.byref(dcb)))
        # A read returns at once with what there is, or after 50 ms.
        timeouts = COMMTIMEOUTS(MAXDWORD, MAXDWORD, 50, 0, 2000)
        self.check(kernel32.SetCommTimeouts(self.handle, ctypes.byref(timeouts)))

    def check(self, result):
        if not result:
            error = ctypes.get_last_error()
            self.close()
            raise ctypes.WinError(error)

    def read(self):
        buffer = ctypes.create_string_buffer(4096)
        count = wintypes.DWORD()
        self.check(kernel32.ReadFile(self.handle, buffer, 4096, ctypes.byref(count), None))
        return buffer.raw[:count.value]

    def write(self, data):
        count = wintypes.DWORD()
        self.check(kernel32.WriteFile(self.handle, data, len(data), ctypes.byref(count), None))
        if count.value != len(data):
            print(f"[only {count.value} of {len(data)} bytes sent]")

    def close(self):
        if self.handle is not None:
            kernel32.CloseHandle(self.handle)
            self.handle = None


def read_lines(lines):
    for line in sys.stdin:
        lines.put(line.rstrip("\r\n"))


def show(port, name, log, lines):
    """Copies both ways until the port is gone."""
    decoder = codecs.getincrementaldecoder("utf-8")("replace")
    checked = time.monotonic()
    while True:
        data = port.read()
        if data:
            log.write(data)
            log.flush()
            sys.stdout.write(decoder.decode(data))
            sys.stdout.flush()
        while not lines.empty():
            line = lines.get()
            port.write(b"\x03" if line.lower() == "^c" else line.encode() + b"\r")
        if time.monotonic() - checked > 1:
            checked = time.monotonic()
            if name not in present_ports():
                raise OSError("the port is gone")


def main():
    parser = argparse.ArgumentParser(description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--port", help="use this COM port instead of looking for the tablet")
    default = (pathlib.Path(__file__).resolve().parents[3] / "target" / "tab" / "logs"
               / time.strftime("usb-%Y%m%d-%H%M%S.txt"))
    parser.add_argument("--log", type=pathlib.Path, default=default, help="default: %(default)s")
    args = parser.parse_args()
    sys.stdout.reconfigure(errors="replace")
    args.log.parent.mkdir(parents=True, exist_ok=True)
    lines = queue.Queue()
    threading.Thread(target=read_lines, args=(lines,), daemon=True).start()
    print(f"waiting for the tablet; the log is kept in {args.log}")
    with args.log.open("ab") as log:
        try:
            while True:
                name = args.port or tablet_port()
                if name is None or name not in present_ports():
                    time.sleep(0.2)
                    continue
                try:
                    port = Port(name)
                except OSError as error:
                    print(f"[{name}: {error}]")
                    time.sleep(1)
                    continue
                print(f"[connected to {name}]")
                try:
                    show(port, name, log, lines)
                except OSError as error:
                    print(f"\n[disconnected: {error}]")
                finally:
                    port.close()
                time.sleep(1)
        except KeyboardInterrupt:
            print()


if __name__ == "__main__":
    main()

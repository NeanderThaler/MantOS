#!/usr/bin/env python3
"""Use MantOS on the board over the network during a run, and report what works.

Start it together with board_run.ps1. It waits until MantOS answers. The run takes one
minute, so everything here must be done in about 45 seconds.
"""

import argparse
import base64
import calendar
import hashlib
import hmac
import os
from pathlib import Path
import re
import socket
import subprocess
import tempfile
import time
import urllib.request

ROOT = Path(__file__).resolve().parents[3]
PAGE = (ROOT / "www/index.html").read_bytes()
PASSWORD = (ROOT / "target/board/password.txt").read_text()
parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
parser.add_argument("--host", default="192.168.178.36")
parser.add_argument("--programs", type=int, default=200)
parser.add_argument("--stay", type=int, default=0,
                    help="seconds before the restart, so that the owner can try things; less than the image runs")
parser.add_argument("--sd-speed", action="store_true",
                    help="image built with --sd-speed: show what it measured, then restart")
parser.add_argument("--std-dir", type=Path, help="run only ARMv6 Rust std checks from this directory")
parser.add_argument("--rtl8188cus-probe", action="store_true",
                    help="verify the RTL8188CUS register read and then restart")
parser.add_argument("--rtl8188cus-firmware", action="store_true",
                    help="also require the RTL8188CUS firmware ready marker")
parser.add_argument("--rtl8188cus-receive", action="store_true",
                    help="require completion of the passive USB receive window")
parser.add_argument("--rtl8188cus-beacons", action="store_true",
                    help="require at least one decoded beacon in the passive receive window")
parser.add_argument("--rtl8188cus-factory", action="store_true",
                    help="require a valid RTL8188CUS eFuse board type")
parser.add_argument("--rtl8188cus-tx", action="store_true",
                    help="require a probe response addressed to the RTL8188CUS")
parser.add_argument("--rtl8188cus-join", action="store_true",
                    help="require association acceptance, without WPA2 key negotiation")
parser.add_argument("--rtl8188cus-eapol", action="store_true",
                    help="require the first WPA2 key message after association")
parser.add_argument("--rtl8188cus-wpa", type=Path,
                    help="use the named .env and require verified WPA2 message 3")
parser.add_argument("--rtl8188cus-group-source", metavar="WIRED_IPV4",
                    help="send an identifiable LAN broadcast from this wired address and require group RX")
parser.add_argument("--rtl8188cus-http", action="store_true",
                    help="require the MantOS index page at the Wi-Fi lease address")
parser.add_argument("--rtl8188cus-dns", action="store_true",
                    help="also require nslookup to resolve example.com over the Wi-Fi stack")
options = parser.parse_args()
if options.rtl8188cus_dns and not options.rtl8188cus_http:
    parser.error("--rtl8188cus-dns requires --rtl8188cus-http")
if options.rtl8188cus_http and not options.rtl8188cus_wpa:
    parser.error("--rtl8188cus-http requires --rtl8188cus-wpa")
if options.rtl8188cus_group_source and not options.rtl8188cus_wpa:
    parser.error("--rtl8188cus-group-source requires --rtl8188cus-wpa")
std_programs = ("stdhello", "stdtest", "stdhello-panic", "pico_args_example")
if options.std_dir:
    for program in std_programs:
        if not (options.std_dir / program).is_file():
            parser.error(f"missing ARMv6 program: {program}")
HOST = options.host
failed = []


def say(*words):
    print(time.strftime("%H:%M:%S"), *words, flush=True)


class Shell:
    """A telnet session with msh."""

    def __init__(self, host=HOST, timeout=40):
        self.socket = socket.create_connection((host, 23), min(10, timeout))
        self.socket.settimeout(timeout)
        self.data = b""
        self.until(b"Password: ")
        self.socket.sendall(PASSWORD.encode() + b"\r\n")
        self.until(b"msh> ")
        # The size of the window, 100 columns and 30 rows.
        self.socket.sendall(b"\xff\xfb\x1f\xff\xfa\x1f\0\x64\0\x1e\xff\xf0")

    def until(self, text):
        while text not in self.data:
            got = self.socket.recv(4096)
            assert got, f"closed after {self.data!r}"
            self.data += got
        end = self.data.index(text) + len(text)
        taken, self.data = self.data[:end], self.data[end:]
        return re.sub(rb"\xff[\xfb-\xfe].", b"", taken, flags=re.S)

    def run(self, command):
        self.socket.sendall(command.encode() + b"\r\n")
        output = self.until(b"msh> ")[len(command) + 2:-5]
        return output.decode("utf-8", "replace").replace("\r", "")


def check(name, action):
    started = time.perf_counter()
    try:
        say(f"ok    {name}: {action()}  [{time.perf_counter() - started:.2f} s]")
    except Exception as error:
        failed.append(name)
        say(f"FAIL  {name}: {type(error).__name__} {error}")


def wifi_dns(address):
    wifi_shell = Shell(address, timeout=7)
    try:
        output = wifi_shell.run("nslookup example.com")
        if not re.search(r"^Address: (?:\d{1,3}\.){3}\d{1,3}\s*$", output, re.MULTILINE):
            raise RuntimeError("nslookup returned no IPv4 answer over Wi-Fi")
        return "example.com resolved by MantOS through Wi-Fi"
    finally:
        wifi_shell.socket.close()


def page():
    return urllib.request.urlopen(f"http://{HOST}/", timeout=3).read() == PAGE


deadline = time.time() + 300
while True:
    # Linux does not serve this page, so the answer comes from MantOS.
    try:
        if page():
            break
    except OSError:
        pass
    assert time.time() < deadline, "MantOS did not appear"
    time.sleep(0.5)
say(f"MantOS answers at {HOST}")
appeared = time.time()
shell = Shell()
password = PASSWORD
work = Path(tempfile.mkdtemp())
files = f"http://{HOST}:8080"


def clock():
    """The microsecond clock against the clock of this PC."""
    started = time.perf_counter()
    output = shell.run("worker clock 5")
    host = time.perf_counter() - started
    match = re.search(r"clock-us=(\d+) ticks=\d+ step-us=(\d+) read-ns=(\d+) backwards=(\d+)", output)
    assert match, repr(output)
    micros, step, read_ns, backwards = map(int, match.groups())
    # The counter of the board has steps of 1 us; one read takes a few of them. The
    # time here also holds the network and the start of the program.
    assert 1 <= step <= 20 and not backwards, output
    assert abs(micros / 1_000_000 - host) < 0.5, (micros, host)
    return f"{micros / 1_000_000:.4f} s, here {host:.4f} s, step {step} us, read {read_ns} ns"


def shows(command, wanted):
    def action():
        output = shell.run(command)
        assert wanted in output, repr(output)
        return " | ".join(output.strip().splitlines()[-5:])
    return action


def modules():
    """The fallback answers after a crash, and a new version replaces it."""
    def version():
        return shell.run("messages module-call version").strip()

    before = version()
    shell.run("messages module-call crash")
    fallback = version()
    shell.run("module replace test-module /bin/testmodule")
    time.sleep(1)
    after = version()
    assert (before, fallback, after) == ("current", "fallback", "current"), (before, fallback, after)
    return " | ".join(shell.run("module").strip().splitlines())


def curl(*arguments):
    result = subprocess.run(
        ["curl", "-sS", "-m", "20", "-u", f"mantos:{password}", "-w",
         "\n%{http_code} %{speed_upload} %{speed_download}", *arguments],
        capture_output=True, text=True)
    assert result.returncode == 0, result.stderr
    code, up, down = result.stdout.split()[-3:]
    return int(code), float(up) / 1000, float(down) / 1000


def file_server():
    code, _, _ = curl("-o", os.devnull, f"{files}/bin/hello")
    assert code == 200, code
    return "authenticated GET succeeded"


def send_program():
    path = work / "hello"
    assert curl("-o", str(path), f"{files}/bin/hello")[0] == 200
    assert curl("-T", str(path), "-o", os.devnull, f"{files}/tmp/uploaded")[0] == 201
    output = shell.run("/tmp/uploaded")
    assert output == "Hello from MantOS!\n", output
    return f"{path.stat().st_size} bytes sent and started"


def there_and_back():
    data = os.urandom(1 << 20)
    sent, received = work / "sent", work / "received"
    sent.write_bytes(data)
    ups, downs = [], []
    for _ in range(3):
        code, up, _ = curl("-T", str(sent), "-o", os.devnull, f"{files}/tmp/large")
        assert code == 201, code
        code, _, down = curl("-o", str(received), f"{files}/tmp/large")
        assert code == 200, code
        assert received.read_bytes() == data, "the content is different"
        shell.run("rm /tmp/large")
        ups.append(f"{up:.0f}")
        downs.append(f"{down:.0f}")
    shell.run("rm /tmp/uploaded")
    return f"up {', '.join(ups)} KB/s, down {', '.join(downs)} KB/s, same content"


def small_pages():
    steps = [], [], []
    for _ in range(40):
        times = [time.perf_counter()]
        with socket.create_connection((HOST, 80), 5) as client:
            times.append(time.perf_counter())
            client.sendall(b"GET / HTTP/1.1\r\n\r\n")
            data = client.recv(65536)
            times.append(time.perf_counter())
            while part := client.recv(65536):
                data += part
        times.append(time.perf_counter())
        assert data.endswith(PAGE), data
        for step, start, end in zip(steps, times, times[1:]):
            step.append((end - start) * 1000)
    texts = [f"{name} {sorted(step)[20]:.1f} ({min(step):.1f} to {max(step):.1f})"
             for name, step in zip(("connect", "first byte", "end"), steps)]
    network = "module" if "netstack" in shell.run("module") else "kernel"
    return f"{', '.join(texts)} ms; network in the {network}"


def large_program():
    """Sends a program of several MiB, copies it, renames the copy and starts it."""
    code, up, _ = curl("-T", str(ROOT / "target/board/largetest"), "-o", os.devnull, f"{files}/tmp/big")
    assert code == 201, code
    name = "/tmp/A-rather-long-name.program"
    for command in "cp /tmp/big /tmp/copy", f"mv /tmp/copy {name}":
        output = shell.run(command)
        assert output == "", (command, output)
    started = time.perf_counter()
    output = shell.run(f"{name} {name}")
    assert output == "largetest ok\n", output
    seconds = time.perf_counter() - started
    shell.run(f"rm /tmp/big {name}")
    return f"sent with {up:.0f} KB/s, copied, renamed, and run twice in {seconds:.1f} s"


def date():
    text = shell.run("date").strip()
    numbers = [int(number) for number in re.findall(r"\d+", text)[:6]]
    assert len(numbers) == 6, text
    behind = time.time() - calendar.timegm(numbers)
    assert abs(behind) < 5, f"{text} is {behind:.0f} s behind this PC"
    return f"{text}, {abs(behind):.0f} s from this PC"


def save_records():
    """Keeps what MantOS tells about itself, because it is lost after the run."""
    lines = 0
    for name, command in (("log.txt", "log"), ("usb.txt", "cat /tmp/usb.txt")):
        text = shell.run(command)
        (ROOT / "target/board" / name).write_text(text, encoding="utf-8")
        lines += text.count("\n")
    return f"{lines} lines in target/board/log.txt and usb.txt"


def restart():
    shell.socket.sendall(b"restart\r\n")
    started = time.time()
    # The Pi stops when its watchdog ends, up to 12 seconds later.
    while time.time() < started + 16:
        try:
            page()
        except OSError:
            return f"MantOS ended after {time.time() - started:.0f} s"
        time.sleep(0.2)
    raise AssertionError("MantOS still answers")


def many_programs():
    for _ in range(options.programs):
        assert "pid=" in shell.run("spawn load 1 600")
    count = shell.run("ps").count(" load\n")
    assert count >= options.programs, count
    return f"{count} at once"


def std_checks():
    import sys
    sys.path.insert(0, str(ROOT / "tools"))
    from std.check import require_panic_exit

    for name in std_programs:
        code, _, _ = curl("-T", str(options.std_dir / name), "-o", os.devnull, f"{files}/tmp/{name}")
        if code != 201:
            raise RuntimeError(f"upload {name}: HTTP {code}")
    check("std arguments", shows("/tmp/stdhello alpha beta alpha", 'Hello from std: {"alpha": 2, "beta": 1}'))
    for test, expected in (
        ("thread-test", "threads ok"),
        ("stack-growth-test", "stack growth ok"),
        ("thread-stress-test", "thread stress ok"),
        ("sync-test", "sync ok"),
        ("thread-exit-test", "thread exit ok"),
        ("catch-unwind-test", "catch unwind ok"),
        ("thread-panic-join-test", "thread panic join ok"),
        ("uncaught-thread-panic-test", "uncaught thread panic survived"),
        ("timeout-test", "timeouts ok"),
    ):
        check(test, shows(f"/tmp/stdtest {test}", expected))
    check("pico-args", shows("/tmp/pico_args_example --name MantOS", "pico-args MantOS"))
    for name, diagnostic, status in (("stdhello-panic", "stdhello panic", 101),
                                     ("pico_args_example", "panicked at", 1)):
        output = shell.run(f"/tmp/{name}")
        require_panic_exit(output, diagnostic, status)
        say(f"ok    {name} panic exit {status}")
    return "ARMv6 binaries in RAM"


def supply_wpa_key():
    fields = {}
    for line in options.rtl8188cus_wpa.read_text(encoding="utf-8-sig").splitlines():
        name, sep, value = line.partition("=")
        if not sep or name.strip() not in ("WIFI_NAME", "WIFI_PASSWORD"):
            continue
        value = value.strip()
        if len(value) >= 2 and value[0] == value[-1] and value[0] in "\"'":
            value = value[1:-1]
        fields[name.strip()] = value.encode()
    ssid, secret = (fields.get(k, b"") for k in ("WIFI_NAME", "WIFI_PASSWORD"))
    if not (1 <= len(ssid) <= 32 and 8 <= len(secret) <= 63):
        raise ValueError("expected WIFI_NAME and an 8–63 byte WIFI_PASSWORD in .env")
    key = (ROOT / "target/rtl8188cus-trial.key").read_bytes()
    if len(key) != 32:
        raise ValueError("invalid local trial key")
    pmk = hashlib.pbkdf2_hmac("sha1", secret, ssid, 4096, 32)
    mask = hmac.digest(key, b"MantOS RTL8188CUS mask v1", "sha256")
    ciphertext = bytes(a ^ b for a, b in zip(pmk, mask))
    payload = ciphertext + hmac.digest(key, b"MantOS RTL8188CUS tag v1" + ciphertext, "sha256")
    auth = base64.b64encode(f"mantos:{PASSWORD}".encode()).decode()
    request = urllib.request.Request(f"{files}/tmp/rtl8188cus-sealed-key", data=payload,
                                     headers={"Authorization": f"Basic {auth}"}, method="PUT")
    with urllib.request.urlopen(request, timeout=5) as reply:
        if reply.status != 201:
            raise RuntimeError(f"trial key upload returned HTTP {reply.status}")
    return "sealed key supplied over wired test link"


need_join = options.rtl8188cus_join or options.rtl8188cus_eapol or options.rtl8188cus_wpa
need_receive = options.rtl8188cus_receive or options.rtl8188cus_beacons or options.rtl8188cus_tx or need_join
if options.rtl8188cus_probe or options.rtl8188cus_firmware or need_receive or options.rtl8188cus_factory:
    need_firmware = options.rtl8188cus_firmware or need_receive or options.rtl8188cus_factory
    deadline = time.monotonic() + (35 if need_firmware else 15)
    before = after = None
    ready = False
    terminal_error = None
    receive = None
    factory = None
    submitted = False
    associated = False
    eapol = False
    verified = False
    keys_installed = False
    protected_data = False
    protected_tx = False
    wifi_dhcp = False
    group_rx = False
    unicast_probe = False
    if options.rtl8188cus_wpa:
        check("supply WPA2 trial key", supply_wpa_key)
    while time.monotonic() < deadline:
        records = shell.run("cat /tmp/usb.txt")
        before = re.search(r"rtl8188cus sys_cfg=([0-9a-f]{8})\b", records)
        after = re.search(r"rtl8188cus after reset sys_cfg=([0-9a-f]{8})\b", records)
        ready = "rtl8188cus firmware ready" in records
        factory = re.search(r"rtl8188cus factory board: (\w+)", records)
        submitted = "rtl8188cus probe request submitted" in records
        associated = "rtl8188cus association accepted; WPA2 keys not negotiated" in records
        eapol = "rtl8188cus WPA2 message 1 received" in records
        verified = "rtl8188cus WPA2 message 3 verified; message 4 submitted" in records
        keys_installed = "rtl8188cus CCMP receive keys programmed and verified" in records
        protected_data = "rtl8188cus hardware-decrypted protected data received" in records
        protected_tx = "rtl8188cus protected DHCP traffic submitted" in records
        wifi_dhcp = "rtl8188cus Wi-Fi DHCP lease acquired" in records
        if options.rtl8188cus_http:
            address = re.search(r"rtl8188cus HTTP trial address=(\d+\.\d+\.\d+\.\d+)", records)
            if address and wifi_dhcp and protected_data and verified and keys_installed and protected_tx:
                check("records before Wi-Fi handoff", save_records)
                deadline_http = time.monotonic() + 7
                while time.monotonic() < deadline_http:
                    try:
                        with urllib.request.build_opener(urllib.request.ProxyHandler({})).open(
                            f"http://{address[1]}/", timeout=1
                        ) as response:
                            if response.status == 200 and response.read(len(PAGE) + 1) == PAGE:
                                say("ok    MantOS web server served the full index over Wi-Fi")
                                if options.rtl8188cus_dns:
                                    check("Wi-Fi DNS", lambda: wifi_dns(address[1]))
                                raise SystemExit(bool(failed))
                    except OSError:
                        time.sleep(0.25)
                say("FAIL  MantOS index not received over Wi-Fi")
                raise SystemExit(1)
        group_rx = "rtl8188cus wired broadcast probe received: group=true" in records
        unicast_probe = "rtl8188cus wired broadcast probe received: group=false" in records
        if options.rtl8188cus_group_source and wifi_dhcp and not group_rx and not receive:
            with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as broadcast:
                broadcast.setsockopt(socket.SOL_SOCKET, socket.SO_BROADCAST, 1)
                broadcast.bind((options.rtl8188cus_group_source, 0))
                broadcast.sendto(b"MantOS Pi group RX check v1", ("255.255.255.255", 49183))
        receive = re.search(r"rtl8188cus receive window packets=(\d+) clean=(\d+)(?: beacons=(\d+))?(?: responses=(\d+))?", records)
        terminal_error = re.search(r"rtl8188cus (?:power failed|LLT failed|firmware failed|probe setup failed|baseband failed|factory read failed|factory map rejected|radio failed|receive setup failed|bulk receive failed|TX failed|association failed): .*", records)
        if before and after and (terminal_error or (
            (not need_firmware or ready) and (not need_receive or receive)
            and (not options.rtl8188cus_factory or factory)
        )):
            break
        time.sleep(0.5)
    check("records", save_records)
    if before and after and before[1] == after[1] and before[1] not in ("00000000", "ffffffff"):
        say(f"ok    RTL8188CUS SYS_CFG before and after port reset: {before[1]}")
    else:
        failed.append("RTL8188CUS register read")
        say("FAIL  RTL8188CUS SYS_CFG: no matching valid result before and after reset")
    if need_firmware:
        if ready:
            say("ok    RTL8188CUS firmware ready")
        else:
            failed.append("RTL8188CUS firmware startup")
            say("FAIL  RTL8188CUS firmware:", terminal_error[0] if terminal_error else "no ready marker")
    if options.rtl8188cus_factory:
        if factory:
            say(f"ok    RTL8188CUS factory board: {factory[1]}")
        else:
            failed.append("RTL8188CUS factory board")
            say("FAIL  RTL8188CUS factory board:", terminal_error[0] if terminal_error else "no board type")
    if need_receive:
        if receive:
            beacons = f", {receive[3]} beacons" if receive[3] is not None else ""
            say(f"ok    RTL8188CUS USB receive window completed: {receive[1]} packets, {receive[2]} clean{beacons}")
        else:
            failed.append("RTL8188CUS USB receive window")
            say("FAIL  RTL8188CUS USB receive:", terminal_error[0] if terminal_error else "no completion marker")
        if options.rtl8188cus_beacons and not (receive and int(receive[3] or 0) > 0):
            failed.append("RTL8188CUS beacon reception")
            say("FAIL  RTL8188CUS beacon reception: no decoded beacons")
        if options.rtl8188cus_tx:
            if submitted and receive and int(receive[4] or 0) > 0:
                say(f"ok    RTL8188CUS over-air transmit: {receive[4]} addressed probe responses")
            else:
                failed.append("RTL8188CUS over-air transmit")
                say("FAIL  RTL8188CUS over-air transmit:", terminal_error[0] if terminal_error else
                    "no addressed response" if submitted else "no request submitted")
    if need_join:
        if associated:
            say("ok    RTL8188CUS association accepted (no WPA2 keys)")
        else:
            failed.append("RTL8188CUS association")
            say("FAIL  RTL8188CUS association:", terminal_error[0] if terminal_error else "no association acceptance")
    if options.rtl8188cus_eapol or options.rtl8188cus_wpa:
        if associated and eapol:
            say("ok    RTL8188CUS WPA2 message 1 received")
        else:
            failed.append("RTL8188CUS WPA2 message 1")
            say("FAIL  RTL8188CUS WPA2 message 1:", terminal_error[0] if terminal_error else "no valid message")
    if options.rtl8188cus_wpa:
        if verified and keys_installed:
            say("ok    RTL8188CUS WPA2 message 3 verified, CCMP keys read back, and message 4 submitted")
        else:
            failed.append("RTL8188CUS WPA2 exchange")
            say("FAIL  RTL8188CUS WPA2 exchange: expected message 3, CAM verification and message 4")
        if protected_data:
            say("ok    RTL8188CUS received hardware-decrypted protected data")
        else:
            say("INFO  No verified protected payload received; data path not proven")
        if wifi_dhcp and protected_data and protected_tx:
            say("ok    RTL8188CUS DHCP lease acquired through Wi-Fi only")
        else:
            failed.append("RTL8188CUS Wi-Fi DHCP")
            say("FAIL  RTL8188CUS Wi-Fi DHCP:",
                "no protected transmit submitted" if not protected_tx else
                "no verified protected reply" if not protected_data else
                "no lease on the isolated Wi-Fi path")
    if options.rtl8188cus_http:
        failed.append("RTL8188CUS HTTP handoff")
    if options.rtl8188cus_group_source:
        if group_rx:
            say("ok    RTL8188CUS decrypted the wired broadcast as an 802.11 group frame")
        else:
            failed.append("RTL8188CUS group RX")
            say("FAIL  RTL8188CUS group RX:", "AP delivered the probe as unicast" if unicast_probe
                else "no matching decrypted group frame")
    check("restart", restart)
    raise SystemExit(bool(failed))

check("records", save_records)
if options.sd_speed:
    lines = [line for line in (ROOT / "target/board/log.txt").read_text(encoding="utf-8").splitlines()
             if "sdspeed" in line]
    print("\n".join(lines), flush=True)
    if not any("sdspeed: done, 7/7 settings" in line for line in lines):
        failed.append("card speed")
    check("restart", restart)
    say("ALL CORRECT" if not failed else f"FAILED: {failed}")
    raise SystemExit(bool(failed))
if options.std_dir:
    check("std", std_checks)
    check("records at the end", save_records)
    check("restart", restart)
    say("ALL CORRECT" if not failed else f"FAILED: {failed}")
    raise SystemExit(bool(failed))
check("date from the internet", date)
check("a program", shows("hello", "Hello from MantOS!"))
check("messages between programs", shows("messages test", "messages-test ok"))
check("speed of messages", shows("messages speed", " us"))
check("name lookup", shows("nslookup example.com", "Address: "))
check("ping to the internet", shows("ping -c 2 example.com", " received"))
check("clock", clock)
check("alloc", shows("worker heap 7 500", "heap ok"))
check("compress with a foreign crate", shows("worker pack 102400", "pack ok 102400"))
check("a crash is named", shows("worker fault", "Program stopped by a fault"))
check("pipe into a file", shows("ls /bin | grep hell > /tmp/found", ""))
check("file as input", shows("cat < /tmp/found | cat", "hello"))
check("size and time of a file", shows("ls -l /tmp", time.strftime("%Y-%m-%d ", time.gmtime())))
check("settings", shows("ls /MantOS/conf", "startup.yml"))
if options.rtl8188cus_http:
    check("a page from the internet", shows("fetch http://example.com/", "Example Domain"))
check("file server", file_server)
time.sleep(0.5)
check("send a program and start it", send_program)
check("1 MB there and back", there_and_back)
check("40 small web pages", small_pages)
check("a program of 3 MiB", large_program)
check("many programs", many_programs)
check("web page", page)
time.sleep(max(0, appeared + min(options.stay, 280) - time.time()))
if "test-module" in shell.run("module"):
    check("crash and replacement of a module", modules)
check("records at the end", save_records)
check("restart", restart)
say("ALL CORRECT" if not failed else f"FAILED: {failed}")
raise SystemExit(bool(failed))

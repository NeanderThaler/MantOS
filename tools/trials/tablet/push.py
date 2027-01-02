"""Uploads a tablet boot image to a running MantOS.

    push.py IMAGE HOST [--env FILE] [--install]

By default, logs in over telnet, starts the file server in the background,
uploads IMAGE to /tmp and any referenced program folders to the card with HTTP
PUT, and runs "kernel reload" with the image's SHA-256. With --install, runs
"kernel install" instead and stages one trial at the next restart without
reloading or restarting the running kernel.
The password comes from MANTOS_PASSWORD or from MANTOS_PASSWORD=... in FILE.
The password is never printed. Uses only the Python standard library.
"""

import argparse
import base64
import hashlib
import os
import pathlib
import socket
import sys
import time

TELNET_PORT = 23
HTTP_PORT = 8080
REMOTE_NAME = "kernel.img"
REMOTE_PATH = f"/tmp/{REMOTE_NAME}"
MAX_UPLOAD = 16 * 1024 * 1024
INSTALL_SUCCESS = (
    b"kernel: written to the card. It gets one trial start at the next boot "
    b"from recovery."
)
IAC = 255


class PushError(Exception):
    pass


def read_password(env_file):
    if env_file:
        for line in pathlib.Path(env_file).read_text(encoding="utf-8-sig").splitlines():
            key, sep, value = line.partition("=")
            if sep and key.strip() == "MANTOS_PASSWORD":
                value = value.strip()
                if len(value) >= 2 and value[0] == value[-1] and value[0] in "\"'":
                    value = value[1:-1]
                return value.encode()
        raise PushError(f"{env_file}: no MANTOS_PASSWORD=... line")
    password = os.environ.get("MANTOS_PASSWORD")
    if password is None:
        raise PushError("set MANTOS_PASSWORD or use --env FILE")
    return password.encode()


def read_until(sock, needle, timeout=30):
    sock.settimeout(timeout)
    data = b""
    while needle not in data:
        chunk = sock.recv(4096)
        if not chunk:
            raise PushError(f"connection closed before {needle!r}: {data!r}")
        data += chunk
    return data


def strip_telnet(data):
    """Removes IAC commands; keeps the text bytes."""
    out = bytearray()
    i = 0
    while i < len(data):
        if data[i] != IAC:
            out.append(data[i])
            i += 1
            continue
        i += 1
        if i >= len(data):
            break
        cmd = data[i]
        i += 1
        if cmd == IAC:
            out.append(IAC)
        elif cmd in (251, 252, 253, 254):  # WILL WONT DO DONT
            i += 1  # skip the option byte
        elif cmd == 250:  # SB ... IAC SE
            while i + 1 < len(data) and not (data[i] == IAC and data[i + 1] == 240):
                i += 1
            i += 2
    return bytes(out)


def telnet_login(host, password):
    sock = socket.create_connection((host, TELNET_PORT), timeout=15)
    read_until(sock, b"Password: ")
    sock.sendall(password + b"\r\n")
    data = read_until(sock, b"msh> ", timeout=15)
    text = strip_telnet(data)
    if b"Wrong password" in text or b"Too many" in text:
        sock.close()
        raise PushError("telnet login failed; check the password")
    if b"Too many sessions" in text or b"Could not start" in text:
        sock.close()
        raise PushError("telnet: no shell slot free; close other telnet sessions")
    return sock


def shell_command(sock, command, prompt=b"msh> ", timeout=30):
    """Sends one line and returns everything up to the next prompt."""
    sock.sendall(command.encode("ascii") + b"\r\n")
    return strip_telnet(read_until(sock, prompt, timeout=timeout))


def start_fileserver(sock):
    output = shell_command(sock, "spawn /bin/fileserver")
    if b"Cannot listen" in output or b"cannot listen" in output:
        raise PushError("fileserver: port 8080 already in use; stop the old one first")
    if b"no system password" in output:
        raise PushError("fileserver: no system password on the tablet")
    if b"Executable not found" in output or b"Could not run" in output:
        raise PushError("fileserver: /bin/fileserver is missing; use a current tablet image")
    if b"pid=" not in output:
        raise PushError(f"fileserver did not start: {output!r}")


def upload(host, password, data, remote_path=REMOTE_PATH):
    token = base64.b64encode(b"mantos:" + password).decode("ascii")
    header = (
        f"PUT {remote_path} HTTP/1.1\r\n"
        f"Host: {host}\r\n"
        f"Authorization: Basic {token}\r\n"
        f"Content-Length: {len(data)}\r\n"
        "Connection: close\r\n\r\n"
    ).encode("ascii")
    # The answer comes only when the whole image has crossed the Wi-Fi.
    sock = socket.create_connection((host, HTTP_PORT), timeout=120)
    try:
        sock.sendall(header)
        offset = 0
        while offset < len(data):
            sent = sock.send(data[offset:offset + 65536])
            if sent <= 0:
                raise PushError("upload: connection closed while sending")
            offset += sent
        reply = b""
        while True:
            chunk = sock.recv(4096)
            if not chunk:
                break
            reply += chunk
            if b"\r\n\r\n" in reply and len(reply) > 4096:
                break
    finally:
        sock.close()
    first = reply.split(b"\r\n", 1)[0]
    if not first.startswith((b"HTTP/1.1 201 ", b"HTTP/1.1 204 ")):
        body = reply.split(b"\r\n\r\n", 1)[-1].decode("utf-8", "replace").strip()
        raise PushError(f"upload failed: {first.decode(errors='replace')} {body}")


def find_program_folders(image, data):
    if b"MantOS/programs/" not in data:
        return []
    root = image.parent / "card" / "MantOS" / "programs"
    folders = [
        folder for folder in sorted(root.glob("*"))
        if folder.is_dir()
        and f"MantOS/programs/{folder.name}".encode() in data
    ]
    if not folders:
        raise PushError(
            f"{image}: image references MantOS/programs/, but no matching local "
            f"program folder exists in {root}"
        )
    return folders


def install_kernel(sock):
    command = f"kernel install {REMOTE_PATH}"
    output = shell_command(sock, command, timeout=120)
    lines = []
    for line in output.replace(b"\r", b"").split(b"\n"):
        line = line.strip()
        if line.startswith(b"msh>"):
            line = line[4:].lstrip()
        if line and line != command.encode("ascii"):
            lines.append(line)
            print(line.decode("utf-8", "replace"))
    if lines != [INSTALL_SUCCESS]:
        raise PushError(
            "kernel install failed or was not confirmed; do not assume the image was staged"
        )
    print("staged for one trial at the next boot from recovery; the running kernel is unchanged")


def reload_kernel(sock, digest):
    sock.sendall(f"kernel reload {REMOTE_PATH} {digest}\r\n".encode("ascii"))
    data = b""
    try:
        while True:
            chunk = sock.recv(4096)
            if not chunk:
                break
            data += chunk
            if b"msh> " in strip_telnet(data):
                break
    except (ConnectionError, socket.timeout, OSError):
        pass  # the kernel ends the connection on success
    text = strip_telnet(data)
    for line in text.replace(b"\r", b"").split(b"\n"):
        line = line.strip()
        if line and not line.startswith(b"msh>") and b"kernel reload" not in line:
            print(line.decode("utf-8", "replace"))
    if b"SHA-256" in text or b"no tablet kernel" in text or b"cannot be started" in text:
        raise PushError("kernel reload was refused; see the message above")


def read_until_quiet(sock, quiet=3):
    """Everything until nothing more arrives for `quiet` seconds. The log may
    itself contain a prompt, so a prompt does not end it."""
    sock.settimeout(quiet)
    data = b""
    try:
        while True:
            chunk = sock.recv(4096)
            if not chunk:
                break
            data += chunk
    except socket.timeout:
        pass
    return strip_telnet(data)


def check_started_by_reload(sock):
    """A new kernel which fails gives way to the installed one, which answers
    just as well. Only a kernel which a reload started logs this line."""
    sock.sendall(b"log\r\n")
    if b"Kernel: started by reload" not in read_until_quiet(sock):
        raise PushError("the new kernel failed; the installed one runs again (see /tmp/previous.log)")


def wait_for_new_kernel(host, password, timeout=180):
    """Logs in again. The file server which was started before is gone in a new
    kernel. The new kernel's own message never arrives: it jumps too soon."""
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        try:
            sock = telnet_login(host, password)
        except (PushError, OSError):
            time.sleep(2)
            continue
        try:
            if b"fileserver" in shell_command(sock, "ps"):
                raise PushError("the old kernel still runs")
            check_started_by_reload(sock)
        finally:
            sock.close()
        return
    raise PushError("no answer from the tablet; look at its screen")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("image", type=pathlib.Path)
    parser.add_argument("host")
    parser.add_argument("--env", type=pathlib.Path, help="file with MANTOS_PASSWORD=...")
    parser.add_argument("--install", action="store_true",
                        help="stage one trial on the card; do not reload or restart")
    args = parser.parse_args(argv)
    try:
        password = read_password(args.env)
        data = args.image.read_bytes()
        if len(data) > MAX_UPLOAD:
            raise PushError(f"image is {len(data)} bytes; fileserver allows at most 16 MiB")
        program_folders = find_program_folders(args.image, data)
        digest = hashlib.sha256(data).hexdigest()
        print(f"uploading {args.image} ({len(data)} bytes) to {args.host}")
        shell = telnet_login(args.host, password)
        try:
            start_fileserver(shell)
            for folder in program_folders:
                remote = f"/sd/MantOS/programs/{folder.name}"
                for directory in ("/sd/MantOS", "/sd/MantOS/programs", remote):
                    shell_command(shell, f"mkdir {directory}")
                for program in sorted(folder.iterdir()):
                    if program.is_file():
                        upload(args.host, password, program.read_bytes(),
                               f"{remote}/{program.name}")
            upload(args.host, password, data)
            if args.install:
                print("uploaded; staging the image for one trial at the next restart")
                install_kernel(shell)
            else:
                print("uploaded; starting the new kernel")
                reload_kernel(shell, digest)
        finally:
            shell.close()
        if not args.install:
            wait_for_new_kernel(args.host, password)
            print("the new kernel runs")
    except (PushError, OSError) as error:
        print(f"push.py: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())

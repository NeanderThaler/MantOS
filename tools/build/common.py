"""What the image builders share."""

import hashlib
import os
from pathlib import Path
import re
import shutil
import subprocess
from urllib.request import Request, urlopen

ROOT = Path(__file__).resolve().parents[2]


def wsl_path(path):
    """C:\\folder as /mnt/c/folder; other arguments stay as they are."""
    match = re.match(r"^([A-Za-z]):[\\/](.*)$", path)
    if match:
        return f"/mnt/{match[1].lower()}/" + match[2].replace("\\", "/")
    return path.replace("\\", "/") if "\\" in path and os.path.exists(path) else path


def main_checkout(root=ROOT):
    """The main checkout of the repository: a worktree has no .env and no cache of its own."""
    git = root / ".git"
    if not git.is_file():
        return root
    directory = git.read_text(encoding="utf-8").partition(":")[2].strip()
    if os.name != "nt":
        directory = wsl_path(directory)
    # MAIN/.git/worktrees/NAME
    return (root / directory).resolve().parents[2]


def verify(data, name, size, digest):
    """The data itself, if it has the pinned size and SHA-256."""
    actual = hashlib.sha256(data).hexdigest()
    if len(data) != size or actual != digest:
        raise ValueError(
            f"{name}: expected {size} bytes and SHA-256 {digest}, "
            f"received {len(data)} bytes and SHA-256 {actual}"
        )
    return data


def matches(path, size, digest):
    """Whether the file exists with the pinned size and SHA-256."""
    path = Path(path)
    return (path.is_file() and path.stat().st_size == size
            and hashlib.sha256(path.read_bytes()).hexdigest() == digest)


def download(url):
    request = Request(url, headers={"User-Agent": "MantOS-firmware-fetch"})
    with urlopen(request, timeout=120) as response:
        return response.read()


def write_file(path, data):
    """Write through a .part file, so that no half file stays under the real name."""
    path = Path(path)
    temporary = path.with_name(path.name + ".part")
    try:
        temporary.write_bytes(data)
        temporary.replace(path)
    finally:
        temporary.unlink(missing_ok=True)


def read_env(path):
    """The NAME=value lines of a file like .env, without quotes around values."""
    values = {}
    for line in Path(path).read_text(encoding="utf-8-sig").splitlines():
        key, separator, value = line.partition("=")
        value = value.strip()
        if len(value) >= 2 and value[0] == value[-1] and value[0] in "\"'":
            value = value[1:-1]
        if separator:
            values[key.strip()] = value
    return values


def password_yml(password):
    """The content of /MantOS/conf/password.yml: only a salted hash is stored."""
    if isinstance(password, str):
        password = password.encode()
    if not 8 <= len(password) <= 128:
        raise ValueError("MANTOS_PASSWORD must contain 8 to 128 bytes")
    salt = os.urandom(16)
    digest = hashlib.pbkdf2_hmac("sha256", password, salt, 20000)
    return ("algorithm: pbkdf2-sha256\niterations: 20000\n"
            f"salt: {salt.hex()}\nhash: {digest.hex()}\n")


def arm_cargo(toolchain, command, manifest, target, target_dir, build_std="core"):
    """The start of every cargo call for an ARM machine."""
    return ["cargo", "+" + toolchain, command, "--release", "--locked", "--target", target,
            "--manifest-path", manifest, "--target-dir", target_dir, "-Zbuild-std=" + build_std]


def objcopy_binary(elf, binary, prefix="arm-linux-gnueabihf-"):
    """The raw memory image of a linked program."""
    subprocess.run([prefix + "objcopy", "-O", "binary", elf, binary], check=True)


def publish(paths, directory):
    """Copy finished images to the folder where the user looks for them."""
    directory = Path(directory)
    directory.mkdir(parents=True, exist_ok=True)
    for path in paths:
        print(f"Copied to {shutil.copy(path, directory / Path(path).name)}")

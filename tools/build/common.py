"""What the image builders share."""

import hashlib
import os
from pathlib import Path
import shutil
import subprocess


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

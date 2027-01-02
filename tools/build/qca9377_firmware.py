#!/usr/bin/env python3
"""Build local QCA9377 firmware for the AVM FRITZ!WLAN USB Stick AC 430.

The Linux SDIO container supplies the ath10k IE layout. The AVM driver archive
supplies the WLAN, OTP and board images. Both inputs and the resulting pair are
verified by size and SHA-256. No proprietary binary is stored in MantOS.
"""

import argparse
import hashlib
from pathlib import Path
import struct
import sys
import tempfile
from urllib.request import Request, urlopen
import zipfile

LINUX_COMMIT = "6569e83cfaab540272bc7ae4a28957a00e9f8d1a"
SDIO_URL = (
    "https://git.kernel.org/pub/scm/linux/kernel/git/firmware/"
    "linux-firmware.git/plain/ath10k/QCA9377/hw1.0/firmware-sdio-5.bin"
    f"?h={LINUX_COMMIT}"
)
SDIO_SIZE = 617852
SDIO_SHA256 = "017b4ae7bdb5821ecb439fbf96d198421a57926918f2513db5fbd6d9c01debe6"

AVM_ARCHIVE_NAME = "avm_fritz!wlanusb_stick_ac430_mu_mimo_x64_english_Build_061221.zip"
AVM_ARCHIVE_SIZE = 4489025
AVM_ARCHIVE_SHA256 = "241ade932b9b3a66d3ad5ee2c8de446d469c3a6637fcf406d05167e921c4f394"
AVM_FILES = {
    "fwuAC430mu_wlan_w8.bin": (
        576380,
        "12e68c71c1193095d76a05a2798aa542fc1612c93fcda6c73d37dc91fa29f7e8",
    ),
    "fwuAC430mu_otp_w8.bin": (
        23821,
        "1fcc4593a9649dbc907f36487c37476d178cf92ced249cb8a07648dc21896468",
    ),
    "fwuAC430mu_bdata_w8.bin": (
        8124,
        "514ee534d06c9edfe556136879e7329c87e028e41beab11d73af05a964000553",
    ),
}

MAGIC = b"QCA-ATH10K\0"
IE_VERSION, IE_FW_IMAGE, IE_OTP_IMAGE = 0, 3, 4
BOARD_SIZE = 8124
FIRMWARE_LABEL = b"WLAN.TF.1.1.1-AVM-11.3.4.0"
OUTPUTS = {
    "firmware.bin": (
        600316,
        "815ac0778524a4edf280041a34d66a5f556f69cbb821a42891f28dd05e88d5c4",
    ),
    "board.bin": (
        8124,
        "514ee534d06c9edfe556136879e7329c87e028e41beab11d73af05a964000553",
    ),
}


def verify(data, name, size, digest):
    actual = hashlib.sha256(data).hexdigest()
    if len(data) != size or actual != digest:
        raise ValueError(
            f"{name}: expected {size} bytes and SHA-256 {digest}, "
            f"received {len(data)} bytes and SHA-256 {actual}"
        )
    return data


def download(url):
    request = Request(url, headers={"User-Agent": "MantOS-firmware-fetch"})
    with urlopen(request, timeout=60) as response:
        return response.read()


def read_sdio(path=None):
    if path is None:
        data = download(SDIO_URL)
        name = SDIO_URL
    else:
        path = Path(path)
        data = path.read_bytes()
        name = str(path)
    return verify(data, name, SDIO_SIZE, SDIO_SHA256)


def read_avm_archive(path):
    path = Path(path)
    archive = path.read_bytes()
    verify(archive, str(path), AVM_ARCHIVE_SIZE, AVM_ARCHIVE_SHA256)
    try:
        with zipfile.ZipFile(path) as package:
            result = {}
            for name, (size, digest) in AVM_FILES.items():
                try:
                    data = package.read(name)
                except KeyError as error:
                    raise ValueError(f"{path}: missing {name}") from error
                result[name] = verify(data, f"{path}!{name}", size, digest)
            return result
    except zipfile.BadZipFile as error:
        raise ValueError(f"{path}: not a valid ZIP archive") from error


def parse_container(blob):
    if not blob.startswith(MAGIC):
        raise ValueError("not an ath10k QCA-ATH10K container")
    offset = (len(MAGIC) + 3) & ~3
    if len(blob) < offset:
        raise ValueError("truncated ath10k container header")
    elements = []
    seen = set()
    while offset < len(blob):
        if len(blob) - offset < 8:
            raise ValueError("truncated ath10k IE header")
        ie_id, length = struct.unpack_from("<II", blob, offset)
        start = offset + 8
        end = start + length
        padded_end = start + ((length + 3) & ~3)
        if end > len(blob) or padded_end > len(blob):
            raise ValueError(f"truncated ath10k IE {ie_id}")
        if ie_id in seen:
            raise ValueError(f"duplicate ath10k IE {ie_id}")
        seen.add(ie_id)
        elements.append((ie_id, blob[start:end]))
        offset = padded_end
    if not elements:
        raise ValueError("ath10k container has no IEs")
    return elements


def build_container(elements):
    output = bytearray(MAGIC.ljust((len(MAGIC) + 3) & ~3, b"\0"))
    for ie_id, data in elements:
        output += struct.pack("<II", ie_id, len(data))
        output += data
        output += b"\0" * (-len(data) & 3)
    return bytes(output)


def convert(sdio, avm):
    elements = parse_container(sdio)
    present = {ie_id for ie_id, _ in elements}
    missing = {IE_VERSION, IE_FW_IMAGE, IE_OTP_IMAGE} - present
    if missing:
        raise ValueError(f"SDIO container lacks IEs {sorted(missing)}")

    wlan_name = "fwuAC430mu_wlan_w8.bin"
    otp_name = "fwuAC430mu_otp_w8.bin"
    board_name = "fwuAC430mu_bdata_w8.bin"
    for name in (wlan_name, otp_name):
        data = avm[name]
        if len(data) < 8 or not data.startswith(b"SGMT"):
            raise ValueError(f"{name}: missing SGMT segment header")
    board = avm[board_name]
    if len(board) != BOARD_SIZE:
        raise ValueError(f"{board_name}: expected {BOARD_SIZE} bytes, got {len(board)}")

    replacements = {
        IE_VERSION: FIRMWARE_LABEL,
        IE_FW_IMAGE: avm[wlan_name],
        IE_OTP_IMAGE: avm[otp_name],
    }
    firmware = build_container(
        [(ie_id, replacements.get(ie_id, data)) for ie_id, data in elements]
    )
    return firmware, board


def fetch(destination, offline=False, avm_archive=None, sdio=None):
    destination = Path(destination).resolve()
    destination.mkdir(parents=True, exist_ok=True)
    if offline:
        for output, (size, digest) in OUTPUTS.items():
            target = destination / output
            if not target.is_file():
                raise FileNotFoundError(f"{target} does not exist")
            verify(target.read_bytes(), str(target), size, digest)
        return destination

    if avm_archive is None:
        raise ValueError("--avm-archive is required unless --offline is used")
    container = read_sdio(sdio)
    avm = read_avm_archive(avm_archive)
    firmware, board = convert(container, avm)
    outputs = {"firmware.bin": firmware, "board.bin": board}
    for output, data in outputs.items():
        size, digest = OUTPUTS[output]
        verify(data, output, size, digest)

    with tempfile.TemporaryDirectory(dir=destination) as temporary:
        staging = Path(temporary)
        for output, data in outputs.items():
            (staging / output).write_bytes(data)
        for output in outputs:
            target = destination / output
            (staging / output).replace(target)
            print(f"Wrote {target}")
    return destination


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "destination",
        nargs="?",
        type=Path,
        default=Path("target/qca9377-firmware"),
        help="local output directory (default: target/qca9377-firmware)",
    )
    parser.add_argument(
        "--avm-archive",
        type=Path,
        help="local AVM AC 430 MU-MIMO Windows driver ZIP (required online)",
    )
    parser.add_argument(
        "--sdio",
        type=Path,
        help="local pinned firmware-sdio-5.bin instead of downloading it",
    )
    parser.add_argument(
        "--offline",
        action="store_true",
        help="verify existing output files without downloading or converting",
    )
    args = parser.parse_args()
    try:
        fetch(args.destination, args.offline, args.avm_archive, args.sdio)
    except (OSError, ValueError) as error:
        print(f"qca9377_firmware: {error}", file=sys.stderr)
        return 1
    print(f"Set MANTOS_QCA_FIRMWARE={args.destination.resolve()} for the PC disk image.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

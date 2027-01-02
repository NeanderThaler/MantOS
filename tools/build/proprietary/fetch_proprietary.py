#!/usr/bin/env python3
"""Download the firmware which is not part of MantOS and check it.

  python3 tools/build/proprietary/fetch_proprietary.py [pc|pi|tablet]

The files are cached in tools/build/proprietary/DEVICE/ of the main checkout,
also when this runs in a worktree. A file with the right size and SHA-256 is not
downloaded again. Git ignores the cache; do not publish or redistribute it.
"""

import argparse
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import common  # noqa: E402
import qca9377_firmware as qca  # noqa: E402

DEVICES = {
    "pc": "avm-fritz-wlan-ac-430",
    "pi": "rtl8188cus-usb-dongle",
    "tablet": "galaxy-tab-s-sm-t805",
}
LINUX_FIRMWARE = ("https://git.kernel.org/pub/scm/linux/kernel/git/firmware/"
                  "linux-firmware.git/plain/")
CHAGALL = ("https://raw.githubusercontent.com/fcuzzocrea/"
           "android_vendor_samsung_chagall-common/lineage-17.1/proprietary/etc/wifi/")
# URL, size and SHA-256 of each file. Those of the PC are in qca9377_firmware.py.
FILES = {
    "pi": (
        (LINUX_FIRMWARE + "rtlwifi/rtl8192cufw_TMSC.bin", 16126,
         "c083f2db36ef33d0ffffc979aba1d40f55fa9dc38dce50f26e0108a21c080286"),
    ),
    "tablet": (
        (CHAGALL + "bcmdhd_sta.bin", 564642,
         "68325c38a7e8b1fcb6c36a17587486d7477ef8f03f44fbd9c8c2f50d9b89477e"),
        (CHAGALL + "nvram_net.txt_4354_a1", 3339,
         "b1aa3155032d41b4eb202451e23d29372eab8d456f67f3b245e6a68c20aad3bc"),
    ),
}


def cache_root(root=common.ROOT):
    return common.main_checkout(root) / "tools/build/proprietary"


def device_folder(device, cache=None):
    return (cache or cache_root()) / DEVICES[device]


def cached(url, target, size, digest):
    """Download `url` to `target`, unless the right file is there already."""
    if common.matches(target, size, digest):
        print(f"OK {target}")
        return
    print(f"Downloading {url}")
    common.write_file(target, common.verify(common.download(url), url, size, digest))
    print(f"Wrote {target}")


def fetch_pc(folder, convert=True):
    sdio = folder / "firmware-sdio-5.bin"
    archive = folder / qca.AVM_ARCHIVE_NAME
    cached(qca.SDIO_URL, sdio, qca.SDIO_SIZE, qca.SDIO_SHA256)
    cached(qca.AVM_ARCHIVE_URL, archive, qca.AVM_ARCHIVE_SIZE, qca.AVM_ARCHIVE_SHA256)
    for name, data in qca.read_avm_archive(archive).items():
        if not common.matches(folder / name, *qca.AVM_FILES[name]):
            common.write_file(folder / name, data)
            print(f"Extracted {folder / name}")
    if not convert:
        return
    try:
        qca.fetch(folder, offline=True)
    except (OSError, ValueError):
        qca.fetch(folder, avm_archive=archive, sdio=sdio)
    else:
        print(f"OK {folder / 'firmware.bin'} and board.bin")


def fetch(device, cache=None, convert=True):
    """Make the files of one device complete and return their folder."""
    folder = device_folder(device, cache)
    folder.mkdir(parents=True, exist_ok=True)
    # The main checkout may be on a branch without the .gitignore of the cache.
    guard = folder / ".gitignore"
    if not guard.exists():
        guard.write_text("*\n!README.md\n", encoding="ascii")
    if device == "pc":
        fetch_pc(folder, convert)
    else:
        for url, size, digest in FILES[device]:
            cached(url, folder / url.rsplit("/", 1)[-1], size, digest)
    return folder


def main(arguments=None):
    parser = argparse.ArgumentParser(description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("device", nargs="?", choices=DEVICES, help="default: all")
    parser.add_argument("--print-dir", action="store_true",
                        help="only print the cache folder, of the device if one is given")
    parser.add_argument("--no-convert", action="store_true",
                        help="pc: do not build firmware.bin and board.bin")
    args = parser.parse_args(arguments)
    if args.print_dir:
        print(device_folder(args.device) if args.device else cache_root())
        return 0
    try:
        for device in [args.device] if args.device else DEVICES:
            fetch(device, convert=not args.no_convert)
    except (OSError, ValueError) as error:
        print(f"fetch_proprietary: {error}", file=sys.stderr)
        return 1
    print("Private files; do not publish or redistribute them.")
    return 0


if __name__ == "__main__":
    sys.exit(main())

#!/usr/bin/env python3

import json
import os
from pathlib import Path
import shutil
import struct
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))
import make_disk
from kernel_set import DiskSets, decode_state, encode_state, KernelSetError

ROOT = Path(__file__).resolve().parents[2]


class DiskUpdateTests(unittest.TestCase):
    def setUp(self):
        (ROOT / "target").mkdir(exist_ok=True)
        self.temporary = tempfile.TemporaryDirectory(dir=ROOT / "target")
        self.root = Path(self.temporary.name)
        self.image = self.root / "disk.img"
        with self.image.open("wb") as stream:
            stream.truncate(make_disk.DEFAULT_SIZE)
        mbr = bytearray(make_disk.SECTOR)
        struct.pack_into("<B3xB3xII", mbr, 446, 0x80, 0x0C,
                         make_disk.PARTITION_START,
                         make_disk.DEFAULT_SIZE // make_disk.SECTOR - make_disk.PARTITION_START)
        mbr[510:] = b"\x55\xaa"
        with self.image.open("r+b") as stream:
            stream.write(mbr)
        subprocess.run(["mkfs.fat", "--offset=2048", "-F", "32", "-s", "1", str(self.image)],
                       check=True, stdout=subprocess.DEVNULL)
        self.sets = DiskSets(self.image)
        self.sets.mkdir("/bin")
        self.sets.mkdir("/MantOS")
        self.sets.mkdir("/MantOS/conf")

    def tearDown(self):
        self.temporary.cleanup()

    def source(self, name, data):
        path = self.root / name
        path.write_bytes(data)
        return path

    def read(self, path):
        destination = self.root / ("readback-" + path.strip("/").replace("/", "-"))
        self.sets.copy_out(path, destination)
        return destination.read_bytes()

    def test_wifi_firmware_comes_from_the_named_folder(self):
        with mock.patch.dict(os.environ, {"MANTOS_QCA_FIRMWARE": ""}):
            self.assertEqual(make_disk.wifi_firmware(), [])
        with mock.patch.dict(os.environ, {"MANTOS_QCA_FIRMWARE": "folder"}):
            self.assertEqual(make_disk.wifi_firmware(), [
                (Path("folder") / name, f"/MantOS/firmware/qca9377/{name}")
                for name in ("firmware.bin", "board.bin")])

    def test_update_preserves_owner_files_and_configuration(self):
        self.sets.copy_in(self.source("own", b"owner"), "/own.txt")
        self.sets.copy_in(self.source("old-config", b"owner settings"), "/MantOS/conf/keyboard.yml")
        self.sets.copy_in(self.source("old-program", b"old"), "/bin/hello")
        inputs = [
            (self.source("new-config", b"new settings"), "/MantOS/conf/keyboard.yml"),
            (self.source("new-program", b"new"), "/bin/hello"),
        ]
        def prepare(disk, kernel, run_dir, version, disk_name):
            prepared = run_dir / disk_name
            shutil.copyfile(disk, prepared)
            return prepared

        with mock.patch.object(make_disk, "disk_inputs", return_value=inputs), \
                mock.patch.object(make_disk, "_prepare_x86_disk", side_effect=prepare):
            make_disk.update_disk(self.root, self.image, self.root / "unused", "test")
        self.assertEqual(self.read("/own.txt"), b"owner")
        self.assertEqual(self.read("/MantOS/conf/keyboard.yml"), b"owner settings")
        self.assertEqual(self.read("/bin/hello"), b"new")

    def test_a_new_disk_kernel_replaces_an_update_from_within(self):
        self.sets.stage_next(self.source("updated", b"updated kernel"), "updated")
        state = self.sets.read_state()
        state.update(active=state["candidate"], fallback=0, candidate=4, trial=1)
        self.sets.write_state(state)
        self.sets.install(self.source("built", b"built kernel"), "built")
        state = self.sets.read_state()
        self.assertEqual((state["active"], state["fallback"], state["trial"]), (0, 1, 1))
        self.assertEqual(self.sets.read("current", None)[0]["version"], "built")
        self.assertEqual(self.sets.read("fallback", None)[0]["version"], "updated")

    def test_next_is_staged_with_a_verified_record(self):
        kernel = self.source("candidate", b"candidate kernel")
        self.sets.stage_next(kernel, "candidate")
        state = self.sets.read_state()
        self.assertEqual(state["trial"], 2)
        self.assertEqual(state["candidate"], 3)
        info, _ = self.sets.read("next", None)
        self.assertEqual(info["version"], "candidate")
        damaged = bytearray(encode_state(**state))
        damaged[16] ^= 1
        path = self.source("damaged-state", damaged)
        self.sets.copy_in(path, "/MantOS/kernel/boot.st8")
        with self.assertRaises(KernelSetError):
            self.sets.read_state()

    def test_manifest_names_every_program_image_target(self):
        root = self.root / "manifest-root"
        (root / "tools").mkdir(parents=True)
        (root / "programs" / "newprogram").mkdir(parents=True)
        (root / "Makefile").write_text("newprogram_image:\n")
        (root / "tools" / "pc_disk_manifest.json").write_text(json.dumps({"programs": []}))
        with self.assertRaisesRegex(ValueError, "newprogram"):
            make_disk.load_manifest(root)

    def test_manifest_names_hyphenated_program_image_target(self):
        root = self.root / "manifest-root"
        (root / "tools").mkdir(parents=True)
        (root / "programs" / "new-program").mkdir(parents=True)
        (root / "Makefile").write_text("new-program_image:\n")
        (root / "tools" / "pc_disk_manifest.json").write_text(json.dumps({"programs": []}))
        with self.assertRaisesRegex(ValueError, "new-program"):
            make_disk.load_manifest(root)

    def test_existing_output_is_refused_without_update_or_force(self):
        with self.assertRaisesRegex(ValueError, "refusing to replace"):
            make_disk.make_disk(self.root, self.image, self.root / "kernel", "test",
                                make_disk.DEFAULT_SIZE)


if __name__ == "__main__":
    unittest.main()

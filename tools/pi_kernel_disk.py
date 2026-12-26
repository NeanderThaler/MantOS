#!/usr/bin/env python3
"""A disposable raw FAT32 image implementing the Pi kernel disk contract.

The image is created exclusively; an existing image is never formatted or
modified. All file data crosses mtools through standard input/output, so disk
paths never become host paths. Use as a context manager or call ``close``.
"""

import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile


DEFAULT_SIZE = 64 * 1024 * 1024
_SEGMENT = re.compile(r"[A-Za-z0-9][A-Za-z0-9._ -]*")


class Fat32DiskError(RuntimeError):
    pass


def _path(path, allow_root=False):
    if not isinstance(path, str) or not path.startswith("/") or "\x00" in path:
        raise ValueError(f"invalid absolute disk path: {path!r}")
    if path == "/":
        if allow_root:
            return path
        raise ValueError("disk path must name an entry below the root")
    if path.endswith("/"):
        raise ValueError(f"disk path must not have a trailing slash: {path!r}")
    if any(not _SEGMENT.fullmatch(part) for part in path[1:].split("/")):
        raise ValueError(f"unsafe disk path: {path!r}")
    return path


class Fat32Disk:
    """Create and access a private FAT32 image without mounting it.

    ``image`` may name a new path in an existing directory. If omitted, a
    temporary directory below the repository's ``target`` directory is used.
    The image is removed by ``close``; an existing path is refused.
    """

    def __init__(self, image=None, size=DEFAULT_SIZE):
        if isinstance(size, bool) or not isinstance(size, int) or size <= 0 or size % 512:
            raise ValueError("image size must be a positive multiple of 512 bytes")
        self._closed = False
        self._created = False
        self._temporary = None
        self._identity = None
        if image is None:
            root = Path(__file__).resolve().parents[1] / "target"
            root.mkdir(parents=True, exist_ok=True)
            self._temporary = tempfile.TemporaryDirectory(
                prefix="pi-kernel-disk-", dir=root
            )
            image = Path(self._temporary.name) / "disk.img"
        else:
            image = Path(image)
            if not image.is_absolute():
                image = Path.cwd() / image
            if not image.parent.is_dir():
                raise ValueError(f"image parent directory does not exist: {image.parent}")
        self.image = image
        self._tools = {}
        missing = []
        for name in ("mkfs.fat", "mcopy", "mmd", "mdir", "mtype", "mdel", "mrd"):
            tool = shutil.which(name)
            if tool is None:
                missing.append(name)
            else:
                self._tools[name] = tool
        if missing:
            self.close()
            raise Fat32DiskError("required tools not found: " + ", ".join(missing))
        try:
            with self.image.open("xb") as stream:
                self._created = True
                stream.truncate(size)
            stat = self.image.stat()
            self._identity = (stat.st_dev, stat.st_ino)
            result = self._invoke("mkfs.fat", ["-F", "32", "-s", "1", str(self.image)])
            if result.returncode != 0:
                raise Fat32DiskError(
                    "mkfs.fat failed: " + result.stderr.decode("utf-8", "replace").strip()
                )
        except FileExistsError as error:
            self.close()
            raise ValueError(f"refusing to overwrite existing image: {self.image}") from error
        except Exception:
            self.close()
            raise

    def __enter__(self):
        return self

    def __exit__(self, exc_type, exc_value, traceback):
        self.close()
        return False

    def close(self):
        if self._closed:
            return
        self._closed = True
        try:
            if self._created:
                try:
                    stat = self.image.lstat()
                    if self._identity == (stat.st_dev, stat.st_ino):
                        self.image.unlink()
                except FileNotFoundError:
                    pass
        finally:
            if self._temporary is not None:
                self._temporary.cleanup()

    def _invoke(self, tool, arguments, data=None):
        try:
            return subprocess.run(
                [self._tools[tool], *arguments],
                input=data,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                check=False,
                env=dict(os.environ, LC_ALL="C"),
            )
        except OSError as error:
            raise Fat32DiskError(f"cannot run {tool}: {error}") from error

    def _run(self, tool, *arguments, data=None):
        if self._closed:
            raise Fat32DiskError("disk is closed")
        return self._invoke(tool, ["-i", str(self.image), *arguments], data)

    @staticmethod
    def _target(path):
        return "::" + path

    @staticmethod
    def _error(result):
        return result.stderr.decode("utf-8", "replace").strip()

    def is_directory(self, path):
        path = _path(path, allow_root=True)
        target = self._target(path if path == "/" else path + "/")
        return self._run("mdir", target).returncode == 0

    def mkdir(self, path):
        path = _path(path)
        if self.is_directory(path):
            return True
        return self._run("mmd", self._target(path)).returncode == 0

    def read(self, path):
        path = _path(path)
        target = self._target(path)
        result = self._run("mtype", target)
        if result.returncode == 0:
            return result.stdout
        if self._run("mdir", target).returncode == 0:
            raise Fat32DiskError(f"cannot read {path}: {self._error(result)}")
        return None

    def write(self, path, value):
        path = _path(path)
        if not isinstance(value, (bytes, bytearray, memoryview)):
            raise TypeError("disk file data must be bytes-like")
        result = self._run(
            "mcopy", "-o", "-", self._target(path), data=bytes(value)
        )
        return result.returncode == 0

    def delete(self, path):
        path = _path(path)
        return self._run("mdel", self._target(path)).returncode == 0

    def rmdir(self, path):
        path = _path(path)
        return self._run("mrd", self._target(path)).returncode == 0

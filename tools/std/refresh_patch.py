#!/usr/bin/env python3
"""Regenerate the MantOS std patch from pinned rust-src.

The two support files copied by build.sh are intentionally not part of the
patch.  The patch itself contains every other difference between upstream and
the MantOS source tree.
"""

import argparse
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path


ROOT = Path(__file__).resolve().parents[2]
PATCH = ROOT / "tools/std/mantos.patch"
NIGHTLY = "nightly-2026-12-01"
SUPPORT_FILES = (
    (
        Path("programs/sdk/src/heap.rs"),
        Path("std/src/sys/alloc/mantos/mantos_heap.rs"),
    ),
    (
        Path("kernel/shared/src/net/dns.rs"),
        Path("std/src/sys/net/connection/mantos/mantos_dns_codec.rs"),
    ),
)
TIMESTAMP = "1970-01-01 00:00:00 +0000"
HEADER = re.compile(
    r"^(---|\+\+\+) (library-original|library)/(.+?)\t[^\n]*$",
    re.MULTILINE,
)


def run(command, **kwargs):
    return subprocess.run(command, check=True, text=True, **kwargs)


def copy_support_files(repository, patched):
    for source, relative in SUPPORT_FILES:
        source = repository / source
        destination = patched / relative
        destination.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(source, destination)


def apply_patch(patched, patch):
    result = subprocess.run(
        ["patch", "-p1", "-i", str(patch)],
        cwd=patched,
        text=True,
        capture_output=True,
    )
    if result.returncode:
        raise RuntimeError(
            "the existing patch does not apply to the selected rust-src; "
            "resolve the upstream conflict before refreshing it\n"
            + result.stdout
            + result.stderr
        )


def normalized_diff(original, patched):
    result = subprocess.run(
        [
            "diff",
            "-ruN",
            "--exclude=mantos_heap.rs",
            "--exclude=mantos_dns_codec.rs",
            "library-original",
            "library",
        ],
        cwd=original.parent,
        text=True,
        capture_output=True,
    )
    if result.returncode not in (0, 1):
        raise RuntimeError(result.stderr or "diff failed")
    return HEADER.sub(
        lambda match: f"{match.group(1)} {match.group(2)}/{match.group(3)}\t{TIMESTAMP}",
        result.stdout,
    )


def generate_patch(source, patched_source=None, repository=ROOT, patch=PATCH):
    """Return a deterministic patch from upstream and a patched source tree.

    ``patched_source`` is the tree produced by the normal build after the old
    patch has been applied.  It is required for an upstream refresh.  Without
    it, the old patch is applied to ``source`` as a convenience for regenerating
    the same pinned toolchain's patch.
    """
    source = source.resolve()
    if not (source / "std").is_dir():
        raise RuntimeError(f"not a Rust library source directory: {source}")
    if patched_source is not None and not patched_source.resolve().is_dir():
        raise RuntimeError(f"not a patched source directory: {patched_source}")
    with tempfile.TemporaryDirectory(prefix="mantos-std-refresh-") as temporary:
        temporary = Path(temporary)
        original = temporary / "library-original"
        patched = temporary / "library"
        shutil.copytree(source, original)
        if patched_source is None:
            shutil.copytree(source, patched)
            copy_support_files(repository, patched)
            apply_patch(patched, patch)
        else:
            shutil.copytree(patched_source.resolve(), patched)
        return normalized_diff(original, patched)


def patch_tree(source, patch, repository, destination):
    shutil.copytree(source, destination)
    copy_support_files(repository, destination)
    apply_patch(destination, patch)


def source_files(tree):
    """Return source files, excluding the two files copied outside the patch."""
    excluded = {relative for _, relative in SUPPORT_FILES}
    result = {}
    for path in tree.rglob("*"):
        if not path.is_file():
            continue
        relative = path.relative_to(tree)
        if relative in excluded or path.suffix in (".orig", ".rej"):
            continue
        result[relative] = path.read_bytes()
    return result


def patches_equivalent(source, current, generated, repository):
    """Compare the trees produced by two patches, ignoring diff formatting."""
    with tempfile.TemporaryDirectory(prefix="mantos-std-check-") as temporary:
        temporary = Path(temporary)
        old_tree = temporary / "old"
        new_tree = temporary / "new"
        current_patch = temporary / "current.patch"
        current_patch.write_text(current, encoding="utf-8")
        patch_tree(source, current_patch, repository, old_tree)
        generated_patch = temporary / "generated.patch"
        generated_patch.write_text(generated, encoding="utf-8")
        patch_tree(source, generated_patch, repository, new_tree)
        return source_files(old_tree) == source_files(new_tree)


def pinned_source():
    rustc = Path.home() / ".cargo/bin/rustc"
    result = run(
        [str(rustc), f"+{NIGHTLY}", "--print", "sysroot"],
        capture_output=True,
    )
    sysroot = Path(result.stdout.strip())
    source = sysroot / "lib/rustlib/src/rust/library"
    if not source.is_dir():
        raise RuntimeError(
            f"rust-src is missing for {NIGHTLY}; install it without changing "
            "this toolchain"
        )
    return source


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--source", type=Path, help="upstream rust library source directory")
    parser.add_argument(
        "--patched-source",
        type=Path,
        help="manually patched source tree for an upstream refresh",
    )
    parser.add_argument("--output", type=Path, help="write the regenerated patch here")
    parser.add_argument(
        "--check",
        action="store_true",
        help="compare the generated patch with tools/std/mantos.patch",
    )
    args = parser.parse_args()
    if args.check and args.output:
        parser.error("--check and --output are mutually exclusive")
    try:
        source = args.source or pinned_source()
        generated = generate_patch(source, args.patched_source)
        if args.check:
            current = PATCH.read_text(encoding="utf-8")
            if args.patched_source is not None or not patches_equivalent(
                source, current, generated, ROOT
            ):
                print("mantos.patch is out of date; regenerate it with --output", file=sys.stderr)
                return 1
            print("mantos.patch is current")
            return 0
        if args.output:
            args.output.write_text(generated, encoding="utf-8")
            print(f"wrote {args.output}")
        else:
            sys.stdout.write(generated)
        return 0
    except (OSError, RuntimeError) as error:
        print(error, file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())

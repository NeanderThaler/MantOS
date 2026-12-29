#!/usr/bin/env python3
"""Stage the target rlibs from a Cargo -Zbuild-std release directory."""

import argparse
import os
from pathlib import Path
import shutil
import sys


TARGET = "x86_64-unknown-mantos"
REQUIRED = ("core", "alloc", "std", "compiler_builtins", "panic_unwind")


def find_rlibs(deps: Path) -> list[Path]:
    build = deps / "build"
    if build.is_dir():
        # The out directories contain target libraries. Run directories contain
        # host build-script output and must not be copied into the sysroot.
        return sorted(
            path for path in build.glob("*/*/out/lib*.rlib") if path.is_file()
        )
    # Also accept the older Cargo layout when --deps names release/deps.
    return sorted(path for path in deps.glob("lib*.rlib") if path.is_file())


def crate_name(path: Path) -> str:
    stem = path.name[3:-len(".rlib")]
    return stem.rsplit("-", 1)[0] if "-" in stem else stem


def select_rlibs(deps: Path) -> list[Path]:
    files = find_rlibs(deps)
    by_crate = {}
    for path in files:
        by_crate.setdefault(crate_name(path), []).append(path)

    errors = []
    for name in REQUIRED:
        matches = by_crate.get(name, [])
        if not matches:
            errors.append(f"missing required {name} rlib (lib{name}-*.rlib)")
        elif len(matches) != 1:
            choices = ", ".join(str(path) for path in matches)
            errors.append(f"ambiguous required {name} rlib: {choices}")
    if errors:
        raise RuntimeError("\n".join(errors))
    return files


def stage(deps: Path, output: Path) -> list[Path]:
    libraries = select_rlibs(deps)
    # Pinned Cargo leaves a metadata stub in each archive; rustc needs its sibling.
    sources = libraries + [meta for lib in libraries if (meta := lib.with_suffix(".rmeta")).is_file()]
    destination_dir = output / "lib" / "rustlib" / TARGET / "lib"
    destinations = [destination_dir / path.name for path in sources]

    names = [path.name for path in destinations]
    if len(names) != len(set(names)):
        raise RuntimeError("multiple input rlibs have the same output filename")
    for destination in destinations:
        if os.path.lexists(destination):
            raise RuntimeError(f"refusing to overwrite existing output {destination}")

    destination_dir.mkdir(parents=True, exist_ok=True)
    created = []
    try:
        for source, destination in zip(sources, destinations):
            with source.open("rb") as input_file:
                with destination.open("xb") as output_file:
                    created.append(destination)
                    shutil.copyfileobj(input_file, output_file)
    except Exception:
        for path in created:
            path.unlink(missing_ok=True)
        raise
    return destinations


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--deps", type=Path, required=True,
                        help="Cargo release or release/deps directory")
    parser.add_argument("--output", type=Path, required=True,
                        help="sysroot output directory")
    args = parser.parse_args(argv)
    if not args.deps.is_dir():
        print(f"rustc_sysroot.py: not a directory: {args.deps}", file=sys.stderr)
        return 1
    try:
        destinations = stage(args.deps, args.output)
    except (OSError, RuntimeError) as error:
        print(f"rustc_sysroot.py: {error}", file=sys.stderr)
        return 1
    print(f"staged {len(destinations)} sysroot files in {destinations[0].parent}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

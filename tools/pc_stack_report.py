#!/usr/bin/env python3
"""Build the PC kernel and report static frames larger than 4 KiB."""

import argparse
import os
from pathlib import Path
import shutil
import subprocess
import tempfile


LIMIT = 4096
ROOT = Path(__file__).resolve().parents[1]


def parse_report(text):
    """Return all (symbol, bytes, kind) records from LLVM stack usage."""
    records = []
    for number, line in enumerate(text.splitlines(), 1):
        if not line:
            continue
        try:
            location, size, kind = line.rsplit("\t", 2)
            location, symbol = location.rsplit(":", 1)
            size = int(size)
        except (ValueError, TypeError) as error:
            raise ValueError(f"invalid stack usage line {number}: {line!r}") from error
        if not location or not symbol or size < 0:
            raise ValueError(f"invalid stack usage line {number}: {line!r}")
        if kind not in ("static", "dynamic"):
            raise ValueError(f"unknown stack usage type on line {number}: {kind!r}")
        records.append((symbol, size, kind))
    if len(records) < 2:
        raise ValueError("expected multiple final-codegen function records")
    return records


def read_report(path):
    if not path.is_file():
        raise RuntimeError(f"missing LLVM stack usage report: {path}")
    text = path.read_text(encoding="utf-8")
    if not text.strip():
        raise RuntimeError(f"empty LLVM stack usage report: {path}")
    return parse_report(text)


def large_frames(records):
    frames = [(symbol, size) for symbol, size, kind in records
              if kind == "static" and size > LIMIT]
    return sorted(frames, key=lambda frame: (-frame[1], frame[0]))


def demangle(symbol):
    if not symbol.startswith(("_Z", "__Z", "_R")):
        return symbol
    tool = shutil.which("c++filt")
    if tool is None:
        return symbol
    result = subprocess.run([tool, symbol], check=True, capture_output=True, text=True)
    return result.stdout.strip()


def build_report():
    with tempfile.TemporaryDirectory(prefix="mantos-pc-stack-") as temporary:
        directory = Path(temporary)
        report = directory / "mantos64.su"
        environment = os.environ.copy()
        environment["CARGO_TARGET_DIR"] = str(directory / "target")
        subprocess.run(
            ["cargo", "rustc", "--release", "--locked", "--bin", "mantos64", "--",
             "-C", f"llvm-args=--stack-usage-file={report}"],
            cwd=ROOT / "kernel/x64", env=environment, check=True,
        )
        records = read_report(report)
        return records, [(demangle(symbol), size)
                         for symbol, size in large_frames(records)]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--input", type=Path, help="read an existing LLVM stack-usage file")
    args = parser.parse_args()
    try:
        if args.input:
            records = read_report(args.input)
            frames = large_frames(records)
        else:
            records, frames = build_report()
    except (OSError, RuntimeError, subprocess.CalledProcessError, ValueError) as error:
        parser.exit(1, f"pc-stack-report: {error}\n")
    print(f"Validated {len(records)} final-codegen function records.")
    if not frames:
        print("No PC kernel function has a static frame larger than 4096 bytes.")
        return
    print("PC kernel static frames larger than 4096 bytes (not total stack depth):")
    for symbol, size in frames:
        print(f"{size:8d}  {symbol}")


if __name__ == "__main__":
    main()

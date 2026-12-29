"""Run the same scoped I/O example as the two MantOS guests on Linux."""

from pathlib import Path
import subprocess
import tempfile

from check import udp_peer


def main():
    crates = Path(__file__).resolve().parent / "crates"
    with tempfile.TemporaryDirectory() as directory:
        target = Path(directory)
        subprocess.run(["cargo", "build", "--release", "--locked", "--bin", "scoped_io",
                        "--target-dir", directory], cwd=crates, check=True)
        source = target / "crate-input.json"
        source.write_text('{"name":"MantOS","numbers":[1,2,3]}', encoding="utf-8")
        with udp_peer() as port:
            output = subprocess.check_output(
                [target / "release/scoped_io", source, f"127.0.0.1:{port}"],
                timeout=10, text=True,
            )
        if output.splitlines() != ["live I/O ok", "scoped I/O ok 3"]:
            raise RuntimeError(f"unexpected scoped_io output: {output!r}")
        print(output, end="")


if __name__ == "__main__":
    main()

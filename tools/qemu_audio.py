#!/usr/bin/env python3
"""Play the SDK audio test in QEMU and verify the emitted WAV samples.

Usage: python3 tools/qemu_audio.py --disk mantoshdd.img \
  --kernel kernel/x64/kernel64.bin --output qemu-audio.wav

The disk is copied and never modified. No Pi or tablet image is involved.
"""

import argparse
from pathlib import Path
import struct
import subprocess
import sys
import tempfile
import time
import wave

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))
from conformance import PROMPT, _prepare_x86_disk, _stop_process, _wait_serial
from qemu_regression import _monitor, _type


def check_wav(path):
    with wave.open(str(path), "rb") as audio:
        channels = audio.getnchannels()
        width = audio.getsampwidth()
        rate = audio.getframerate()
        frames = audio.getnframes()
        pcm = audio.readframes(frames)
    if (channels, width, rate) != (2, 2, 48_000):
        raise RuntimeError(f"unexpected WAV format: {(channels, width, rate)}")
    if frames < 48_000:
        raise RuntimeError(f"only {frames} frames reached QEMU's WAV backend")
    samples = struct.unpack(f"<{len(pcm) // 2}h", pcm)
    peak = max(abs(sample) for sample in samples)
    nonzero = sum(sample != 0 for sample in samples)
    if peak < 1000 or nonzero < 20_000:
        raise RuntimeError(f"WAV is silent or incomplete: peak={peak}, nonzero={nonzero}")
    print(f"PASS: QEMU received {frames} stereo frames at {rate} Hz; peak={peak}")


def run(disk, kernel, qemu, output, timeout):
    root = Path(__file__).resolve().parents[1]
    program = root / "programs/audiotest/target/x86_64-unknown-none/release/audiotest"
    if not program.is_file():
        raise RuntimeError("build audiotest_image first")
    with tempfile.TemporaryDirectory(prefix="mantos-audio-") as directory:
        run_dir = Path(directory)
        copy = _prepare_x86_disk(disk, kernel, run_dir)
        subprocess.run(
            ["mcopy", "-o", "-i", f"{copy}@@1048576", str(program), "::/bin/audiotest"],
            check=True,
        )
        serial = run_dir / "serial.log"
        wav = run_dir / "audio.wav"
        command = [
            qemu,
            "-display", "none",
            "-monitor", "stdio",
            "-no-shutdown",
            "-serial", f"file:{serial}",
            "-drive", f"file={copy},format=raw",
            "-audiodev", f"wav,id=audio0,path={wav},out.fixed-settings=on,out.mixing-engine=on,out.frequency=48000,out.channels=2,out.format=s16",
            "-device", "AC97,audiodev=audio0",
        ]
        process = subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.DEVNULL)
        try:
            deadline = time.monotonic() + timeout
            _wait_serial(serial, process, deadline, lambda data: PROMPT.encode() in data, "the shell prompt")
            _type(process, "run /bin/audiotest\n")
            output_data = _wait_serial(
                serial,
                process,
                deadline,
                lambda data: b"audio-ok" in data or b"audio error" in data or b"audio timeout" in data,
                "the audio test result",
            )
            if b"audio-ok frames=48000" not in output_data:
                raise RuntimeError(output_data.decode("utf-8", "replace")[-4000:])
            time.sleep(2.0)
            _monitor(process, "quit")
            process.wait(timeout=5)
            process.stdin.close()
            output.write_bytes(wav.read_bytes())
            check_wav(output)
            print(f"WAV written to {output}")
        except Exception:
            if serial.exists():
                output.with_suffix(".log").write_bytes(serial.read_bytes())
                print(serial.read_text(errors="replace")[-12000:])
            raise
        finally:
            _stop_process(process)
            if process.stdin and not process.stdin.closed:
                process.stdin.close()


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--disk", required=True, type=Path)
    parser.add_argument("--kernel", required=True, type=Path)
    parser.add_argument("--output", type=Path, default=Path("qemu-audio.wav"))
    parser.add_argument("--qemu", default="qemu-system-x86_64")
    parser.add_argument("--timeout", type=float, default=45)
    args = parser.parse_args()
    try:
        run(args.disk, args.kernel, args.qemu, args.output, args.timeout)
    except (OSError, RuntimeError, TimeoutError, subprocess.SubprocessError) as error:
        print(f"FAIL: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

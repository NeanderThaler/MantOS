#!/usr/bin/env bash
# Run the host tests and cross-builds without requiring QEMU or hardware.
set -u

ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
cd "$ROOT" || exit 1

PARTS=("$@")
if [ "$#" -eq 0 ]; then
    PARTS=(unit pc-build pi-build docs)
fi

for part in "${PARTS[@]}"; do
    case "$part" in
        unit|pc-build|pi-build|docs) ;;
        *) printf 'unknown test part: %s\n' "$part" >&2; exit 2 ;;
    esac
done

LOG_DIR=${MANTOS_TEST_LOG_DIR:-"$ROOT/target/test-logs"}
mkdir -p "$LOG_DIR" || exit 1
FAILED=0

passed_count() {
    awk '
        /test result:/ {
            line = $0
            if (match(line, /[0-9]+ passed/)) {
                value = substr(line, RSTART, RLENGTH)
                sub(/ passed$/, "", value)
                total += value
            }
        }
        /Ran [0-9]+ tests? in / {
            line = $0
            if (match(line, /Ran [0-9]+ tests?/)) {
                value = substr(line, RSTART, RLENGTH)
                sub(/^Ran /, "", value)
                sub(/ tests?$/, "", value)
                total += value
            }
        }
        END { print total + 0 }
    ' "$1"
}

run_item() {
    local name=$1
    shift
    local log="$LOG_DIR/${name//\//_}.log"
    local start=$SECONDS
    local status passed

    if "$@" >"$log" 2>&1; then
        status=0
    else
        status=$?
    fi
    passed=$(passed_count "$log")
    if [ "$status" -eq 0 ]; then
        printf 'ok %s %s passed (%ss)\n' "$name" "$passed" "$((SECONDS - start))"
    else
        printf 'FAIL %s %s passed (%ss, exit %s)\n' \
            "$name" "$passed" "$((SECONDS - start))" "$status"
        cat "$log" >&2
        FAILED=1
    fi
}

in_dir() {
    local directory=$1
    shift
    (cd "$directory" && "$@")
}

rust_host_tests() {
    local directory=$1
    local wrapper=
    case "$directory" in
        kernel/shared|kernel/x64)
            wrapper="$ROOT/tools/rustc/rustc_kernel_warnings.sh"
            chmod +x "$wrapper"
            ;;
    esac
    if [ -n "$wrapper" ]; then
        in_dir "$directory" env -u RUSTFLAGS -u CARGO_ENCODED_RUSTFLAGS -u RUSTC_WRAPPER \
            RUSTC_WORKSPACE_WRAPPER="$wrapper" \
            cargo test --locked --target x86_64-unknown-linux-gnu --no-fail-fast
    else
        in_dir "$directory" cargo test --locked --target x86_64-unknown-linux-gnu --no-fail-fast
    fi
}

arm_host_tests() (
    mkdir -p "$ROOT/target" || exit 1
    work=$(mktemp -d "$ROOT/target/arm-host-tests.XXXXXX") || exit 1
    trap 'rm -rf "$work"' EXIT
    mkdir -p "$work/kernel/arm/rust" "$work/kernel/shared" "$work/drivers/rtl8188cus" \
        "$work/drivers/smsc95xx" "$work/abi" || exit 1
    cp -R "$ROOT/drivers/rtl8188cus/src" "$ROOT/drivers/rtl8188cus/Cargo.toml" \
        "$work/drivers/rtl8188cus/" || exit 1
    cp -R "$ROOT/drivers/smsc95xx/src" "$ROOT/drivers/smsc95xx/Cargo.toml" \
        "$work/drivers/smsc95xx/" || exit 1
    cp -R "$ROOT/kernel/arm/rust/src" "$ROOT/kernel/arm/rust/tests" \
        "$work/kernel/arm/rust/" || exit 1
    cp "$ROOT/kernel/arm/rust/Cargo.toml" "$ROOT/kernel/arm/rust/Cargo.lock" \
        "$ROOT/kernel/arm/rust/build.rs" "$work/kernel/arm/rust/" || exit 1
    cp -R "$ROOT/kernel/shared/src" "$ROOT/kernel/shared/assets" \
        "$work/kernel/shared/" || exit 1
    cp "$ROOT/kernel/shared/Cargo.toml" "$ROOT/kernel/shared/Cargo.lock" \
        "$work/kernel/shared/" || exit 1
    cp -R "$ROOT/abi/src" "$ROOT/abi/Cargo.toml" "$ROOT/abi/Cargo.lock" \
        "$work/abi/" || exit 1
    mkdir -p "$work/kernel/arm/rust/tools/misc" || exit 1
    cp "$ROOT/tools/misc/mlgr_decode.py" "$ROOT/tools/misc/mlgr_slot_decode.py" \
        "$work/kernel/arm/rust/tools/misc/" || exit 1

    # Host tests need the library and integration tests, not firmware bins.
    python3 - "$work/kernel/arm/rust/Cargo.toml" <<'PY' || exit 1
from pathlib import Path
import re
import sys

path = Path(sys.argv[1])
text = path.read_text(encoding="utf-8")
text = re.sub(r"(?ms)^\[\[bin\]\]\n.*?(?=^\[|\Z)", "", text)
text = text.replace("publish = false", "publish = false\nautobins = false", 1)
path.write_text(text, encoding="utf-8")
PY
    cd "$work/kernel/arm/rust" || exit 1
    chmod +x "$ROOT/tools/rustc/rustc_kernel_warnings.sh" || exit 1
    CARGO_TARGET_DIR="$work/target" MANTOS_TEST_OUTPUT_DIR="$work/test-output" \
        env -u RUSTFLAGS -u CARGO_ENCODED_RUSTFLAGS -u RUSTC_WRAPPER \
        RUSTC_WORKSPACE_WRAPPER="$ROOT/tools/rustc/rustc_kernel_warnings.sh" \
        cargo +nightly-2026-12-01 test --locked --no-fail-fast
)

run_unit() {
    run_item unit/kernel/shared rust_host_tests kernel/shared
    run_item unit/kernel/x64 rust_host_tests kernel/x64
    run_item unit/kernel/warning-wrapper python3 -m unittest tools.rustc.rustc_kernel_warnings_test
    run_item unit/drivers/e1000 rust_host_tests drivers/e1000
    run_item unit/drivers/qca9377 rust_host_tests drivers/qca9377
    run_item unit/drivers/rtl8168 rust_host_tests drivers/rtl8168
    run_item unit/drivers/rtl8188cus rust_host_tests drivers/rtl8188cus
    run_item unit/drivers/smsc95xx rust_host_tests drivers/smsc95xx
    run_item unit/pc-boot python3 tools/qemu/pc_boot_test.py
    run_item unit/boot-size python3 -m unittest tools/checks/pc/check_boot_sizes_test.py

    # Include every program crate that currently declares Rust tests.
    local manifest directory name
    for manifest in programs/*/Cargo.toml; do
        [ -f "$manifest" ] || continue
        directory=${manifest%/Cargo.toml}
        name=${directory#programs/}
        if grep -R -q -E '#\[(test|cfg\(test\))\]' \
            "$directory/src" "$directory/tests" 2>/dev/null; then
            run_item "unit/programs/$name" rust_host_tests "$directory"
        fi
    done
    run_item unit/programs/sdk/python \
        python3 -m unittest discover -s programs/sdk/tests -p 'test_*.py'
    run_item unit/kernel/arm/rust-host arm_host_tests
    run_item unit/tools/trials/tablet/push \
        python3 -m unittest discover -s tools/trials/tablet -p 'push_test.py'
}

run_pc_build() {
    run_item pc-build/kernel64_image make kernel64_image
    local target
    for target in $(python3 -c 'import json; print(" ".join(x["target"] for x in json.load(open("tools/pc_disk_manifest.json"))["programs"]))'); do
        run_item "pc-build/$target" make "$target"
    done
}

arm_fetch_build() {
    # Build only the optional std binary, without configuring the Wi-Fi trial image.
    python3 -c '
import os
import runpy
from pathlib import Path

build = runpy.run_path("tools/build/arm_build.py")
directory = Path(os.environ.get("CARGO_TARGET_DIR", "target")) / "kernel"
build["build_fetch"](directory)
'
}

run_pi_build() {
    run_item pi-build/fetch arm_fetch_build
    run_item pi-build/system python3 tools/build/arm_build.py --system
    run_item pi-build/selftest python3 tools/build/arm_build.py --selftest
    # The tablet shares the code of the ARM kernel.
    run_item pi-build/tablet python3 tools/build/tablet_build.py --system
    run_item pi-build/tablet-wifi-from-card \
        python3 tools/build/tablet_build.py --system --wifi-from-card --out target/tab-card
}

run_docs() {
    run_item docs/disk-manifest python3 tools/misc/make_disk.py --check-manifest
    run_item docs/syscall-abi python3 tools/checks/pc/check_syscall_abi.py
    run_item docs/python-tools env PYTHONPATH="tools${PYTHONPATH:+:$PYTHONPATH}" \
        python3 -m unittest \
        tools.check_results_test tools.misc.conformance_test tools.misc.make_disk_test tools.misc.mlgr_decode_test tools.misc.mlgr_log_prepare_test \
        tools.qemu.control_panel_qemu_test_test \
        tools.misc.mlgr_slot_decode_test tools.pi.pi_boot_trace_test tools.pi.pi_diagnostics_test \
        tools.pi.pi_launch_test tools.pi.pi_preflight_test tools.pi.pi_trial_test \
        tools.pi.pi_wire_test_test tools.pi.pi_native_log_test tools.qemu.qemu_network_probe_test tools.qemu.qemu_regression_test \
        tools.select_tests_test tools.pi.pi_stick_test
    # tools/build.py hides the folder tools/build from imports by name.
    run_item docs/build-tools python3 -m unittest discover -s tools -p 'build_test.py'
    run_item docs/firmware-tools python3 -m unittest discover -s tools/build -p '*_test.py'
    run_item docs/validate python3 '#documentation/validate_docs.py'
    run_item docs/viewer-tests python3 '#documentation/viewer/docs_service_test.py'
}

for part in "${PARTS[@]}"; do
    "run_${part//-/_}"
done

if [ "$FAILED" -ne 0 ]; then
    exit 1
fi

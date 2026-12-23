#!/bin/bash
# usage: board_build.sh WORKTREE [--address dhcp] [--shell] [--usb-diagnosis]
# --shell shows a shell for a USB keyboard on the display, instead of the status.
# --usb-diagnosis also builds an image that shows USB diagnostics if Ethernet fails.
# Builds the image of MantOS for the board and tests it in the emulator. The image and
# the result go to target/board of the worktree. board_run.ps1 only takes checked images.
source "$(dirname "$0")/../mantos-checks/env.sh"
tree=$(realpath "$1") || exit 1
shift
out=$tree/target/board
mkdir -p "$out"
rm -f "$out"/*
export CARGO_TARGET_DIR=$W/board/$(basename "$tree")
# The device tree of the real board is optional; it contains its serial number.
board_tree=()
[ -f "$W/pi-live.dtb" ] && board_tree=(--dtb "$W/pi-live.dtb")
cd "$tree" || exit 1
python3 kernel/arm/check_system.py "${board_tree[@]}" "$@" > "$out/check.txt" 2> "$out/errors.txt"
result=$?
cat "$out/check.txt"
[ $result = 0 ] || tail -30 "$out/errors.txt"
cp "$CARGO_TARGET_DIR/kernel/armv6-none-eabi/mantos-system.bin" "$out/" && exit $result

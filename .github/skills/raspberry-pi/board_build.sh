#!/bin/bash
# usage: board_build.sh WORKTREE [--address dhcp] [--shell] [--usb-diagnosis] [--test-modules] [--sd-speed] [--seconds N]
# --shell shows a shell for a USB keyboard on the display, instead of the status.
# --usb-diagnosis shows what USB does on the display if the network does not start.
# --test-modules adds the test module; board_check.py then makes it crash and replaces it.
# --sd-speed measures at boot how fast the card is read; board_check.py --sd-speed shows it.
# --seconds is the time limit of the run, 60 if it is missing.
# Builds the image of MantOS for the board and tests it in the emulator. The image and
# the result go to target/board of the worktree. board_run.ps1 only takes checked images.
source "$(dirname "$0")/../mantos-checks/env.sh"
tree=$(realpath "$1") || exit 1
shift
out=$tree/target/board
mkdir -p "$out"
rm -rf "$out"/*
# The owner can choose the password with MANTOS_PASSWORD=... in the .env file of the main
# folder. Otherwise each image gets a random one, which board_check.py reads.
settings=$(dirname "$tree")/MantOS/.env
if [ -z "$MANTOS_PASSWORD" ] && [ -f "$settings" ]; then
  MANTOS_PASSWORD=$(tr -d '\r' < "$settings" | sed -n 's/^MANTOS_PASSWORD=//p' | head -1)
fi
[ -n "$MANTOS_PASSWORD" ] || MANTOS_PASSWORD=$(python3 -c 'import secrets; print(secrets.token_hex(16))')
export MANTOS_PASSWORD
printf '%s' "$MANTOS_PASSWORD" > "$out/password.txt"
export CARGO_TARGET_DIR=$W/board/$(basename "$tree")
# The device tree of the real board is optional; it contains its serial number.
board_tree=()
[ -f "$W/pi-live.dtb" ] && board_tree=(--dtb "$W/pi-live.dtb")
cd "$tree" || exit 1
python3 tools/checks/arm/check_system.py "${board_tree[@]}" "$@" > "$out/check.txt" 2> "$out/errors.txt"
result=$?
cat "$out/check.txt"
[ $result = 0 ] || tail -30 "$out/errors.txt"
# A program of several MiB, which board_check.py sends to the board.
cp "$CARGO_TARGET_DIR/program-build/armv6-none-eabi/release/largetest" "$out/"
# The programs of the image, which belong in MantOS/programs of partition p3.
folder=$(sed -n 's/^ *folder: "\(.*\)",$/\1/p' "$CARGO_TARGET_DIR/kernel/programs/program_set.rs")
mkdir -p "$out/card/$folder" && cp "$CARGO_TARGET_DIR/kernel/card/$folder"/* "$out/card/$folder/"
cp "$CARGO_TARGET_DIR/kernel/armv6-none-eabi/mantos-system.bin" "$out/" && exit $result

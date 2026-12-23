#!/bin/bash
# usage: board_build.sh WORKTREE [--address dhcp]
# Builds the image of MantOS for the board and tests it in the emulator. The image and
# the result go to target/board of the worktree. board_run.ps1 only takes checked images.
source "$(dirname "$0")/../mantos-checks/env.sh"
tree=$(realpath "$1") || exit 1
shift
out=$tree/target/board
mkdir -p "$out"
rm -f "$out"/*
if [ -z "${MANTOS_PASSWORD+x}" ]; then
  MANTOS_PASSWORD=$(python3 -c 'import secrets; print(secrets.token_hex(16))') || exit 1
fi
export MANTOS_PASSWORD
printf '%s' "$MANTOS_PASSWORD" > "$out/password.txt"
chmod 600 "$out/password.txt"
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

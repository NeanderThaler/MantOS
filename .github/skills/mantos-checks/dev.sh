#!/bin/bash
# usage: dev.sh WORKTREE COMMAND [ARGUMENT...]
# Runs a command in a copy of the worktree on the disk of WSL. Building in /mnt/c is many
# times slower, and several builds there at once have frozen WSL.
#   dev.sh /mnt/c/Projects/MantOS-NAME bash -c 'cd kernel/shared && cargo test'
source "$(dirname "$0")/env.sh"
unset CARGO_TARGET_DIR
tree=$(realpath "$1") || exit 1
shift
[ -f "$tree/Makefile" ] || { echo "no MantOS worktree: $tree"; exit 1; }
C=$W/dev/$(basename "$tree")
mkdir -p "$C"
rsync -a --delete --exclude .git --exclude target/ --exclude /build/ --exclude /builds/ --exclude kernel/arm/build/ \
  --exclude entry.o --exclude '*.bin' --exclude '*.elf' --exclude '*.img' "$tree/" "$C/" || exit 1
cd "$C" || exit 1
exec "$@"

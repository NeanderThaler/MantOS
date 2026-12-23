#!/bin/bash
# usage: check.sh WORKTREE [quick|pc|full]
# Tests a copy of a worktree, so that work can go on in it once "copied" is shown.
#   quick  tests of the shared code and the PC kernel, builds of all kernels (2 min)
#   pc     also the Pi's host tests, all programs, and the PC in QEMU (8 min)
#   full   also every emulated check of the Pi (20 min)
source "$(dirname "$0")/env.sh"
unset CARGO_TARGET_DIR
tree=$(realpath "$1") || exit 1
mode=${2:-quick}
[ -f "$tree/Makefile" ] || { echo "no MantOS worktree: $tree"; exit 1; }
C=$W/checks/$(basename "$tree")
mkdir -p "$C"
# Two checks of the same worktree would disturb each other.
exec 9> "$C.lock"
flock -n 9 || { echo "a check of this worktree is still running"; exit 1; }
rsync -a --delete --exclude .git --exclude target/ --exclude build/ \
  --exclude entry.o --exclude '*.bin' --exclude '*.elf' --exclude '*.img' "$tree/" "$C/" || exit 1
echo "copied $(basename "$tree")"
cd "$C" || exit 1
fail=0
host=x86_64-unknown-linux-gnu
run() {
  name=$1; shift
  if "$@" > "$C.log" 2>&1; then
    echo "ok    $name $(awk '/test result/ {p += $4} END {if (p) print p " passed"}' "$C.log")" \
      "$(grep 'scenarios passed' "$C.log")"
  else
    echo "FAIL  $name"
    grep -E -A9 '^error|panicked|FAILED|Error:' "$C.log" | head -40
    tail -5 "$C.log"
    cp "$C.log" "$C.failed.log"
    fail=1
  fi
}
tests() { run "tests $1" bash -c "cd $1 && cargo test --target $host --no-fail-fast"; }
finish() { [ $fail = 0 ] && echo "ALL OK" || echo "SOME CHECKS FAILED (log: $C.failed.log)"; exit $fail; }

tests kernel/shared
tests kernel/x64
run "PC kernel" make kernel64_image
# The script that GitHub runs; its other parts repeat what is checked here.
run "documentation and system calls" bash tools/run_tests.sh docs
for image in --system --selftest --hid; do
  run "Pi kernel $image" env CARGO_TARGET_DIR="$C/target/arm" python3 kernel/arm/rust/build.py $image
done
[ "$mode" = quick ] && finish

# Too many large checks at once overload the PC, and the emulators miss their time limits.
take_place() {
  for lock in /tmp/mantos-heavy-2.lock /tmp/mantos-heavy.lock; do
    exec 8> $lock && flock -n 8 && return
  done
  return 1
}
take_place || { echo "waiting for another check"; until take_place; do sleep 5; done; }

run "Pi host tests" bash .github/skills/mantos-checks/pi_host_tests.sh "$C"
programs=
for folder in programs/*/; do
  name=$(basename "$folder")
  grep -q "^${name}_image:" Makefile && programs="$programs $name"
  grep -rqs '#\[test\]' "$folder/src" && tests "programs/$name"
done
run "all programs" make $(printf '%s_image ' $programs)

# The regression test needs a disk image that already has a partition and the basic files.
disk=$C/target/disk.img
base=${MANTOS_DISK:-$(dirname "$tree")/MantOS/mantoshdd.img}
mkdir -p "$C/target"
# Reading it from the Windows disk takes long, so a copy stays in WSL.
flock "$W/base-disk.lock" cp -u "$base" "$W/base-disk.img" && cp "$W/base-disk.img" "$disk" || { echo "FAIL  no disk image; set MANTOS_DISK"; fail=1; finish; }
run "pre-kernel" make bootkernel
mcopy -o -i "$disk@@1048576" kernel.sys ::/KERNEL.SYS || fail=1
for name in $programs; do
  file=$(find "programs/$name/target/x86_64-unknown-none/release" -maxdepth 1 -type f -size +1k ! -name '*.d' | head -1)
  mcopy -o -i "$disk@@1048576" "$file" "::/bin/${name/calculator/calc}" || fail=1
done
mmd -D s -i "$disk@@1048576" ::/wallpapers > /dev/null 2>&1
mcopy -o -i "$disk@@1048576" programs/desktop/wallpapers/*.bmp ::/wallpapers/ || fail=1
run "start of the PC, host" python3 tools/pc_boot_test.py
run "start of the PC in QEMU" python3 tools/pc_boot_qemu_test.py --disk "$disk" --kernel kernel/x64/kernel64.bin
run "PC in QEMU" python3 tools/qemu_regression.py --disk "$disk" --kernel kernel/x64/kernel64.bin
run "HTTP in QEMU" python3 tools/fetch_qemu_test.py --disk "$disk" --kernel kernel/x64/kernel64.bin --program programs/fetch/target/x86_64-unknown-none/release/fetch --mcopy mcopy
[ "$mode" = pc ] && finish

for check in arm-check arm-selftest-check arm-system-check arm-display-check arm-ethernet-check \
  arm-native-log-check arm-ethernet-log-check; do
  run "$check" make $check
done
finish
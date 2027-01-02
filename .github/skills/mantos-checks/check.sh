#!/bin/bash
# usage: check.sh WORKTREE [auto|quick|pc|full|pc-boot|pc-regression|pc-http|pi-display|pi-system|pi-storage|pi-network]
# Tests a copy of a worktree, so that work can go on in it once "copied" is shown.
#   auto   only what the changes since origin/master need (tools/select_tests.py)
#   quick  tests of the shared code and the PC kernel, builds of all kernels (2 min)
#   pc     also the Pi's host tests, all programs, and the PC in QEMU (8 min)
#   full   also every emulated check of the Pi (20 min)
# The CI modes run only their named PC or Pi emulation checks.
source "$(dirname "$0")/env.sh"
skill=$(realpath "$(dirname "$0")")
unset CARGO_TARGET_DIR
tree=$(realpath "$1") || exit 1
mode=${2:-quick}
[ -f "$tree/Makefile" ] || { echo "no MantOS worktree: $tree"; exit 1; }
[ -f "$tree/programs/sdk/Cargo.toml" ] || { echo "programs missing: run 'git submodule update --init' in $tree"; exit 1; }
C=$W/checks/$(basename "$tree")
mkdir -p "$C"
# Two checks of the same worktree would disturb each other.
exec 9> "$C.lock"
flock -n 9 || { echo "a check of this worktree is still running"; exit 1; }
rsync -a --delete --exclude .git --exclude target/ --exclude /build/ --exclude /builds/ --exclude kernel/arm/build/ \
  --exclude entry.o --exclude '*.bin' --exclude '*.elf' --exclude '*.img' "$tree/" "$C/" || exit 1
echo "copied $(basename "$tree")"
cd "$C" || exit 1
host=x86_64-unknown-linux-gnu
disk_targets=$(python3 -c 'import json; print(" ".join(x["target"] for x in json.load(open("tools/pc_disk_manifest.json"))["programs"]))')
source "$skill/results.sh"
tests() {
  local directory=$1
  case "$directory" in
    kernel/shared|kernel/x64)
      chmod +x "$C/tools/rustc/rustc_kernel_warnings.sh"
      run "tests $directory" env -u RUSTFLAGS -u CARGO_ENCODED_RUSTFLAGS -u RUSTC_WRAPPER \
        RUSTC_WORKSPACE_WRAPPER="$C/tools/rustc/rustc_kernel_warnings.sh" \
        bash -c "cd $directory && cargo test --target $host --no-fail-fast"
      ;;
    *)
      run "tests $directory" bash -c "cd $directory && cargo test --target $host --no-fail-fast"
      ;;
  esac
}

host_checks() {
  case "$mode" in pi-*) return ;; esac
  tests kernel/shared
  tests kernel/x64
  tests drivers/e1000
  tests drivers/qca9377
  tests drivers/rtl8168
  tests drivers/rtl8188cus
  tests drivers/smsc95xx
  run "PC kernel" make kernel64_image
  case "$mode" in pc-boot|pc-regression|pc-http) return ;; esac
  run "documentation and system calls" bash tools/run_tests.sh docs
  for image in --system --selftest --desktop; do
    run "Pi kernel $image" env CARGO_TARGET_DIR="$C/target/arm" python3 tools/build/arm_build.py $image
  done
  run "tablet kernel" python3 tools/build/tablet_build.py --system
  run "tablet kernel, Wi-Fi from card" python3 tools/build/tablet_build.py --system --wifi-from-card --out target/tab-card
}

program_checks() {
  case "$mode" in
    pc-boot|pc-regression|pc-http)
      run "all programs" make $disk_targets
      return ;;
  esac
  run "Pi host tests" bash .github/skills/mantos-checks/pi_host_tests.sh "$C"
  for folder in programs/*/; do
    name=$(basename "$folder")
    grep -rqs '#\[test\]' "$folder/src" && tests "programs/$name"
  done
  run "addresses of large programs" python3 -m unittest discover -s programs/sdk/tests -p 'test_*.py'
  run "all programs" make $disk_targets
}

prepare_disk() {
  disk=$C/target/disk.img
  base=${MANTOS_DISK:-$(dirname "$tree")/MantOS/mantoshdd.img}
  mkdir -p "$C/target"
  run "pre-kernel" make bootkernel
  if [ -n "${MANTOS_DISK:-}" ] || [ -f "$base" ]; then
    # Reading it from the Windows disk takes long, so a copy stays in WSL.
    flock "$W/base-disk.lock" cp -u "$base" "$W/base-disk.img" && cp "$W/base-disk.img" "$disk" || { echo "FAIL  no disk image; set MANTOS_DISK"; fail=1; finish; }
    run "update PC disk" python3 tools/misc/make_disk.py --update --output "$disk" --kernel kernel/x64/kernel64.bin --version ci
  else
    rm -f "$disk"
    run "make PC disk" python3 tools/misc/make_disk.py --output "$disk" --kernel kernel/x64/kernel64.bin --version ci
  fi
}

pc_host_check() {
  run "start of the PC, host" python3 tools/qemu/pc_boot_test.py
}

pc_qemu_boot_check() {
  emulated traceback "$artifacts/pc-boot" "start of the PC in QEMU" python3 tools/qemu/pc_boot_qemu_test.py \
    --disk "$disk" --kernel kernel/x64/kernel64.bin --artifacts "$artifacts/pc-boot"
  emulated traceback "$artifacts/pc-sata" "explicit SATA mounts in QEMU" python3 tools/qemu/pc_sata_qemu_test.py \
    --disk "$disk"
}

pc_regression_check() {
  emulated regression "$artifacts/pc-regression" "PC in QEMU" python3 tools/qemu/qemu_regression.py \
    --disk "$disk" --kernel kernel/x64/kernel64.bin --artifacts "$artifacts/pc-regression"
}

pc_http_check() {
  emulated traceback "$artifacts/pc-http" "HTTP in QEMU" python3 tools/qemu/fetch_qemu_test.py \
    --disk "$disk" --kernel kernel/x64/kernel64.bin \
    --program programs/fetch/target/x86_64-unknown-none/release/fetch \
    --mcopy mcopy --artifacts "$artifacts/pc-http"
  emulated traceback "$artifacts/pc-http-reverseproxy" "TLS reverse proxy in QEMU" python3 tools/qemu/reverseproxy_qemu.py \
    --disk "$disk" --kernel kernel/x64/kernel64.bin --mcopy mcopy
}

pc_checks() {
  case "$mode" in
    pc-boot)
      pc_host_check
      pc_qemu_boot_check
      ;;
    pc-regression)
      pc_regression_check
      ;;
    pc-http)
      pc_http_check
      ;;
    *)
      pc_host_check
      pc_qemu_boot_check
      pc_regression_check
      pc_http_check
      ;;
  esac
}

PI_DISPLAY_CHECKS="arm-display-check arm-selftest-check"
PI_SYSTEM_CHECKS="arm-system-check"
PI_STORAGE_CHECKS="arm-native-log-check arm-ethernet-log-check"
PI_NETWORK_CHECKS="arm-check arm-ethernet-check"
ALL_PI_CHECKS="$PI_DISPLAY_CHECKS $PI_SYSTEM_CHECKS $PI_STORAGE_CHECKS $PI_NETWORK_CHECKS"

run_pi_checks() {
  for check in "$@"; do
    # The others run on a model of the processor, which has no time limits.
    case "$check" in
      arm-system-check)
        emulated scenarios "$artifacts/pi-system" "$check" make "$check" PICTURES="$artifacts/pi-system" ;;
      arm-selftest-check|arm-native-log-check|arm-ethernet-log-check)
        emulated scenarios "$artifacts/$check" "$check" make "$check" ;;
      *)
        run "$check" make "$check" ;;
    esac
  done
}

case "$mode" in
  auto|quick|pc|full|pc-boot|pc-regression|pc-http) ;;
  pi-display) checks="$PI_DISPLAY_CHECKS" ;;
  pi-system) checks="$PI_SYSTEM_CHECKS" ;;
  pi-storage) checks="$PI_STORAGE_CHECKS" ;;
  pi-network) checks="$PI_NETWORK_CHECKS" ;;
  *) echo "unknown mode: $mode"; exit 2 ;;
esac

[ "$mode" = auto ] || host_checks
[ "$mode" = quick ] && finish

artifacts=$W/artifacts/$(basename "$tree")

# The files changed since the worktree left origin/master, committed or not. A
# worktree made on Windows names its repository by a Windows path, which only
# git.exe can follow.
changed_files() (
  cd "$tree" || exit 1
  git=git
  git rev-parse -q --verify HEAD > /dev/null 2>&1 || git=git.exe
  base=$($git merge-base HEAD origin/master | tr -d '\r')
  [ -n "$base" ] || exit 1
  { $git diff --name-only --no-renames "$base" && $git ls-files --others --exclude-standard; } | tr -d '\r'
)

want() { case " $groups " in *" $1 "*) ;; *) return 1 ;; esac; }

auto_checks() {
  files=$(changed_files) || { echo "FAIL  cannot tell what changed"; fail=1; return; }
  groups=$(printf '%s\n' "$files" | python3 tools/select_tests.py --stdin) || { fail=1; return; }
  echo "selected: $groups"
  want docs && run "documentation and system calls" bash tools/run_tests.sh docs
  if want pc-build; then
    run "PC kernel" make kernel64_image
  fi
  if want pi-build; then
    for image in --system --selftest --desktop; do
      run "Pi kernel $image" env CARGO_TARGET_DIR="$C/target/arm" python3 tools/build/arm_build.py $image
    done
    run "tablet kernel" python3 tools/build/tablet_build.py --system
    run "tablet kernel, Wi-Fi from card" python3 tools/build/tablet_build.py --system --wifi-from-card --out target/tab-card
  fi
  # Documentation and the Pi's images alone are no heavy run.
  case " $groups " in *" unit "*|*" pc-"*|*" pi-display "*|*" pi-system "*|*" pi-storage "*|*" pi-network "*) take_place ;; esac
  if want unit; then
    tests kernel/shared
    tests kernel/x64
    tests drivers/e1000
    tests drivers/qca9377
    tests drivers/rtl8168
    tests drivers/rtl8188cus
    tests drivers/smsc95xx
    pc_host_check
    program_checks
  elif want pc-build; then
    run "all programs" make $disk_targets
  fi
  if want pc-boot || want pc-regression || want pc-http; then
    prepare_disk
    [ -f "$disk" ] || return
    want pc-boot && pc_qemu_boot_check
    want pc-regression && pc_regression_check
    want pc-http && pc_http_check
  fi
  want pi-display && run_pi_checks $PI_DISPLAY_CHECKS
  want pi-system && run_pi_checks $PI_SYSTEM_CHECKS
  want pi-storage && run_pi_checks $PI_STORAGE_CHECKS
  want pi-network && run_pi_checks $PI_NETWORK_CHECKS
}

if [ "$mode" = auto ]; then
  auto_checks
  finish
fi
take_place

case "$mode" in
  pi-*) run_pi_checks $checks; finish ;;
esac

program_checks
prepare_disk
[ -f "$disk" ] || finish
pc_checks
[ "$mode" = pc ] && finish
[ "$mode" = full ] || finish

run_pi_checks $ALL_PI_CHECKS
finish
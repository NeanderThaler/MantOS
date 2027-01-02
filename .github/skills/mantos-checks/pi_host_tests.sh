#!/bin/bash
# usage: pi_host_tests.sh FOLDER   Runs the tests of the Pi's kernel on the PC.
# The firmware images cannot be built for the PC, so this uses a copy without them.
set -e
cd "$1"
copy=$PWD/target/armhost
rm -rf "$copy"
mkdir -p "$copy/kernel/arm/rust"
mkdir -p "$copy/drivers/rtl8188cus"
cp -r drivers/rtl8188cus/{src,Cargo.toml} "$copy/drivers/rtl8188cus/"
mkdir -p "$copy/drivers/smsc95xx"
cp -r drivers/smsc95xx/{src,Cargo.toml} "$copy/drivers/smsc95xx/"
rsync -a --exclude target/ kernel/shared "$copy/kernel/"
rsync -a --exclude target/ abi "$copy/"
cp -r tools "$copy/"
cp -r kernel/arm/rust/{src,tests,Cargo.lock,build.rs} "$copy/kernel/arm/rust/"
python3 - "$copy" <<'EOF'
import re, sys
text = open("kernel/arm/rust/Cargo.toml").read().replace("\r\n", "\n")
text = re.sub(r"\[\[bin\]\]\n(?:[^\n\[]+\n)+\n", "", text)
text = text.replace("publish = false", "publish = false\nautobins = false")
open(sys.argv[1] + "/kernel/arm/rust/Cargo.toml", "w").write(text)
EOF
cd "$copy/kernel/arm/rust"
nightly=$(rustup toolchain list | grep -o '^nightly-[0-9-]*[0-9]' | tail -1)
chmod +x "$copy/tools/rustc/rustc_kernel_warnings.sh"
env -u RUSTFLAGS -u CARGO_ENCODED_RUSTFLAGS -u RUSTC_WRAPPER \
    RUSTC_WORKSPACE_WRAPPER="$copy/tools/rustc/rustc_kernel_warnings.sh" \
    CARGO_TARGET_DIR=$copy/../armhost-target cargo "+$nightly" test --offline --no-fail-fast -- --skip preallocated
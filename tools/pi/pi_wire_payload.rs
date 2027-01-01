//! Standalone ARM Linux-assisted wire fixture; never evidence of native MantOS boot.
//!
//! Repeatable build (set MANTOS_RELEASE_BUILD to the firmware release `build` directory):
//! ```sh
//! CORE=$(find "$MANTOS_RELEASE_BUILD/core" -name 'libcore-*.rmeta' -print -quit)
//! BUILTINS=$(find "$MANTOS_RELEASE_BUILD/compiler_builtins" -name 'libcompiler_builtins-*.rmeta' -print -quit)
//! MANTOS=$(find "$MANTOS_RELEASE_BUILD/mantos-core" -name 'libmantos_core-*.rmeta' -print -quit)
//! OUT_DIR="$HOME/.cache/mantos-pi-wire"
//! mkdir -p "$OUT_DIR"
//! export MANTOS_WIRE_RUN=1  # nonzero decimal u32
//! rustc +nightly-2026-12-01 --edition=2021 --target armv6-none-eabi \
//!   -Ctarget-cpu=arm1176jzf-s -Cpanic=abort -Copt-level=1 --emit=obj \
//!   --extern core="$CORE" --extern compiler_builtins="$BUILTINS" \
//!   --extern mantos_core="$MANTOS" \
//!   -L dependency="${CORE%/*}" -L dependency="${BUILTINS%/*}" -L dependency="${MANTOS%/*}" \
//!   -o "$OUT_DIR/pi_wire_payload.o" tools/pi/pi_wire_payload.rs
//! LLD="$(rustc +nightly-2026-12-01 --print sysroot)/lib/rustlib/x86_64-unknown-linux-gnu/bin/rust-lld"
//! "$LLD" -flavor gnu -e _start -o "$OUT_DIR/pi_wire_payload.elf" -Ttext=0x10000 \
//!   --gc-sections --no-relax "$OUT_DIR/pi_wire_payload.o" \
//!   "${CORE%.rmeta}.rlib" "${BUILTINS%.rmeta}.rlib" "${MANTOS%.rmeta}.rlib"
//! readelf -h -l "$OUT_DIR/pi_wire_payload.elf"  # ARM EABI5; LOAD >= 0x10000
//! ```
//!
//! Run only on an ARM Linux host as an unprivileged user. A separate Python UDP
//! process consumes the six big-endian-length-prefixed MANT payloads on stdout.
//! The payload performs only Linux EABI write(1, ...) and exit(0); it never opens
//! sockets, reads, accesses MMIO, or claims native-boot success.
#![no_std]
#![no_main]

use mantos_core::net::diagnostics::{self, Labels};

const RUN_ID: u32 = match parse_run_id(env!("MANTOS_WIRE_RUN").as_bytes()) {
    Ok(run_id) if run_id != 0 => run_id,
    _ => panic!("MANTOS_WIRE_RUN must be a nonzero decimal u32"),
};
const ELAPSED_MS: [u32; 6] = [0, 1, 301, 601, 901, 1201];

const fn parse_run_id(text: &[u8]) -> Result<u32, ()> {
    if text.is_empty() {
        return Err(());
    }
    let mut value = 0u32;
    let mut index = 0;
    while index < text.len() {
        let digit = text[index];
        if !digit.is_ascii_digit() {
            return Err(());
        }
        value = match value.checked_mul(10) {
            Some(product) => product,
            None => return Err(()),
        };
        value = match value.checked_add((digit - b'0') as u32) {
            Some(sum) => sum,
            None => return Err(()),
        };
        index += 1;
    }
    Ok(value)
}

#[inline]
fn syscall3(number: usize, arg1: usize, arg2: usize, arg3: usize) -> isize {
    let result: isize;
    unsafe {
        core::arch::asm!(
            "svc 0",
            inlateout("r0") arg1 => result,
            in("r1") arg2,
            in("r2") arg3,
            in("r7") number,
            options(nostack)
        );
    }
    result
}

fn write_stdout(bytes: &[u8]) -> bool {
    let mut written = 0;
    while written < bytes.len() {
        let result = syscall3(
            4, // __NR_write
            1, // stdout
            bytes.as_ptr() as usize + written,
            bytes.len() - written,
        );
        if result <= 0 {
            return false;
        }
        written += result as usize;
    }
    true
}

fn exit(status: u32) -> ! {
    unsafe {
        core::arch::asm!(
            "svc 0",
            in("r0") status as usize,
            in("r7") 1usize, // __NR_exit
            options(noreturn)
        )
    }
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    exit(1)
}

#[no_mangle]
pub extern "C" fn _start() -> ! {
    let labels = Labels {
        boot: "MantOS ARMv6 Linux-assisted wire test",
        link_up: "Linux eth0 transport",
        alive: "wire test alive",
    };
    let mut stream = [0u8; 2 + diagnostics::MAX_PACKET_LEN];
    for sequence in 0..ELAPSED_MS.len() as u32 {
        let event = match diagnostics::trial_event(sequence, labels) {
            Some(event) => event,
            None => exit(1),
        };
        let mut payload = [0u8; diagnostics::MAX_PACKET_LEN];
        let payload_len = match diagnostics::encode(
            &mut payload,
            RUN_ID,
            sequence,
            ELAPSED_MS[sequence as usize],
            event.kind,
            event.text,
        ) {
            Some(length) => length,
            None => exit(1),
        };
        stream[..2].copy_from_slice(&(payload_len as u16).to_be_bytes());
        stream[2..2 + payload_len].copy_from_slice(&payload[..payload_len]);
        if !write_stdout(&stream[..2 + payload_len]) {
            exit(1);
        }
    }
    exit(0)
}

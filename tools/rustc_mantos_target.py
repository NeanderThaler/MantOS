#!/usr/bin/env python3
"""Register the MantOS host as a built-in target in the pinned rustc source."""

from pathlib import Path
import sys


TARGET = "x86_64-unknown-mantos"


def replace_once(text, before, after, path):
    newline = "\r\n" if "\r\n" in text else "\n"
    before = before.replace("\n", newline)
    after = after.replace("\n", newline)
    if text.count(before) != 1:
        raise RuntimeError(f"expected one pinned source fragment in {path}")
    return text.replace(before, after, 1)


def target_source():
    return '''// MantOS PC with the soft-float x86-64 ABI.

use crate::spec::{
    Arch, Cc, CodeModel, LinkerFlavor, Lld, PanicStrategy, RelocModel, RustcAbi, Target,
    TargetMetadata, TargetOptions,
};

pub(crate) fn target() -> Target {
    Target {
        llvm_target: "x86_64-unknown-mantos".into(),
        metadata: TargetMetadata {
            description: Some("MantOS".into()),
            tier: Some(3),
            host_tools: Some(true),
            std: Some(true),
        },
        pointer_width: 64,
        data_layout:
            "e-m:e-p270:32:32-p271:32:32-p272:64:64-i64:64-i128:128-f80:128-n8:16:32:64-S128".into(),
        arch: Arch::X86_64,
        options: TargetOptions {
            os: crate::spec::Os::Mantos,
            cpu: "x86-64".into(),
            max_atomic_width: Some(64),
            position_independent_executables: true,
            static_position_independent_executables: true,
            linker_flavor: LinkerFlavor::Gnu(Cc::No, Lld::Yes),
            linker: Some("rust-lld".into()),
            rustc_abi: Some(RustcAbi::Softfloat),
            features:
                "-mmx,-sse,-sse2,-sse3,-ssse3,-sse4.1,-sse4.2,-avx,-avx2,+soft-float".into(),
            disable_redzone: true,
            panic_strategy: PanicStrategy::Unwind,
            relocation_model: RelocModel::Static,
            code_model: Some(CodeModel::Kernel),
            ..Default::default()
        },
    }
}
'''


def apply(root):
    spec = root / "compiler/rustc_target/src/spec/mod.rs"
    text = spec.read_text()
    text = replace_once(
        text,
        '        Managarm = "managarm",\n        Motor = "motor",',
        '        Managarm = "managarm",\n        Mantos = "mantos",\n        Motor = "motor",',
        spec,
    )
    text = replace_once(
        text,
        '    ("x86_64-unknown-none", x86_64_unknown_none),',
        f'    ("{TARGET}", x86_64_unknown_mantos),\n'
        '    ("x86_64-unknown-none", x86_64_unknown_none),',
        spec,
    )
    spec.write_text(text)

    consistency = root / "compiler/rustc_target/src/spec/consistency.rs"
    text = consistency.read_text()
    text = replace_once(
        text,
        '''            if self.position_independent_executables {
                check_eq!(
                    self.relocation_model,
                    RelocModel::Pic,
                    "targets that support position-independent executables must use the `pic` relocation model"
                );
            }''',
        '''            // MantOS uses static PIE with the soft-float x86-64 ABI.
            if self.position_independent_executables && self.os != Os::Mantos {
                check_eq!(
                    self.relocation_model,
                    RelocModel::Pic,
                    "targets that support position-independent executables must use the `pic` relocation model"
                );
            }''',
        consistency,
    )
    consistency.write_text(text)

    target = root / "compiler/rustc_target/src/spec/targets/x86_64_unknown_mantos.rs"
    target.parent.mkdir(parents=True, exist_ok=True)
    target.write_text(target_source())
    return [
        spec.relative_to(root),
        consistency.relative_to(root),
        target.relative_to(root),
    ]


def main(argv):
    if len(argv) != 2:
        print(f"usage: {argv[0]} RUST_REPO", file=sys.stderr)
        return 2
    root = Path(argv[1])
    if not root.is_dir():
        print(f"rustc_mantos_target.py: not a directory: {root}", file=sys.stderr)
        return 1
    try:
        changed = apply(root)
    except (OSError, UnicodeError, RuntimeError) as error:
        print(f"rustc_mantos_target.py: {error}", file=sys.stderr)
        return 1
    for path in changed:
        print(f"patched {path}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv))

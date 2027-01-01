#!/usr/bin/env python3
"""Apply MantOS-only portability fixes to an extracted Rust compiler tree."""

from pathlib import Path
import sys


SOURCE = Path("compiler/rustc_codegen_cranelift/src")


def replace_once(text, before, after, path):
    newline = "\r\n" if "\r\n" in text else "\n"
    before = before.replace("\n", newline)
    after = after.replace("\n", newline)
    if text.count(before) != 1:
        raise RuntimeError(f"expected one pinned source fragment in {path}")
    return text.replace(before, after, 1)


def apply(root):
    source = root / SOURCE
    changes = {}

    def edit(relative, replacements):
        path = source / relative
        data = path.read_bytes()
        if data.startswith(b"\xef\xbb\xbf"):
            raise RuntimeError(f"unexpected UTF-8 BOM in {path}")
        text = data.decode("utf-8")
        for before, after in replacements:
            text = replace_once(text, before, after, path)
        changes[path] = text.encode("utf-8")

    edit(
        Path("lib.rs"),
        [(
            "    match back::versioned_llvm_target(sess).parse() {",
            "    // Select the x86-64 ELF ISA; MantOS target features supply the SSE2 ABI.\n"
            "    let llvm_target = back::versioned_llvm_target(sess);\n"
            "    let cranelift_target = if llvm_target.as_ref() == \"x86_64-unknown-mantos\" {\n"
            "        \"x86_64-unknown-none-elf\"\n"
            "    } else {\n"
            "        llvm_target.as_ref()\n"
            "    };\n"
            "    match cranelift_target.parse() {",
        )],
    )
    edit(
        Path("debuginfo/line_info.rs"),
        [(
            "// OPTIMIZATION: Avoid UTF-8 validation on UNIX.\n"
            "fn osstr_as_utf8_bytes(path: &OsStr) -> &[u8] {\n"
            "    #[cfg(unix)]\n"
            "    {\n"
            "        use std::os::unix::ffi::OsStrExt;\n"
            "        path.as_bytes()\n"
            "    }\n"
            "    #[cfg(not(unix))]",
            "// OPTIMIZATION: Avoid UTF-8 validation on Unix and MantOS.\n"
            "fn osstr_as_utf8_bytes(path: &OsStr) -> &[u8] {\n"
            "    #[cfg(any(unix, target_os = \"mantos\"))]\n"
            "    {\n"
            "        use std::os::unix::ffi::OsStrExt;\n"
            "        path.as_bytes()\n"
            "    }\n"
            "    #[cfg(not(any(unix, target_os = \"mantos\")))]",
        )],
    )

    for path, data in changes.items():
        path.write_bytes(data)
    return [path.relative_to(root) for path in changes]


def main(argv):
    if len(argv) != 2:
        print(f"usage: {argv[0]} RUST_REPO", file=sys.stderr)
        return 2
    root = Path(argv[1])
    if not root.is_dir():
        print(f"rustc_clif_host.py: not a directory: {root}", file=sys.stderr)
        return 1
    try:
        changed = apply(root)
    except (OSError, UnicodeError, RuntimeError) as error:
        print(f"rustc_clif_host.py: {error}", file=sys.stderr)
        return 1
    for path in changed:
        print(f"patched {path}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv))

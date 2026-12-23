# mrustc: self-hosted Rust-subset compiler

`mrustc` is a small user-mode compiler for MantOS. It runs inside the guest and generates a static x86-64 ELF64 executable using the existing MantOS loader and user ABI. It is a teaching milestone, not a replacement for full `rustc`.

The first supported subset is deliberately small:

- One `fn main()` function.
- One or more `print("...");` statements.
- String escapes `\n`, `\r`, `\t`, `\\`, and `\"`.
- No standard library, variables, control flow, or other Rust syntax yet.

The compiler accepts either no arguments for the default paths or exactly two arguments for input and output:

```text
mrustc
mrustc /compiler/hello.rs /bin/hello
mrustc /compiler/hello.rs /bin/other
```

The defaults remain `/compiler/hello.rs` as source input and `/bin/hello` as generated executable output. The telnet shell passes whitespace-separated executable arguments through the new process-argument syscalls. Quoted filenames are not supported yet.

The repository's [sample source](../../compiler/hello.rs) contains a `print` call with a newline escape. The [Makefile](../../Makefile) builds `mrustc`, installs it as `/bin/mrustc`, and installs the sample source. A fresh image also contains the existing `/bin/hello` output file, which the FAT32 writer can replace.

## Run the self-compilation flow

Start MantOS in QEMU, then use the telnet shell or another MantOS shell to run:

```text
mrustc /compiler/hello.rs /bin/hello
hello
```

Running `mrustc` with no arguments still uses the default paths.

`mrustc` reports compilation and filesystem errors on the MantOS console/serial output. The generated program prints `Hello from mrustc!` through the existing `SYS_WRITE_BYTES` syscall and exits with status zero. The HTTP and telnet services can remain running while this test is performed.

## Implementation and limitations

The parser and ELF generator are in [compiler.rs](../../programs/mrustc/src/compiler.rs). The generator emits one read/execute loadable segment at the existing user-image virtual address, direct x86-64 syscall instructions, and the decoded string data. The compiler reads its own buffers when writing the output file, so read-only data permissions do not block that flow. Host-side unit tests cover parsing, escapes, invalid syntax, output bounds, and ELF segment layout.

This milestone does not compile the MantOS kernel or the full Rust standard library. Those require a larger language implementation, runtime, and syscall environment and remain separate future work.

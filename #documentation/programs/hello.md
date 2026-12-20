# Hello

`hello` is the smallest example of a MantOS user program. It is a `no_std`, `no_main` Rust executable that uses the shared [SDK](sdk.md).

## Behavior

The entry point in [main.rs](../../programs/hello/src/main.rs) calls `app_main()`. A successful run writes `Hello from MantOS!` followed by a newline and returns exit status `0`. A panic writes `panic` and exits with status `1`.

The SDK startup object calls `app_main()` and passes its return value to the exit syscall. The application itself does not need a hosted Rust runtime.

## Build and install

Run `make hello_image` from the repository root. The normal `copystuff` target installs the resulting ELF as `/bin/hello` in `mantoshdd.img`. The Cargo package depends on `mantos-sdk` through the path `../sdk`.

The [SDK validator](sdk.md) can check the resulting static ELF64 image before it is installed. See the [executables and user-program ABI plan](../executables.md) for the memory and syscall contracts.

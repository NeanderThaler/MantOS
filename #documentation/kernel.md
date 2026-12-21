# Kernel

## Entry point and lifetime

The boot stub transfers control to [kernel_entry.asm](../boot/kernelCpp/kernel_entry.asm), which sets the kernel stack to `0x00E00000` and calls the C++ `kernel_main()` function. The function is declared with `extern "C"` so the assembly entry does not need C++ name mangling.

`kernel_main()` performs these high-level operations:

1. Writes the serial diagnostic word `0xDDD0`.
2. Constructs and initializes `MemoryManager`.
3. Allocates a `Kernel` object with `operator new`.
4. Enters the kernel's idle loop after initialization.

The `Kernel` constructor stores itself in the static `Kernel::instance` and calls `init()`. The current initialization ends in an infinite loop rather than returning to the bootloader.

## Initialization sequence

[`Kernel::init()`](../boot/kernelCpp/Kernel.cpp) initializes the major subsystems in this order:

| Step | Subsystem | Action |
| --- | --- | --- |
| 1 | Screen | Registers the `Screen` instance |
| 2 | Serial port | Initializes COM1 |
| 3 | Descriptor table | Stores the screen pointer |
| 4 | GDT | Installs null, kernel, and user descriptors |
| 5 | IDT | Creates exception/IRQ gates, remaps the PIC, and loads the IDT |
| 6 | Interrupt handler | Registers the singleton and executes `sti` |
| 7 | Interrupt policy | Clears the handler ignore flag |
| 8 | Timer | Registers IRQ0 and programs the PIT |
| 9 | Keyboard | Registers the IRQ1 callback |
| 10 | Logo and diagnostics | Prints the logo and reinitializes the serial port |
| 11 | Boot device | Checks the saved BIOS drive and exercises the disk read path |
| 12 | Exceptions | Executes `int 3` and `int 4` as explicit diagnostic instructions |
| 13 | Shell | Creates the shell, connects it to the keyboard, and runs `meminfo` |
| 14 | Idle | Enters `while (true);` |

The interrupt handler starts with `ignoreInterrupts` set to true. The kernel clears that flag after installing the IDT and dispatcher.

## Object model

`Kernel` owns the following member objects:

- `Keyboard`
- `Screen`
- `InterruptHandler`
- `DescriptorTable`
- `SerialPort`
- `Timer`
- `Disk`

Several subsystems also provide static instance accessors so assembly interrupt callbacks can reach the active object. This is a singleton-style design, not a general device or object framework.

The freestanding C++ runtime maps `operator new` and `operator new[]` to `calloc()`. `operator delete` and `operator delete[]` call `free()`, which is currently a no-op. Exceptions and RTTI are disabled by the compiler flags.

## Memory manager

`MemoryManager` maintains a `freeaddress` counter initially set to `0x200000`.

- `reserveMemoryAddress(size)` rounds the requested size up to 4 KiB units and advances the counter.
- `malloc()` obtains memory through this counter.
- `calloc()` zeroes the requested bytes.
- `free()` does not reclaim memory.
- `printMemoryInfo()` reads the E820 records saved by the bootloader and prints them through `Screen`.

This is a bump allocator, not a paging allocator or a general heap implementation. See [Implemented features and limitations](implementation.md) for the current constraints.

## Kernel shell

`KernelShell` implements `IKeyHandler`, allowing the keyboard driver to deliver characters directly to the shell.

- The command buffer is 65 bytes.
- The prompt is `K>`.
- Enter executes the command after the prompt.
- Backspace removes a character without removing the prompt.
- Printable characters are appended and the current line is redrawn.

[`executeCommand()`](../boot/kernelCpp/KernelShell.cpp) supports:

| Command | Result |
| --- | --- |
| `cls` | Clears the screen |
| `meminfo` | Prints the captured E820 memory map |
| Other input | Prints an unknown-command message |

## Timer

`Timer` registers a callback for IRQ0. Its configured frequency is 10,000 ticks per second, and the PIT divisor is calculated from the 1,193,180 Hz hardware clock. Each callback increments a tick counter.

`Timer::sleep(ms)` busy-waits for approximately `ms * 10` ticks. It does not yield the CPU or put the kernel to sleep.

## Kernel source map

| File | Responsibility |
| --- | --- |
| [Kernel.cpp](../boot/kernelCpp/Kernel.cpp) | Entry function, singleton, initialization, and C++ allocation operators |
| [Kernel.h](../boot/kernelCpp/Kernel.h) | Kernel members and public interface |
| [KernelShell.cpp](../boot/kernelCpp/KernelShell.cpp) | Command processing and keyboard input handling |
| [MemoryManager.cpp](../boot/kernelCpp/MemoryManager.cpp) | Bump allocation and E820 display |
| [Timer.cpp](../boot/kernelCpp/Timer.cpp) | PIT setup, tick callback, and sleep |

For driver-specific details, see [Drivers](drivers.md). For the complete boot sequence, see [Boot process and disk layout](boot.md).

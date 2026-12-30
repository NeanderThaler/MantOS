# Task Manager

`taskmanager` is a graphical desktop application, not a shell. The desktop launches `/bin/taskmanager` directly and hosts it in an ordinary movable, resizable, hideable, and closable window. The desktop remains the framebuffer owner.

Open it with **F1**, the **Task Manager** menu item, or the process/memory area at the right of the taskbar. It shows real process data from the existing SDK: PID, program name, scheduler state, CPU time in seconds, allocated process memory in KiB, and used and total system memory in MiB. CPU time is measured from scheduler startup, not as a sampling-interval percentage. Memory describes the process pages reported by the kernel, not general physical RAM or heap use.

## Controls

- **Up/Down**, **PageUp/PageDown**, **Home**, and **End** select processes. The mouse wheel scrolls the list.
- Click or tap a process to select it. **Refresh** or **F5** takes a new snapshot.
- **Delete**, **Enter**, or **Terminate** asks for confirmation. **Enter** or the confirmation button terminates the process; **Escape** or **Cancel** cancels it.
- The window title bar provides the usual hide, fill, close, move, and resize controls.

The first snapshot and each later snapshot use paged process queries and program names. The snapshot grows in user space as needed instead of truncating the list; an allocation failure is reported explicitly. Selection follows the PID across refreshes. A confirmation is cancelled if the selected process disappears or changes before it is accepted.

Task Manager never offers to terminate itself or the desktop. The desktop passes its exact PID when launching the application. Processes named `desktop` are also protected. Immediately before termination, Task Manager checks that the PID is still active, its name is unchanged, and it is still allowed; it then uses the existing termination syscall. A missing process, changed name, protected PID, or failed termination produces a message instead of fabricated success.

## GUI and build

The application uses the shared `mantos-gui` keyboard, input, drawing, and framing protocol. Mouse, touch, wheel, and keyboard input use the same desktop byte channels as Calculator, Notepad, and Wi-Fi. No syscall or kernel ABI change is required.

From the repository root in WSL:

```sh
make taskmanager_image
```

The normal `copystuff` target installs the executable as `/bin/taskmanager`. Run its host tests with:

```sh
cd programs/taskmanager
cargo test --locked --target x86_64-unknown-linux-gnu
```

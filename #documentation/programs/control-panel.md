# Control Panel

`control-panel` is a read-only graphical desktop application, not a shell. The desktop launches `/bin/control-panel` directly from the **Control Panel** menu item and hosts it in an ordinary movable, resizable, hideable, and closable window. The desktop remains the framebuffer owner.

The window searches the shared settings catalog by name and description. **All**, **Screen**, **Keyboard**, **Network**, **System**, and **Remote** categories narrow the results. Secret settings are never listed. The application only displays catalog information; it does not read or write configuration files and offers no setting changes. Use the [shell settings command](msh.md#settings) or [Settings](../settings.md) for changes.

## Controls

- Type in the search field to filter settings; **Clear** or **Escape** clears the search.
- **Tab** moves between search, categories, and results. Arrow keys, **Home**, and **End** navigate the lists.
- Click or tap a category or result. The mouse wheel scrolls the list under the pointer.
- The title bar provides the usual hide, fill, close, move, and resize controls.

## GUI and build

The application uses the shared `mantos-gui` keyboard, input, drawing, and framing protocol and the large-frame storage used by the other large desktop applications. It uses the existing four terminal IPC channels and does not require a syscall or kernel ABI change.

From the repository root in WSL:

```sh
make control-panel_image
```

The normal `copystuff` target installs the executable as `/bin/control-panel` on the PC. The tablet image includes the same program. Run its host tests with:

```sh
cd programs/control-panel
cargo test --locked --target x86_64-unknown-linux-gnu
```

Host tests cover searching, categories, keyboard and pointer navigation, hidden secrets, narrow layouts, and drawing. PC and tablet runtime behavior still needs the separate system checks.

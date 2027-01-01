# Control Panel

`control-panel` is a graphical desktop application, not a shell. The desktop launches `/bin/control-panel` directly from the **Control Panel** menu item and hosts it in an ordinary movable, resizable, hideable, and closable window. The desktop remains the framebuffer owner.

The window searches the shared settings catalog by name and description. **All**, **Screen**, **Keyboard**, **Network**, **System**, and **Remote** categories narrow the results. Secret settings are never listed. The keyboard layout (`keyboard.layout`) can be changed with its combo box and **Save**; all other settings remain read-only in this slice. Changes go through the shared settings read, validation, and write APIs. Read, write, and validation errors are shown next to the editor. A successful save applies the keyboard layout at once; if applying it fails, the window says that the value was saved but could not be applied. The **Applies** line shows the catalog's apply behavior for every setting. Use the [shell settings command](msh.md#settings) or [Settings](../settings.md) for other changes.

## Controls

- Type in the search field to filter settings; **Clear** or **Escape** clears the search.
- **Tab** moves between search, categories, and results. Arrow keys, **Home**, and **End** navigate the lists.
- Click or tap a category or result. The mouse wheel scrolls the list under the pointer.
- For **Keyboard layout**, choose `de` or `en` and activate **Save**. **Tab** moves from the results to the combo box and Save button; **Enter** opens or commits the combo box and activates Save.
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

Host tests cover searching, categories, keyboard and pointer navigation, hidden secrets, narrow layouts, drawing, and the editor's read, write, validation, and apply results.

The focused PC smoke harness is opt-in and is not part of `pc-boot`. From a prepared repository root in WSL, run:

```sh
python3 tools/qemu/control_panel_qemu_test.py --disk mantoshdd.img --kernel kernel/x64/kernel64.bin --artifacts target/control-panel-smoke
```

It copies the disk, starts the desktop and Control Panel, chooses `en`, saves, reopens the editor, checks actual key translation, and reads the persisted value. It also reports how long the popup, highlight, and selection frames take to become visible after their keys. Its offline decoder and input tests run with `py -m unittest tools.qemu.control_panel_qemu_test_test`. The runtime check is not evidence until QEMU has completed it successfully.

# MantOS agent session guide

## Session handoff

- Start with `git status --short --branch`, `git log`, and `git diff`; preserve commits and untracked work from other agents.
- [plan.md](<../#documentation/plan.md>) is an existing 64-bit kernel plan. Do not delete or rewrite it during unrelated 32-bit tasks.
- Delegate only independent, bounded work. Give each subagent explicit file ownership, validation expectations, and a no-commit/no-push default.
- Review the actual diff and status after delegation; subagents may make unrelated edits or commits.
- Avoid destructive reset and clean operations. Use `git show` and `git diff` for non-destructive inspection and recovery.
- Commit and push only when explicitly requested.

## Windows and WSL

- PowerShell 5.1 does not support `&&`, `||`, or `??`; use `;` and `if ($?) { ... }` for dependent commands.
- Use `Select-Object -Last` instead of Unix `tail`, and use `py` for Python scripts.
- Build with WSL: `wsl.exe bash -lc "cd /mnt/c/Projects/MantOS && make ..."`. Cross-tools are under `/usr/local/i386elfgcc/bin/`.
- Use an isolated temporary source copy for full builds when generated artifacts must be preserved.
- `runDebug` uses QEMU `-s -S`; successful command expansion is not proof that GDB or QEMU runtime testing works.

## Documentation

- The dynamic viewer is served by [docs_service.py](<../#documentation/docs_service.py>), using [viewer.html](<../#documentation/viewer.html>) and bundled Mermaid assets.
- [generate_viewer.py](<../#documentation/generate_viewer.py>) is the static alternative. Do not overwrite the dynamic viewer unless intentionally changing modes.
- Validate with `py "#documentation/validate_docs.py"`; it checks local links and supports both viewer modes.
- Keep Markdown, service registration, and viewer documentation synchronized.

## Storage and validation

- [Disk.cpp](../drivers/Disk.cpp) and [Disk.h](../drivers/Disk.h) now use `bool` returns and 64-bit LBAs; writes are whole-sector only.
- ATA/IDE still needs QEMU and physical-hardware validation.
- Run the smallest relevant build or test command and report unrun runtime checks.
- Do not fix unrelated pre-existing compiler warnings during scoped changes.

## Useful tools

- `task`: bounded independent implementation or exploration.
- `view`, `edit`, `grep`, and `glob`: inspect files and make precise changes.
- `powershell` plus WSL: Windows-compatible commands and project builds.
- `py`: documentation validation and Python syntax checks.

## QEMU testing

- The project extension in [.github/extensions/mantos-qemu](extensions/mantos-qemu/extension.mjs) provides `mantos_qemu_status`, `mantos_qemu_screenshot`, `mantos_qemu_sendkey`, `mantos_qemu_type`, `mantos_qemu_vga_text`, `mantos_qemu_serial`, `mantos_qemu_mouse_move`, `mantos_qemu_mouse_click`, `mantos_qemu_mouse_drag`, `mantos_qemu_mouse_scroll`, and `mantos_qemu_control`.
- These tools use the QEMU monitor (default `127.0.0.1:4445`) and do not require SSH or X11 inside MantOS.
- Use `mantos_qemu_vga_text` for the 80x25 text console and `mantos_qemu_serial` for diagnostic output. Use `mantos_qemu_type` for shell input; input, screenshot, and VM-control tools require the normal tool-permission flow.
- Mouse tools use relative QEMU monitor events: `mantos_qemu_mouse_move` accepts `dx`/`dy`, `mantos_qemu_mouse_click` accepts `left`, `middle`, or `right`, and `mantos_qemu_mouse_scroll` accepts `dz`. Absolute cursor positioning is not available through the monitor.
- After editing the extension, run `node --check .github/extensions/mantos-qemu/extension.mjs` and reload extensions.

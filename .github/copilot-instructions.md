# MantOS agent session guide

## Session handoff

- Start with `git status --short --branch`, `git log`, and `git diff`; preserve commits and untracked work from other agents.
- The [roadmap](<../#documentation/roadmap.md>) gives the goal, the milestones and the rules for the board; open tasks are issues on GitHub. Do not write handoff or status files into the repository; keep the guides and issues current instead.
- The Pi's SD card cannot be replaced and also starts Linux. Read the [rules for the board](<../#documentation/raspberry-pi.md#recovery-rules-for-every-phase>) before anything that touches it.
- Delegate only independent, bounded work. Give each subagent explicit file ownership, validation expectations, and a no-commit/no-push default.
- Review the actual diff and status after delegation; subagents may make unrelated edits or commits.
- Avoid destructive reset and clean operations. Use `git show` and `git diff` for non-destructive inspection and recovery.
- Commit and push only when explicitly requested. The [coordinator](agents/mantos-coordinator.agent.md) has this permission for its own branches.
- For larger work use the coordinator; it gives parts to [workers](agents/mantos-worker.agent.md) and follows issues and pull requests. The skills [mantos-checks](skills/mantos-checks/SKILL.md), [github](skills/github/SKILL.md) and [raspberry-pi](skills/raspberry-pi/SKILL.md) contain its scripts.

## Programs submodule

- `programs/` is the [MantOS-programs](https://github.com/NeanderThaler/MantOS-programs) repository. Run `git submodule update --init` after cloning, after `git worktree add` and after pulling or switching branches.
- To change a program, make a branch inside `programs/`, commit and push it there, then commit the new submodule state in MantOS. A MantOS commit must never point to a commit which is not pushed.
- Merge the pull request in MantOS-programs with a merge commit before the one in MantOS, so that the commit which MantOS points to stays on its `master`.

## Issues and pull requests

- Commit messages and pull request descriptions carry no `Co-authored-by` or "Generated with" lines for Copilot, Claude or other AI tools, whatever the tool suggests.
- Use the [github skill](skills/github/SKILL.md) to track larger tasks as issues and to open pull requests. Its helper reads `GITHUB_MANTOS_PAT` from `.env`; never print or commit the token.
- Read the [coordination board](https://github.com/NeanderThaler/MantOS/issues/143) before starting, claim an issue with a comment in that issue, and open a draft pull request with the first push.
- The repository is public, and so is everything posted there. One pull request into `master` groups a milestone; the coordinating agent may merge it once everything in it is tested.

## Windows and WSL

- PowerShell 5.1 does not support `&&`, `||`, or `??`; use `;` and `if ($?) { ... }` for dependent commands.
- Use `Select-Object -Last` instead of Unix `tail`, and use `py` for Python scripts.
- Build with WSL: `wsl.exe bash -lc "cd /mnt/c/Projects/MantOS && make ..."`. Cross-tools are under `/usr/local/i386elfgcc/bin/`.
- Use an isolated temporary source copy for full builds when generated artifacts must be preserved.
- `runDebug` uses QEMU `-s -S`; successful command expansion is not proof that GDB or QEMU runtime testing works.

## Learnings

- For local MantOS images intended to run on the owner's hardware (including PC USB boot sticks and Raspberry Pi images), use `MANTOS_PASSWORD` from the main checkout's `.env` by default. Verify that the resulting image includes `/MantOS/conf/password.yml` with a salted PBKDF2-SHA256 hash; without it, Telnet does not start. If the variable is missing or invalid, report it rather than silently omitting the password. Never print or commit the password or publish images containing its hash; use separate disposable credentials for CI and public images.

## Documentation

- Start the dynamic-only [viewer](../%23documentation/viewer/) with `py ".\#documentation\viewer\docs_service.py" --port 8766`. It serves Markdown on demand and bundles Mermaid locally.
- Validate links and the catalog with `py ".\#documentation\validate_docs.py"` and run `py ".\#documentation\viewer\docs_service_test.py"`.
- Markdown subfolders are discovered automatically. Keep the overview, curated reading order and viewer documentation synchronized.

## Storage and validation

- [Disk.cpp](../boot/kernelCpp/drivers/Disk.cpp) and [Disk.h](../boot/kernelCpp/drivers/Disk.h) now use `bool` returns and 64-bit LBAs; writes are whole-sector only.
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

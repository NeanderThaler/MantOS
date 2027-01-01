---
name: mantos-checks
description: Test a MantOS worktree in a copy (shared code, both kernels, all programs, PC in QEMU, emulated Raspberry Pi), and merge branches that add a program. Use before every commit of kernel or program code, before a push, and to check the work of another agent.
---

# Checks of a MantOS worktree

Run from Windows. The scripts run in WSL and test a copy, so the worktree stays clean and several worktrees can be tested at the same time.

```powershell
wsl.exe bash -l /mnt/c/Projects/WORKTREE/.github/skills/mantos-checks/check.sh /mnt/c/Projects/WORKTREE auto
```

Use `auto` for a commit or a push. It runs only what the changes need, chosen by [tools/select_tests.py](../../../tools/select_tests.py). A pull request on GitHub runs the same choice; `master` runs everything, and so does a pull request with the label `full-tests`. Give a large merge that label. A path without a rule runs everything. An emulated group which was not chosen has `(not run)` in its name; the other jobs show as skipped.

| Mode | Covers | Time |
| --- | --- | --- |
| `auto` | What the changes since `origin/master` need | depends |
| `quick` | Tests of the shared code and the PC kernel, builds of all kernels | 2 minutes |
| `pc` | Also the Pi's host tests, all programs, and the PC in QEMU | 8 minutes |
| `full` | Also every emulated check of the Pi | 20 minutes |
| `pc-boot`, `pc-regression`, `pc-http` | One PC QEMU check for GitHub | about 5–12 minutes |
| `pi-display`, `pi-system`, `pi-storage`, `pi-network` | One group of Pi emulated checks for GitHub | about 5–15 minutes |

- The last line is `ALL OK`, `PASSED WITH N WARNING(S)` or `SOME CHECKS FAILED` with the path of the log. Anything else means that the script itself stopped. See [results](#results).
- Start `pc` and `full` in the background. You can change files again as soon as `copied` is shown.
- Never build in `/mnt/c`: it is many times slower, and several builds there at once have frozen WSL. For a single command use `dev.sh WORKTREE COMMAND...`, which runs it in a copy inside of WSL.
- Only one heavy run (everything after the first builds of `pc`, `full`, `auto` or a CI mode) goes on at a time on this PC; the others say that they wait. This includes the runs of worktrees with an older script, which allowed three. Wrap an emulator that you start yourself in `flock /tmp/mantos-heavy.lock COMMAND`, but not `check.sh`, which would then wait for itself.
- If no WSL command answers any more, WSL is frozen. Make sure that nobody else uses it, then `wsl --shutdown`. Commands from that time say nothing about the code.
- For a push, commit first and test exactly that state. Report what was not tested.
- The PC test takes `mantoshdd.img` from the folder `MantOS` beside the worktree, or the path in `MANTOS_DISK`. If neither exists, it runs `tools/misc/make_disk.py` to make a 64 MiB FAT32 image from the current build. Existing images are updated on a copy, preserving `/MantOS/conf` and owner files. `make copystuff` uses the same generator and manifest. The test works on a copy.
- GitHub's CI modes use installed QEMU, mtools, NASM, and binutils packages. Failed or cancelled jobs upload logs and available screenshots for seven days.
- Emulated checks say nothing about cache, timing or real devices. A board run is a task of its own; see the [raspberry-pi skill](../raspberry-pi/SKILL.md#run-mantos-on-the-board).

## Results

| Line | Meaning |
| --- | --- |
| `ok` | The check passed. |
| `FAIL` | The check failed. Fix it, or show that your change is not the cause. |
| `WARN` | An emulator check only timed out, twice. This is not settled here: look at the checks of the CI for the same commit. |

Most emulator checks measure time with the clock of this PC, so they can time out under load. A timeout is also often the only sign of a kernel which hangs. So a `WARN` is not a success.

- Only the emulator checks can warn: the three QEMU checks of the PC, `arm-system-check`, `arm-selftest-check`, `arm-native-log-check` and `arm-ethernet-log-check`. Host tests, builds, documentation and the checks on a model of the processor (`arm-check`, `arm-display-check`, `arm-ethernet-check`) cannot.
- A check which only timed out is repeated once, alone. The log of the first attempt ends in `.first.log`.
- It is `FAIL` if anything else is wrong too: a wrong result, a panic, a crash, an exit of QEMU, a failed build or a message which [classify.py](classify.py) does not know. Some checks do not say that the time was over, for example `read before ... stopped with` or `the watchdog is refreshed forever`; these are `FAIL`.
- With warnings and no failure the exit status is 0. The last lines name each warning.
- In the CI (`GITHUB_ACTIONS` is set) a timeout is a failure, without a repeat.
- A new time limit in a check is `FAIL` until `classify.py` knows its message. [check_results_test.py](../../../tools/check_results_test.py) tests the rules and the lock; `tools/run_tests.sh docs` runs it.

## Merge a branch with a new program

```powershell
git merge --no-commit --no-ff agent/NAME
py .\.github\skills\mantos-checks\merge_program.py PROGRAM
git diff HEAD
```

The script keeps both sides of a conflict and adds the program to all lists. Also add the program to `tools/pc_disk_manifest.json`; `tools/run_tests.sh docs` fails with the missing program name if a `NAME_image` target is not listed. Files after `ours` keep only our side. Read the result before you commit it.
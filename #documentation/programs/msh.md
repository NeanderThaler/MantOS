# MantOS Shell

`msh` is the user-mode interactive shell. It provides filesystem navigation, a full-screen console editor, keyboard-layout selection, and execution of other user programs. Its entry point is [app_main()](../../programs/msh/src/main.rs), and all system calls go through the [SDK](sdk.md).

## Commands

| Command | Behavior |
| --- | --- |
| `help` | List the available commands |
| `exit` | Leave the shell |
| `ip` | Show the current IPv4 and IPv6 addresses |
| `ls [path]` | List every entry in a directory, defaulting to the current directory |
| `ls -l [path]` | List size, modification time as `YYYY-MM-DD HH:MM`, and name |
| `cat [path]` | Copy standard input to output, or write a file's contents |
| `grep TEXT` | Print input lines containing `TEXT` |
| `cp FROM TO` | Copy a file of any size. If it fails in the middle, the target stays incomplete |
| `rm FILE...` | Delete each file and report failures |
| `mkdir FOLDER` | Create a folder with a short name in one that exists |
| `cd [path]` | Change directory; no argument selects `/` |
| `pwd` | Print the current directory |
| `edit [file]`, `nano [file]` | Open the full-screen console editor |
| `layout` | Reload `/MantOS/conf/keyboard.yml` and report the active layout |
| `path` or `PATH` | Display the executable search path |
| `path <dirs>`, `PATH=<dirs>` | Replace the colon-separated executable search path |
| `<executable> [args...]` | Resolve and run a program with optional whitespace-separated arguments, then wait for it |
| `spawn <executable>` | Start a background process and print its PID |
| `wait <pid>` | Wait for a process and print its exit status |
| `ps` | List the running programs with their numbers |
| `kill <pid>` | End a program |
| `log` | Print the retained kernel log with its stored timestamps |
| `log -f` | Follow new kernel log text until Ctrl+C |
| `kernel status` | Show PC kernel manifests, or the running image's build ID on the tablet |
| `kernel version` | Show the running tablet image's build ID |
| `kernel rollback` | Verify and select the previous tablet card kernel for the next recovery boot |
| `kernel install FILE` | Stage a kernel for one trial (PC and Galaxy Tab S; refused on Raspberry Pi) |
| `sd flash FILE SERIAL CAPACITY` | Tablet only: stream a raw image to the confirmed microSD card, print SHA-256, flush and verify it; `SERIAL` accepts decimal or `0x` hexadecimal and `CAPACITY` is sectors. The old `/sd` mount is removed after any possible write; pre-write rejections leave an existing mount intact |
| `settings [list [START]]` | List all [settings](../settings.md#change-settings), or those whose names begin with `START` |
| `settings info NAME` | Explain a setting: value, allowed values, default and when it applies |
| `settings get NAME` | Print only the value |
| `settings set NAME VALUE...` | Check and save one or more settings of the same file |
| `settings reset NAME...` | Go back to the defaults |
| `restart` | End MantOS and reset the machine |

`log` starts at the oldest retained text. If the 16 KiB ring has overwritten
text, it prints `[... text lost ...]` once for that gap. `log -f` waits for more
text and accepts Ctrl+C to return to the prompt. `restart` flushes the PC disk
and resets through the keyboard controller, with a triple-fault fallback; on the
Pi it lets the existing watchdog reset the board. An unlimited Pi run can be built explicitly with
`tools/build/arm_build.py --system --seconds 0`; the usual board scripts retain their 60-second
limit.

Use `cp /bin/hello /tmp/hello` and then `/tmp/hello` to run a program from the memory filesystem. `/tmp` is lost at restart and is never written to the SD card. `rm` cannot delete directories.

The default search path is `/bin`. A bare command is searched in each colon-separated directory; a name containing `/` is resolved directly. An empty search-path entry denotes the current directory. Paths may be absolute or relative, and `.` and `..` components are normalized by [path.rs](../../programs/msh/src/path.rs).

## Pipes and file redirection

Use `|`, `>`, `>>`, and `<`, with or without spaces. Several pipeline stages can be connected in one line. Operators inside single or double quotes are ordinary text. Missing commands or file names are reported instead of starting a partial pipeline.

`ls | grep txt` connects the built-in `ls` to `grep`. Built-ins run in a hidden stage of `msh`, so they work on either side of a pipe and with redirection too. `status > /tmp/a.txt` replaces the file, `status >> /tmp/a.txt` appends, and `cat < /tmp/a.txt` reads it. Output is written in chunks, not one disk write per byte. Usage, path, and I/O diagnostics go to the error stream, normally the terminal, not into a pipe or redirected file. The pipeline status is the last stage's status. Ctrl+C ends the whole pipeline.

## In a desktop window

The [desktop](desktop.md) starts `msh` with the number of a terminal as its first argument. The shell binds itself to it, and programs it runs then share the window. An optional second argument is a command to run first; the shell stays open afterwards.

Press Ctrl+C in a window to stop the program that the shell waits for. At the prompt, Ctrl+C discards the line. In the text console it only discards the line.

A program started with `spawn` shares the window too, but Ctrl+C does not stop it. If it reads keys, it competes with the shell for them, so start interactive programs such as `top` without `spawn`.

## Proposed MCP wrapper

The [msh MCP wrapper plan](../msh-mcp-plan.md) describes a separate MCP-only mode for executing shell commands, sending keyboard input to foreground applications, and retrieving their output. It is a design document, not an implemented feature, and does not change ordinary interactive `msh` startup.

Foreground execution uses `SYS_RUN` for programs without arguments or `SYS_RUN_WITH_ARGS` when arguments are present, followed by `SYS_WAIT_STATUS`. For example, `mrustc /compiler/hello.rs /bin/hello` passes both paths to the compiler. A fault prints `Program stopped by a fault`, a kill prints `Program was killed`, and any other nonzero status prints `Program ended with status N`, including negative statuses. `spawn` returns immediately with `pid=<number>`, and `wait` reports `exit status=<number>` using the same separate status record.

## Console editor

The editor in [editor.rs](../../programs/msh/src/editor.rs) provides a UTF-8 console interface with a 64 KiB document buffer. It uses the whole console, up to 320 columns, and follows a desktop window when its size changes. It supports cursor movement, Home/End, Page Up/Page Down, Backspace, Delete, Enter, and Tab. Existing LF and CRLF newline styles are tracked independently when saving.

- **Ctrl+O** saves. An untitled buffer is promoted to a named file when possible.
- **Ctrl+X** exits. If changes are unsaved, a second **Ctrl+X** confirms the exit.
- Existing files can be overwritten; new files use 8.3 names in existing directories.

## Source map

| File | Responsibility |
| --- | --- |
| [main.rs](../../programs/msh/src/main.rs) | Console wrappers, command dispatch, process execution, and shell input loop |
| [editor.rs](../../programs/msh/src/editor.rs) | UTF-8 document editing, rendering, navigation, and saving |
| [settings.rs](../../programs/msh/src/settings.rs) | The command `settings` |
| [path.rs](../../programs/msh/src/path.rs) | Path normalization and executable search-path resolution |
| [SDK entry.asm](../../programs/sdk/src/entry.asm), [linker.ld](../../programs/sdk/linker.ld) | Shared startup stub and static ELF layout |

Host-side editor and path tests are in [tests/editor.rs](../../programs/msh/tests/editor.rs) and the test module in [path.rs](../../programs/msh/src/path.rs).

## Build and install

Run `make msh_image` from the repository root. The normal `copystuff` target installs the executable as `/bin/msh` and includes `/hello.txt` as a small filesystem test file. The shell can then launch other programs from `/bin` through its search path.

---
name: raspberry-pi
description: Connect to the Raspberry Pi over SSH with persistent sessions, run remote commands, inspect system information, and upload or download files. Use when asked to connect to, administer, test, deploy to, or use the Raspberry Pi at 192.168.178.36.
argument-hint: "OpenSession|Command|Upload|Download|CloseSession [options]"
---

# Raspberry Pi

Use the bundled [PowerShell helper](./raspberry.ps1) for persistent SSH connections and SCP file transfers. It uses PuTTY 0.81 or later connection sharing. The helper defaults to host `192.168.178.36`, user `pi`, port `22`, and the repository's `.env` file.

The device at `192.168.178.36` was identified as **Raspberry Pi Model B Plus Rev 1.2** (Raspberry Pi 1 Model B+, revision 1.2), as reported by `/proc/device-tree/model`.

## Safety and credentials

- Read `RASPBERRY_PASSWORD` from `.env` inside the helper. Never print, log, commit, or paste the password into chat, scripts, command output, or remote files.
- Treat session keys as credentials. Do not commit them or share them with other users.
- Do not auto-accept an unknown SSH host key. The helper uses batch mode and will stop if the host key is not cached. Ask the user to verify the fingerprint and trust the host interactively before retrying.
- Confirm destructive remote operations and overwrites before performing them. Use `sudo` only when required or explicitly requested.
- Keep local and remote paths distinct. Quote paths containing spaces when writing commands yourself.

## Open a persistent session

Create a session and save the returned key for subsequent calls:

```powershell
$raspberryKey = & .\.github\skills\raspberry-pi\raspberry.ps1 -Action OpenSession
```

To override the defaults, pass them to `OpenSession`:

```powershell
$raspberryKey = & .\.github\skills\raspberry-pi\raspberry.ps1 -Action OpenSession -HostAddress 192.168.178.36 -User pi -Port 22
```

If `.env` is elsewhere, pass its full path to `OpenSession` with `-EnvPath 'C:\path\to\.env'`.

`OpenSession` returns an opaque session key. `Command`, `Upload`, `Download`, and `CloseSession` require `-SessionKey`; one-shot calls without a key are rejected. Multiple keys for the same target share one persistent upstream connection, and the upstream is closed after the last key is closed.

## Connect and inspect

Run a remote command with the key:

```powershell
& .\.github\skills\raspberry-pi\raspberry.ps1 -Action Command -SessionKey $raspberryKey -Command 'uname -a'
```

Useful inspection commands include `hostname`, `cat /etc/os-release`, `df -h`, and `journalctl -n 50 --no-pager`. Report the command's output and exit status. If the connection is inactive, close its keys and open a new session rather than falling back to a one-shot connection.

## Run MantOS on the board

Read the [rules for the board](../../../%23documentation/raspberry-pi.md#recovery-rules-for-every-phase) first. The SD card cannot be replaced, and it also starts Linux. The owner has approved runs of one minute with these scripts; anything else that writes to the card, changes Linux or runs longer needs a question first.

```powershell
wsl.exe bash -l /mnt/c/Projects/WORKTREE/.github/skills/raspberry-pi/board_build.sh /mnt/c/Projects/WORKTREE --address dhcp
.\.github\skills\raspberry-pi\board_run.ps1     # in the background, about 5 minutes
py .\.github\skills\raspberry-pi\board_check.py # at the same time
```

1. `board_build.sh` builds the image and tests it in the emulator. `--shell` shows a shell for a USB keyboard on the small display. `--usb-diagnosis` shows there what USB did if the network is not up after 12 seconds. `--test-modules` adds the test module, which `board_check.py` then makes crash. `--seconds 300` gives the owner time to try things, together with `board_check.py --stay 270`; ask before a run of more than one minute.
2. `board_run.ps1` pins exactly this image in [pi_launch.py](../../../tools/pi/pi_launch.py), starts it once, waits for Linux, restores the boot files, and compares boot files, partition table and p3 with the state before. Only `BOARD OK` in the last line is a success.
3. `board_check.py` waits for MantOS and uses it over the network. It saves the kernel log and the record of USB as `log.txt` and `usb.txt` in `target/board`, and ends the run with `restart`. Extend it when something new must be proven on the board.

An HDMI monitor shows the kernel messages if it is on when the board starts. Without a network it is the only way to read them, so ask the owner for a photo.

Tell the owner before a run if there is something to see on the display or to type. Never start a second run while one is active; the script waits for a lock. Write the result into the [list of results](../../../%23documentation/raspberry-pi.md#results-on-the-board), and commit it with the changed `pi_launch.py`.

If Linux does not come back within 14 minutes, or the script reports `CHANGED`, stop, do not start anything else on the board, and tell the owner.

## Command quoting

Windows PowerShell 5.1 strips embedded double quotes when passing `-Command` to `plink`, which breaks remote commands containing `"`, `|` inside quotes, or `$(...)`. Keep inline commands simple and quote-free. For anything complex, write a script with LF line endings, upload it, and run it with `sudo -n bash /tmp/script.sh`. The same applies to `wsl.exe bash -c '...'`, where `$` expressions are expanded too early; use a script file instead.

When piping secrets from Windows to a Linux process, send raw bytes. Python `subprocess` in text mode on Windows turns `\n` into `\r\n`, and `read` then keeps the trailing `\r`.

## Transfer files

Upload a file:

```powershell
& .\.github\skills\raspberry-pi\raspberry.ps1 -Action Upload -SessionKey $raspberryKey -LocalPath 'C:\Projects\example.bin' -RemotePath '/home/pi/example.bin'
```

Download a file:

```powershell
& .\.github\skills\raspberry-pi\raspberry.ps1 -Action Download -SessionKey $raspberryKey -RemotePath '/home/pi/example.bin' -LocalPath 'C:\Projects\example.bin'
```

Add `-Recurse` to upload or download a directory. Verify the transfer and report any failure.

## Close the session

Close each key when finished. The last `CloseSession` also closes the shared upstream connection:

```powershell
& .\.github\skills\raspberry-pi\raspberry.ps1 -Action CloseSession -SessionKey $raspberryKey
```

## Invoke

Use `/raspberry-pi` followed by the desired action, or ask for the skill automatically when the request matches its description. Start with `/raspberry-pi OpenSession`, then use the returned key for subsequent actions.

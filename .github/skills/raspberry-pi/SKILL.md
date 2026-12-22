---
name: raspberry-pi
description: Connect to the Raspberry Pi over SSH, run remote commands, inspect system information, and upload or download files. Use when asked to connect to, administer, test, deploy to, or use the Raspberry Pi at 192.168.178.36.
argument-hint: "Command|Upload|Download [options]"
---

# Raspberry Pi

Use the bundled [PowerShell helper](./raspberry.ps1) for SSH commands and SCP file transfers. The helper defaults to host `192.168.178.36`, user `pi`, port `22`, and the repository's `.env` file.

The device at `192.168.178.36` was identified as **Raspberry Pi Model B Plus Rev 1.2** (Raspberry Pi 1 Model B+, revision 1.2), as reported by `/proc/device-tree/model`.

## Safety and credentials

- Read `RASPBERRY_PASSWORD` from `.env` inside the helper. Never print, log, commit, or paste the password into chat, scripts, command output, or remote files.
- Do not auto-accept an unknown SSH host key. The helper uses batch mode and will stop if the host key is not cached. Ask the user to verify the fingerprint and trust the host interactively before retrying.
- Confirm destructive remote operations and overwrites before performing them. Use `sudo` only when required or explicitly requested.
- Keep local and remote paths distinct. Quote paths containing spaces when writing commands yourself.

## Connect and inspect

Run a remote command:

```powershell
& .\.github\skills\raspberry-pi\raspberry.ps1 -Action Command -Command 'uname -a'
```

Useful inspection commands include `hostname`, `cat /etc/os-release`, `df -h`, and `journalctl -n 50 --no-pager`. Report the command's output and exit status.

To override the defaults:

```powershell
& .\.github\skills\raspberry-pi\raspberry.ps1 -Action Command -HostAddress 192.168.178.36 -User pi -Port 22 -Command 'hostname'
```

If `.env` is elsewhere, pass its full path with `-EnvPath 'C:\path\to\.env'`.

## Command quoting

Windows PowerShell 5.1 strips embedded double quotes when passing `-Command` to `plink`, which breaks remote commands containing `"`, `|` inside quotes, or `$(...)`. Keep inline commands simple and quote-free. For anything complex, write a script with LF line endings, upload it, and run it with `sudo -n bash /tmp/script.sh`. The same applies to `wsl.exe bash -c '...'`, where `$` expressions are expanded too early; use a script file instead.

When piping secrets from Windows to a Linux process, send raw bytes. Python `subprocess` in text mode on Windows turns `\n` into `\r\n`, and `read` then keeps the trailing `\r`.

## Transfer files

Upload a file:

```powershell
& .\.github\skills\raspberry-pi\raspberry.ps1 -Action Upload -LocalPath 'C:\Projects\example.bin' -RemotePath '/home/pi/example.bin'
```

Download a file:

```powershell
& .\.github\skills\raspberry-pi\raspberry.ps1 -Action Download -RemotePath '/home/pi/example.bin' -LocalPath 'C:\Projects\example.bin'
```

Add `-Recurse` to upload or download a directory. Verify the transfer and report any failure.

## Invoke

Use `/raspberry-pi` followed by the desired action, or ask for the skill automatically when the request matches its description. For example: `/raspberry-pi Command -Command 'uname -a'`.

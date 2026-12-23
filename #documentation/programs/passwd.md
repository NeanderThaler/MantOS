# Passwd process

`passwd` sets or changes the system password used by [telnetd](telnetd.md) and [fileserver](fileserver.md). It works from [msh](msh.md), a telnet session, and the console program. It does not accept a password as a command-line argument.

Run:

```text
passwd
```

If a valid password file exists, enter the current password. Then enter the new password twice. Input is not echoed. Passwords contain 8 to 128 bytes. The program creates `/MantOS/conf` when needed and writes only a PBKDF2-HMAC-SHA256 hash and random salt to `password.yml`.

If the file exists but is invalid, `passwd` refuses to replace it; delete it first. On the Raspberry Pi, files outside `/tmp` are read-only, so changing the password requires a newly built image with `MANTOS_PASSWORD` instead.

On the PC and other writable filesystems, every program can read and replace `password.yml`; on the Pi image it is read-only. Telnet and HTTP do not encrypt the password or the connection. The local kernel shell and web server are not protected by this password.

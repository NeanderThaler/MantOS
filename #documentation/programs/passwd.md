# passwd

`passwd` sets or changes the [system password](../settings.md#system-password). It asks for the current one, if there is one, and twice for the new one. What you type is not shown. A password has 8 to 128 characters.

```text
msh> passwd
Current password:
New password:
New password again:
The password is set. telnetd and fileserver start with the next boot, or with spawn.
```

Running servers use the new password at once; open sessions stay open. If the file is damaged, delete `/MantOS/conf/password.yml` first.

On the Raspberry Pi the settings are part of the image, so `passwd` cannot change them.

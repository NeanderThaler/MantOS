# Samsung Galaxy Tab S SM-T805

Wi-Fi firmware and settings of the Broadcom BCM4354 in the Galaxy Tab S 10.5 LTE
(`chagalllte`): `bcmdhd_sta.bin` and `nvram_net.txt_4354_a1`.

`python3 tools/build.py tablet --wifi` fetches them into this folder if they are
missing ([cache](../README.md)). The same files are in `/system/etc/wifi` of
LineageOS and in Samsung's stock ROMs; give the folder after `--wifi` to use
your own.

The download comes from
[fcuzzocrea/android_vendor_samsung_chagall-common](https://github.com/fcuzzocrea/android_vendor_samsung_chagall-common/tree/lineage-17.1/proprietary/etc/wifi),
branch `lineage-17.1`, which has no license granting redistribution. Keep the
files and images which contain them private. Such images may also hold network
and system passwords.

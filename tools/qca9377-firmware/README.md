# QCA9377 USB firmware sources

This directory contains **license and notice references only**, not firmware
binaries. The AVM driver archive, extracted `fwuAC430mu_*` files, converted
`firmware.bin`/`board.bin`, and disk images containing them remain outside the MantOS
repository.

The converter uses the official AVM FRITZ!WLAN USB Stick AC 430 MU-MIMO Windows
driver ZIP and the pinned Linux `linux-firmware` SDIO container. It verifies the
archive, its three AVM files, the SDIO container, and both outputs by size and
SHA-256. See the [firmware guide](../../%23documentation/qca9377-firmware.md) for
the exact archive name, commit, hashes, and conversion steps.

`LICENSE.qca_firmware` is an older upstream Qualcomm license text retained for
reference. It is **not** a blanket redistribution grant for the AVM archive or its
AVM-specific files. No such blanket grant was found in the inspected AVM notices.
The Linux [Qualcomm Atheros license](https://git.kernel.org/pub/scm/linux/kernel/git/firmware/linux-firmware.git/plain/LICENSES/LICENSE.QualcommAtheros-ath10k?h=6569e83cfaab540272bc7ae4a28957a00e9f8d1a)
and [notice](https://git.kernel.org/pub/scm/linux/kernel/git/firmware/linux-firmware.git/plain/LICENSES/NOTICE.qca?h=6569e83cfaab540272bc7ae4a28957a00e9f8d1a)
have their own component-specific conditions; a BSD-style paragraph in a notice
does not license every file in a blob.

Keep proprietary binaries and firmware-containing disk images local. Review the
applicable terms and obtain permission before redistributing them.

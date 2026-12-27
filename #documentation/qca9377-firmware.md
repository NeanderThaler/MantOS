# QCA9377 USB firmware

The PC kernel can upload firmware and board data to the AVM FRITZ!WLAN USB Stick
AC 430 MU-MIMO (QCA9377). The proprietary inputs and outputs are **not stored in
the MantOS repository**. A kernel built without them does not start the WLAN
firmware.

## Sources and pinned hashes

The conversion uses two inputs:

| Input | Source | Bytes | SHA-256 |
| --- | --- | ---: | --- |
| `firmware-sdio-5.bin` | Linux `linux-firmware`, commit `6569e83cfaab540272bc7ae4a28957a00e9f8d1a`, path `ath10k/QCA9377/hw1.0/firmware-sdio-5.bin` | 617852 | `017b4ae7bdb5821ecb439fbf96d198421a57926918f2513db5fbd6d9c01debe6` |
| `avm_fritz!wlanusb_stick_ac430_mu_mimo_x64_english_Build_061221.zip` | Official AVM AC 430 MU-MIMO Windows driver archive, supplied locally | 4489025 | `241ade932b9b3a66d3ad5ee2c8de446d469c3a6637fcf406d05167e921c4f394` |

The script downloads the SDIO container from the pinned Linux URL unless `--sdio`
is given. It deliberately does **not** download the AVM archive. The archive must
be obtained from AVM's AC 430 MU-MIMO driver download and kept local. The
conversion layout was checked against [`vkut7/ath10k-avm`, commit
`8dbef7d6bfab736fb353d5126fab769bf1a35140`](https://github.com/vkut7/ath10k-avm/tree/8dbef7d6bfab736fb353d5126fab769bf1a35140).

The required files in the AVM ZIP are:

| Archive member | Bytes | SHA-256 |
| --- | ---: | --- |
| `fwuAC430mu_wlan_w8.bin` | 576380 | `12e68c71c1193095d76a05a2798aa542fc1612c93fcda6c73d37dc91fa29f7e8` |
| `fwuAC430mu_otp_w8.bin` | 23821 | `1fcc4593a9649dbc907f36487c37476d178cf92ced249cb8a07648dc21896468` |
| `fwuAC430mu_bdata_w8.bin` | 8124 | `514ee534d06c9edfe556136879e7329c87e028e41beab11d73af05a964000553` |

The verified outputs are `firmware.bin` (600316 bytes, SHA-256
`815ac0778524a4edf280041a34d66a5f556f69cbb821a42891f28dd05e88d5c4`) and
`board.bin` (8124 bytes, SHA-256
`514ee534d06c9edfe556136879e7329c87e028e41beab11d73af05a964000553`).

## Conversion and local build

From the repository root in WSL, set `AVM_ARCHIVE` to the local path of the AVM
ZIP and run:

```sh
python3 tools/qca9377_firmware.py --avm-archive "$AVM_ARCHIVE"
export MANTOS_QCA_FIRMWARE="$PWD/target/qca9377-firmware"
make clean
make kernel64_image
```

To avoid the SDIO download, also pass
`--sdio /path/to/firmware-sdio-5.bin`. The converter parses the `QCA-ATH10K`
container, requires IEs 0, 3, and 4, replaces IE 0 with
`WLAN.TF.1.1.1-AVM-11.3.4.0`, IE 3 with the AVM WLAN image, and IE 4 with the AVM
OTP image. It preserves the other IEs and the AVM board data. WLAN and OTP must
start with `SGMT`; board data must be exactly 8124 bytes. Input and output sizes
and SHA-256 hashes are checked before either output is replaced.

**Use a clean build after creating or changing the firmware pair.** The Makefile
does not list these files as dependencies, so an incremental `make kernel64_image`
can reuse a stale kernel. `make clean` followed by `make kernel64_image` avoids
that problem. The [build script](../kernel/x64/build.rs) copies the pair into
Cargo's output directory only when `MANTOS_QCA_FIRMWARE` is set.

To verify an existing local pair without downloading or converting:

```sh
python3 tools/qca9377_firmware.py --offline
```

The output directory is ignored by Git. Do not add the AVM ZIP, extracted
`fwuAC430mu_*` files, `firmware.bin`, `board.bin`, or a kernel image containing
them to a commit.

## License and notice limitations

No blanket redistribution grant for the AVM archive or its AVM-specific WLAN,
OTP, and board files was found in the inspected AVM INF/readme/notice material.
The Linux [Qualcomm Atheros license](https://git.kernel.org/pub/scm/linux/kernel/git/firmware/linux-firmware.git/plain/LICENSES/LICENSE.QualcommAtheros-ath10k?h=6569e83cfaab540272bc7ae4a28957a00e9f8d1a)
permits binary redistribution **without modification** solely in conjunction with
a Qualcomm Atheros chipset, subject to its notice, disclaimer, and
no-reverse-engineering conditions. It does not by itself license AVM's files, and
the converted container must not be assumed to satisfy that unmodified-binary
clause. The Linux [NOTICE.qca](https://git.kernel.org/pub/scm/linux/kernel/git/firmware/linux-firmware.git/plain/LICENSES/NOTICE.qca?h=6569e83cfaab540272bc7ae4a28957a00e9f8d1a)
and the SDIO [firmware notice](https://git.kernel.org/pub/scm/linux/kernel/git/firmware/linux-firmware.git/plain/ath10k/QCA9377/hw1.0/notice_ath10k_firmware-sdio-5.txt?h=6569e83cfaab540272bc7ae4a28957a00e9f8d1a)
contain component-specific notices and attribution-only language; a BSD-style
paragraph applies only to its identified component, not to the whole blob.

The retained [LICENSE.qca_firmware](../tools/qca9377-firmware/LICENSE.qca_firmware)
is an older upstream Qualcomm text, not an AVM redistribution grant. Keep the AVM
archive, extracted files, converted pair, and firmware-containing kernels local.
Review the applicable terms and obtain permission before redistributing them.

## Hardware test status

Earlier hardware runs on MantOS PC 43 with the AVM stick verified the mode switch
from `057c:62ff` to `057c:8602`, firmware startup, and that its MAC address was
read. A later scan received networks but did not finish band 0;
a clean two-band scan has not been verified. The current driver changes still
need a fresh hardware run. WPA2 association, data transfer, MantOS
network-adapter integration, and file-based firmware loading remain untested.

A scan logs every event of the firmware with its ID and length, and for scan
events the type and reason, but no network names or addresses. The station device
is not started before the scan.

A successful start should report `QCA9377 Wi-Fi`, `wifi: firmware started`, the
station MAC address, and scan results. USB ID `057c:62ff` alone does not prove
that firmware started; the expected operating ID is `057c:8602`. `kernel reload`
changes RAM only and does not install the kernel on disk.

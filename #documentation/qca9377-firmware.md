# QCA9377 USB firmware

The PC kernel can upload firmware and board data to the AVM FRITZ!WLAN USB Stick
AC 430 MU-MIMO (QCA9377). The proprietary inputs and outputs are **not stored in
the MantOS repository**. A kernel built without them does not start the WLAN
firmware.

The driver runs either in the PC kernel, with the firmware built into it, or as
the [module `wifi`](#the-driver-as-a-module-pc), which reads the firmware from
two files.

## Sources and pinned hashes

The conversion uses two inputs:

| Input | Source | Bytes | SHA-256 |
| --- | --- | ---: | --- |
| `firmware-sdio-5.bin` | Linux `linux-firmware`, commit `6569e83cfaab540272bc7ae4a28957a00e9f8d1a`, path `ath10k/QCA9377/hw1.0/firmware-sdio-5.bin` | 617852 | `017b4ae7bdb5821ecb439fbf96d198421a57926918f2513db5fbd6d9c01debe6` |
| `avm_fritz!wlanusb_stick_ac430_mu_mimo_x64_english_Build_061221.zip` | Official AVM AC 430 MU-MIMO Windows driver archive, supplied locally | 4489025 | `241ade932b9b3a66d3ad5ee2c8de446d469c3a6637fcf406d05167e921c4f394` |

[`fetch_proprietary.py`](../tools/build/proprietary/README.md) downloads both
from their publishers, builds the pair and keeps everything in a cache which Git
ignores. The converter itself downloads only the SDIO container, unless `--sdio`
is given; the AVM archive is then given with `--avm-archive`. The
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

From the repository root in WSL:

```sh
python3 tools/build/proprietary/fetch_proprietary.py pc
export MANTOS_QCA_FIRMWARE="$(python3 tools/build/proprietary/fetch_proprietary.py pc --print-dir)"
make clean
make kernel64_image
```

With files of your own, run
`python3 tools/build/qca9377_firmware.py --avm-archive "$AVM_ARCHIVE" [--sdio FILE]`,
which writes the pair to `target/qca9377-firmware` by default. The converter parses the `QCA-ATH10K`
container, requires IEs 0, 3, and 4, replaces IE 0 with
`WLAN.TF.1.1.1-AVM-11.3.4.0`, IE 3 with the AVM WLAN image, and IE 4 with the AVM
OTP image. It preserves the other IEs and the AVM board data. WLAN and OTP must
start with `SGMT`; board data must be exactly 8124 bytes. Input and output sizes
and SHA-256 hashes are checked before either output is replaced.

The kernel image has little room left, so [`pack.rs`](../drivers/qca9377/pack.rs)
leaves the runs of zeros out of the board data during the build.

**Use a clean build after creating or changing the firmware pair.** The Makefile
does not list these files as dependencies, so an incremental `make kernel64_image`
can reuse a stale kernel. `make clean` followed by `make kernel64_image` avoids
that problem. The [build script](../kernel/x64/build.rs) copies the pair into
Cargo's output directory only when `MANTOS_QCA_FIRMWARE` is set.

To verify an existing local pair without downloading or converting:

```sh
python3 tools/build/qca9377_firmware.py --offline   # or with the cache folder as argument
```

The output directory is ignored by Git. Do not add the AVM ZIP, extracted
`fwuAC430mu_*` files, `firmware.bin`, `board.bin`, or a kernel image containing
them to a commit.

## The driver as a module (PC)

The module `wifi` does what the kernel's driver does: it scans and connects with
WPA2, and [calls 84–87](syscalls.md) work the same for programs. Wired Ethernet
takes priority over the module's network adapter. DHCP and IPv4 ping passed
through the adapter interface in QEMU without a wired NIC.

On the real PC, an opt-in RAM trial with the pinned AVM firmware and board data
verified IPv4 DHCP and HTTP over WLAN after removing the Ethernet cable, then
HTTP over Ethernet after reconnecting it. To opt in before joining, put the
single line `avm-hl-failover-v1` (with a final newline) in
`/tmp/qca-failover-trial`. This path relies on the firmware's CCMP offload and
stops at a group rekey; reassociate to rearm it. Do not treat this as production
rekey support or independent verification of firmware authentication.
Without `devices.yml` the built-in driver remains available for scan and join
only.

### Set up

The module is on the system's disk as `/MantOS/kernel/current/wifi`, and once
more as `/MantOS/kernel/fallback/wifi`, which the [manager](modules.md) starts
after a failure; without it a module which fails stays off. Add:

| File | Content |
| --- | --- |
| `/MantOS/conf/devices.yml` | `wifi: usb 057c:8602` |
| `/MantOS/conf/modules.yml` | `wifi` in the list `modules` ([modules](modules.md)) |
| `/MantOS/firmware/qca9377/firmware.bin` | the `firmware.bin` of the conversion above |
| `/MantOS/firmware/qca9377/board.bin` | the `board.bin` of the conversion above, unchanged |

The kernel reads `devices.yml` once, when it takes over the USB controller, and
then leaves the stick alone. It still switches the stick from its storage mode
(`057c:62ff`) to `057c:8602`. The firmware files are never part of MantOS; the
module checks their size and format before an upload. While one is missing, the
log names it, the status says "unavailable", and the module looks again every few
seconds.

### How it works

- The module resets the stick before every upload, also the first one. Firmware
  which still runs from before would otherwise not take a new one, and a second
  upload over it can leave the stick stuck until it is plugged in again.
- Only the module `wifi`, and only if `devices.yml` names it, may make
  [call 140](syscalls.md). Every other program is refused.
- The kernel keeps the password only until the module takes the command, and
  wipes it. The module wipes it once the key is derived. The keys exist only in
  the memory of the module; neither is written to the log.
- A module which ends or crashes is forgotten: the status says "unavailable"
  until its successor is ready, and the connection is gone. One which hangs is
  ended by the manager after five seconds. A command which is not answered within
  a minute ends with a device error.
- A reset of the stick takes about 3 s when its firmware runs, and other programs
  pause meanwhile. The log then shows `cannot read the device (port reset,
  code 0), try 1` once; the second try succeeds.

**Weak point:** any program may run `module replace wifi <file>` and would then
get the stick and the next password. MantOS has no permissions yet, and any
program can already reload the kernel.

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
read. A clean scan of both bands was verified on 2026-12-27 with two runs, and the
same day authentication and association with a WPA2 access point on 2.4 GHz,
twice in one boot. Also that day, joins on 2.4 GHz completed the WPA2 key
handshake: the connection was still reported after 75 s, and a second join in the
same boot worked. Data transfer, joining on 5 GHz (the access point tried offers
5 GHz only on a channel with radar detection), and a MantOS Wi-Fi network
adapter were not tested in those runs.

On 2026-12-30, the module on `4b739bf` loaded firmware from the RAM disk on
the real PC, scanned both bands, joined WPA2 and remained connected after 76 s.
It reported a wrong password and joined again with the correct one. After the
module was killed, the fallback loaded the firmware and scanned both bands;
an early scan request was rejected during startup, but a later scan and WPA2
join succeeded without a reboot or replug. A separate firmware-enabled build
of the same revision also scanned both bands and joined without `devices.yml`.
Ethernet remained connected. DHCP and IP over Wi-Fi were not tested and the
module did not have a data path in that tested revision.

A scan logs one line per band with the number of networks, and errors or
unexpected endings, but no network names or addresses. The station device is not
started before the scan. Eight transfers wait at the input endpoint: with only
one, a pause of 100 ms in the scan loop made the firmware stop a scan after a few
channels.

### Real-PC acceptance for the module

The earlier built-in driver scans and joins do not validate the module from
[#274](https://github.com/NeanderThaler/MantOS/pull/274). Coordinate the Real PC
slot on [#143](https://github.com/NeanderThaler/MantOS/issues/143) before access.
Use the agreed RAM-only test setup; do not install a kernel or write to the boot
medium. Keep wired Ethernet connected for the whole test.

1. Record the revision of the running test kernel and module. Build
   `kernel64_image` and `wifidriver_image` from that revision without embedding
   firmware. Put the `wifidriver` executable in both `wifi` slots and stage the
   configuration and locally verified firmware pair as above on the RAM disk.
   Start the test kernel with that RAM disk so it reads `devices.yml`. Confirm
   `module` lists `wifi` with a PID and `log` reports `wifi: firmware started`.
2. Run `wifi` in a text shell. Check `log` for `scan finished` on both band 0
   (2.4 GHz) and band 1 (5 GHz); finding the operating USB ID alone does not
   pass. Join a test WPA2 network and rerun `wifi` after at least 75 seconds:
   it should still report `Connected`. Use the hidden password prompt on the
   PC, not chat or logs.
3. Try a deliberately wrong password of valid length on the test network.
   Expect `wrong password`, then show that the correct password works again.
4. Use `module` to find the running `wifi` PID and `kill <pid>` to end it. Do not
   use `module stop wifi`: that disables automatic restart. Look for a fallback
   with a new PID and a fresh firmware-start log entry. Wait for its automatic
   scans to finish on both bands before requesting another scan: firmware start
   alone does not mean the module can accept a scan yet. Repeat scan and WPA2
   join without rebooting or replugging. If a replug is needed, record the
   recovery check as failed.
5. Separately check the built-in compatibility path on the same revision with
   a local firmware-enabled build and no `devices.yml`. Verify scan and join;
   do not count those results as module evidence.

Record the revision, band outcomes, hold duration, wrong-password response and
recovery result in [#221](https://github.com/NeanderThaler/MantOS/issues/221).
Do not post passwords, network names, addresses or firmware. Keep the built-in
driver until the real module scans, joins and recovers. A WPA2 join does not
prove DHCP or IP over Wi-Fi; those checks belong to the later adapter and data
path steps.

## Joining a network

`wifi` in a text shell lists the networks and asks for the name and password; the
[calls 84–87](syscalls.md) do the same for programs. A thread of the kernel owns
the firmware and keeps reading from the stick, also between requests.

A join starts the station device on the channel of the access point, adds it as a
peer, sends open system authentication and an association request with a WPA2
RSN element, and then describes the peer to the firmware and takes the device up.
This firmware has no management transmit command, so ath10k sends such frames
over HTT with the management transmit mode
([`ath10k_mac_tx_h_get_txpath`](https://github.com/torvalds/linux/blob/master/drivers/net/wireless/ath/ath10k/mac.c),
[`ath10k_htt_tx_hl`](https://github.com/torvalds/linux/blob/master/drivers/net/wireless/ath/ath10k/htt_tx.c)).
On 5 GHz, channels with radar detection (5250 to 5730 MHz) are only listened to.

Before the first message, the receive ring and the frame aggregation are
configured over HTT, as `ath10k_htt_setup` does. Received frames then arrive as
indications with a short descriptor, without a packet number.

The WPA2 handshake is the [shared supplicant](../kernel/shared/src/net/wpa.rs)
with a nonce from the processor's random source; without that source a join is
refused. Only frames of the joined access point are accepted. The status reports
`connected` once the pairwise and group keys are installed and the peer is
authorized. A change of the group key is answered while connected. A new
handshake of the pairwise key is not: it ends the connection. A connection which
the access point ends, or for which the firmware reports lost beacons, changes
the status to an error. These losses are covered by host tests only. A scan ends
the connection.

A successful start should report `QCA9377 Wi-Fi`, `wifi: firmware started` and
the scan result of each band. USB ID `057c:62ff` alone does not prove
that firmware started; the expected operating ID is `057c:8602`. `kernel reload`
changes RAM only and does not install the kernel on disk.

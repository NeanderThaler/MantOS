//! Data-only baseband and AGC profile for a normal RTL8188CUS USB dongle.
//!
//! All of these conditions are required; the profile is not a general
//! RTL8192C/RTL8192CU profile:
//! - `chip & R92C_CHIP_92C == 0` (RTL8188C, not RTL8192C).
//! - `board_type == R92C_BOARD_TYPE_DONGLE` (0), not HIGHPA (1) or MINICARD
//!   (2). `r92c_check_condition` therefore selects `R92C_COND_RTL8188CU`
//!   (0x02), not RTL8188RU, RTL8188CE, RTL8192CE, or RTL8192CU.
//! - One transmit chain and one receive chain. The common baseband tables are
//!   not chain-filtered, matching the upstream initialization sequence.
//!
//! USB ID `0bda:8176` alone does not establish these chip, board, or chain
//! properties. The caller must verify them from the device/ROM before using
//! this profile; unknown board selection is not resolved here.
//!
//! These are factual `(register, value)` tuples only. No register I/O is done.
//! The upstream sequence writes the baseband groups in the order below and
//! then writes every AGC value to `R92C_OFDM0_AGCRSSITABLE` (0x0c78), with a
//! 1 us delay after each write. Baseband/AGC delays are intentionally not
//! encoded here. MAC, calibration, antenna-selection, and high-PA variants are
//! excluded. The separate RF path-A table below has its own typed delay entries.
//!
//! Pinned sources (FreeBSD commit
//! `019bdd6673b625f2d1e5321897211b408ab02a5a`):
//! - `sys/dev/rtwn/rtl8192c/r92c_priv.h`: condition masks, shared baseband
//!   arrays, non-high-PA AGC values, and RF path-A arrays.
//! - `sys/dev/rtwn/rtl8192c/r92c_init.c`: condition selection, baseband/AGC
//!   write order and delay, and RF delay-marker handling.
//! - `sys/dev/rtwn/rtl8192c/usb/r92cu_priv.h`: USB baseband arrays and the
//!   RTL8188CU/related value variants.
//! - `sys/dev/rtwn/rtl8192c/usb/r92cu_attach.c`: USB profile and AGC selection.
//! - `sys/dev/rtwn/rtl8192c/usb/r92cu_init.c`: USB baseband initialization
//!   call context.
//! - `sys/dev/rtwn/rtl8192c/r92c_reg.h`: AGC register address.
//! - `sys/dev/rtwn/rtl8192c/r92c_rom_defs.h`: board-type values.
//!
//! Upstream copyright notices for the derived material:
//! - `r92c_priv.h`, `r92cu_priv.h`, and `r92c_rom_defs.h`:
//!   Copyright (c) 2010 Damien Bergamini <damien.bergamini@free.fr>
//!   Copyright (c) 2016 Andriy Voskoboinyk <avos@FreeBSD.org>
//! - `r92c_init.c` and `r92cu_init.c`:
//!   Copyright (c) 2010 Damien Bergamini <damien.bergamini@free.fr>
//!   Copyright (c) 2014 Kevin Lo <kevlo@FreeBSD.org>
//!   Copyright (c) 2015-2016 Andriy Voskoboinyk <avos@FreeBSD.org>
//! - `r92cu_attach.c`:
//!   Copyright (c) 2010 Damien Bergamini <damien.bergamini@free.fr>
//!   Copyright (c) 2014 Kevin Lo <kevlo@FreeBSD.org>
//!   Copyright (c) 2016 Andriy Voskoboinyk <avos@FreeBSD.org>
//! - `r92c_reg.h`:
//!   Copyright (c) 2010 Damien Bergamini <damien.bergamini@free.fr>
//!   Copyright (c) 2015 Stefan Sperling <stsp@openbsd.org>
//!   Copyright (c) 2015-2016 Andriy Voskoboinyk <avos@FreeBSD.org>
//!
//! ISC permission notice:
//! Permission to use, copy, modify, and distribute this software for any
//! purpose with or without fee is hereby granted, provided that the above
//! copyright notice and this permission notice appear in all copies.
//!
//! THE SOFTWARE IS PROVIDED "AS IS" AND THE AUTHOR DISCLAIMS ALL WARRANTIES
//! WITH REGARD TO THIS SOFTWARE INCLUDING ALL IMPLIED WARRANTIES OF
//! MERCHANTABILITY AND FITNESS. IN NO EVENT SHALL THE AUTHOR BE LIABLE FOR
//! ANY SPECIAL, DIRECT, INDIRECT, OR CONSEQUENTIAL DAMAGES OR ANY DAMAGES
//! WHATSOEVER RESULTING FROM LOSS OF USE, DATA OR PROFITS, WHETHER IN AN
//! ACTION OF CONTRACT, NEGLIGENCE OR OTHER TORTIOUS ACTION, ARISING OUT OF
//! OR IN CONNECTION WITH THE USE OR PERFORMANCE OF THIS SOFTWARE.

/// Baseband writes in upstream group order for the conditions above.
pub const BASEBAND_WRITES: &[(u16, u32)] = &[
    (0x0024, 0x0011800d),
    (0x0028, 0x00ffdb83),
    (0x0800, 0x80040000),
    (0x0804, 0x00000001),
    (0x0808, 0x0000fc00),
    (0x080c, 0x0000000a),
    (0x0810, 0x10005388),
    (0x0814, 0x020c3d10),
    (0x0818, 0x02200385),
    (0x081c, 0x00000000),
    (0x0820, 0x01000100),
    (0x0824, 0x00390004),
    (0x0828, 0x00000000),
    (0x082c, 0x00000000),
    (0x0830, 0x00000000),
    (0x0834, 0x00000000),
    (0x0838, 0x00000000),
    (0x083c, 0x00000000),
    (0x0840, 0x00010000),
    (0x0844, 0x00000000),
    (0x0848, 0x00000000),
    (0x084c, 0x00000000),
    (0x0850, 0x00000000),
    (0x0854, 0x00000000),
    (0x0858, 0x569a569a),
    (0x085c, 0x001b25a4),
    (0x0860, 0x66e60230),
    (0x0864, 0x061f0130),
    (0x0868, 0x00000000),
    (0x086c, 0x32323200),
    (0x0870, 0x07000700),
    (0x0874, 0x22004000),
    (0x0878, 0x00000808),
    (0x087c, 0x00000000),
    (0x0880, 0xc0083070),
    (0x0884, 0x000004d5),
    (0x0888, 0x00000000),
    (0x088c, 0xccc000c0),
    (0x0890, 0x00000800),
    (0x0894, 0xfffffffe),
    (0x0898, 0x40302010),
    (0x089c, 0x00706050),
    (0x0900, 0x00000000),
    (0x0904, 0x00000023),
    (0x0908, 0x00000000),
    (0x090c, 0x81121111),
    (0x0a00, 0x00d047c8),
    (0x0a04, 0x80ff000c),
    (0x0a08, 0x8c838300),
    (0x0a0c, 0x2e68120f),
    (0x0a10, 0x9500bb78),
    (0x0a14, 0x11144028),
    (0x0a18, 0x00881117),
    (0x0a1c, 0x89140f00),
    (0x0a20, 0x1a1b0000),
    (0x0a24, 0x090e1317),
    (0x0a28, 0x00000204),
    (0x0a2c, 0x00d30000),
    (0x0a70, 0x101fbf00),
    (0x0a74, 0x00000007),
    (0x0c00, 0x48071d40),
    (0x0c04, 0x03a05611),
    (0x0c08, 0x000000e4),
    (0x0c0c, 0x6c6c6c6c),
    (0x0c10, 0x08800000),
    (0x0c14, 0x40000100),
    (0x0c18, 0x08800000),
    (0x0c1c, 0x40000100),
    (0x0c20, 0x00000000),
    (0x0c24, 0x00000000),
    (0x0c28, 0x00000000),
    (0x0c2c, 0x00000000),
    (0x0c30, 0x69e9ac44),
    (0x0c34, 0x469652cf),
    (0x0c38, 0x49795994),
    (0x0c3c, 0x0a97971c),
    (0x0c40, 0x1f7c403f),
    (0x0c44, 0x000100b7),
    (0x0c48, 0xec020107),
    (0x0c4c, 0x007f037f),
    (0x0c50, 0x6954341e),
    (0x0c54, 0x43bc0094),
    (0x0c58, 0x6954341e),
    (0x0c5c, 0x433c0094),
    (0x0c60, 0x00000000),
    (0x0c64, 0x5116848b),
    (0x0c68, 0x47c00bff),
    (0x0c6c, 0x00000036),
    (0x0c70, 0x2c7f000d),
    (0x0c74, 0x018610db),
    (0x0c78, 0x0000001f),
    (0x0c7c, 0x00b91612),
    (0x0c80, 0x40000100),
    (0x0c84, 0x20f60000),
    (0x0c88, 0x40000100),
    (0x0c8c, 0x20200000),
    (0x0c90, 0x00121820),
    (0x0c94, 0x00000000),
    (0x0c98, 0x00121820),
    (0x0c9c, 0x00007f7f),
    (0x0ca0, 0x00000000),
    (0x0ca4, 0x00000080),
    (0x0ca8, 0x00000000),
    (0x0cac, 0x00000000),
    (0x0cb0, 0x00000000),
    (0x0cb4, 0x00000000),
    (0x0cb8, 0x00000000),
    (0x0cbc, 0x28000000),
    (0x0cc0, 0x00000000),
    (0x0cc4, 0x00000000),
    (0x0cc8, 0x00000000),
    (0x0ccc, 0x00000000),
    (0x0cd0, 0x00000000),
    (0x0cd4, 0x00000000),
    (0x0cd8, 0x64b22427),
    (0x0cdc, 0x00766932),
    (0x0ce0, 0x00222222),
    (0x0ce4, 0x00000000),
    (0x0ce8, 0x37644302),
    (0x0cec, 0x2f97d40c),
    (0x0d00, 0x00080740),
    (0x0d04, 0x00020401),
    (0x0d08, 0x0000907f),
    (0x0d0c, 0x20010201),
    (0x0d10, 0xa0633333),
    (0x0d14, 0x3333bc43),
    (0x0d18, 0x7a8f5b6b),
    (0x0d2c, 0xcc979975),
    (0x0d30, 0x00000000),
    (0x0d34, 0x80608000),
    (0x0d38, 0x00000000),
    (0x0d3c, 0x00027293),
    (0x0d40, 0x00000000),
    (0x0d44, 0x00000000),
    (0x0d48, 0x00000000),
    (0x0d4c, 0x00000000),
    (0x0d50, 0x6437140a),
    (0x0d54, 0x00000000),
    (0x0d58, 0x00000000),
    (0x0d5c, 0x30032064),
    (0x0d60, 0x4653de68),
    (0x0d64, 0x04518a3c),
    (0x0d68, 0x00002101),
    (0x0d6c, 0x2a201c16),
    (0x0d70, 0x1812362e),
    (0x0d74, 0x322c2220),
    (0x0d78, 0x000e3c24),
    (0x0e00, 0x2a2a2a2a),
    (0x0e04, 0x2a2a2a2a),
    (0x0e08, 0x03902a2a),
    (0x0e10, 0x2a2a2a2a),
    (0x0e14, 0x2a2a2a2a),
    (0x0e18, 0x2a2a2a2a),
    (0x0e1c, 0x2a2a2a2a),
    (0x0e28, 0x00000000),
    (0x0e30, 0x1000dc1f),
    (0x0e34, 0x10008c1f),
    (0x0e38, 0x02140102),
    (0x0e3c, 0x681604c2),
    (0x0e40, 0x01007c00),
    (0x0e44, 0x01004800),
    (0x0e48, 0xfb000000),
    (0x0e4c, 0x000028d1),
    (0x0e50, 0x1000dc1f),
    (0x0e54, 0x10008c1f),
    (0x0e58, 0x02140102),
    (0x0e5c, 0x28160d05),
    (0x0e60, 0x00000008),
    (0x0e68, 0x001b25a4),
    (0x0e6c, 0x631b25a0),
    (0x0e70, 0x631b25a0),
    (0x0e74, 0x081b25a0),
    (0x0e78, 0x081b25a0),
    (0x0e7c, 0x081b25a0),
    (0x0e80, 0x081b25a0),
    (0x0e84, 0x631b25a0),
    (0x0e88, 0x081b25a0),
    (0x0e8c, 0x631b25a0),
    (0x0ed0, 0x631b25a0),
    (0x0ed4, 0x631b25a0),
    (0x0ed8, 0x631b25a0),
    (0x0edc, 0x001b25a0),
    (0x0ee0, 0x001b25a0),
    (0x0eec, 0x6b1b25a0),
    (0x0f14, 0x00000003),
    (0x0f4c, 0x00000000),
    (0x0f00, 0x00000300),
];

/// Non-high-PA AGC values, each written to register 0x0c78 in this order.
pub const AGC_WRITES: &[(u16, u32)] = &[
    (0x0c78, 0x7b000001),
    (0x0c78, 0x7b010001),
    (0x0c78, 0x7b020001),
    (0x0c78, 0x7b030001),
    (0x0c78, 0x7b040001),
    (0x0c78, 0x7b050001),
    (0x0c78, 0x7a060001),
    (0x0c78, 0x79070001),
    (0x0c78, 0x78080001),
    (0x0c78, 0x77090001),
    (0x0c78, 0x760a0001),
    (0x0c78, 0x750b0001),
    (0x0c78, 0x740c0001),
    (0x0c78, 0x730d0001),
    (0x0c78, 0x720e0001),
    (0x0c78, 0x710f0001),
    (0x0c78, 0x70100001),
    (0x0c78, 0x6f110001),
    (0x0c78, 0x6e120001),
    (0x0c78, 0x6d130001),
    (0x0c78, 0x6c140001),
    (0x0c78, 0x6b150001),
    (0x0c78, 0x6a160001),
    (0x0c78, 0x69170001),
    (0x0c78, 0x68180001),
    (0x0c78, 0x67190001),
    (0x0c78, 0x661a0001),
    (0x0c78, 0x651b0001),
    (0x0c78, 0x641c0001),
    (0x0c78, 0x631d0001),
    (0x0c78, 0x621e0001),
    (0x0c78, 0x611f0001),
    (0x0c78, 0x60200001),
    (0x0c78, 0x49210001),
    (0x0c78, 0x48220001),
    (0x0c78, 0x47230001),
    (0x0c78, 0x46240001),
    (0x0c78, 0x45250001),
    (0x0c78, 0x44260001),
    (0x0c78, 0x43270001),
    (0x0c78, 0x42280001),
    (0x0c78, 0x41290001),
    (0x0c78, 0x402a0001),
    (0x0c78, 0x262b0001),
    (0x0c78, 0x252c0001),
    (0x0c78, 0x242d0001),
    (0x0c78, 0x232e0001),
    (0x0c78, 0x222f0001),
    (0x0c78, 0x21300001),
    (0x0c78, 0x20310001),
    (0x0c78, 0x06320001),
    (0x0c78, 0x05330001),
    (0x0c78, 0x04340001),
    (0x0c78, 0x03350001),
    (0x0c78, 0x02360001),
    (0x0c78, 0x01370001),
    (0x0c78, 0x00380001),
    (0x0c78, 0x00390001),
    (0x0c78, 0x003a0001),
    (0x0c78, 0x003b0001),
    (0x0c78, 0x003c0001),
    (0x0c78, 0x003d0001),
    (0x0c78, 0x003e0001),
    (0x0c78, 0x003f0001),
    (0x0c78, 0x7b400001),
    (0x0c78, 0x7b410001),
    (0x0c78, 0x7b420001),
    (0x0c78, 0x7b430001),
    (0x0c78, 0x7b440001),
    (0x0c78, 0x7b450001),
    (0x0c78, 0x7a460001),
    (0x0c78, 0x79470001),
    (0x0c78, 0x78480001),
    (0x0c78, 0x77490001),
    (0x0c78, 0x764a0001),
    (0x0c78, 0x754b0001),
    (0x0c78, 0x744c0001),
    (0x0c78, 0x734d0001),
    (0x0c78, 0x724e0001),
    (0x0c78, 0x714f0001),
    (0x0c78, 0x70500001),
    (0x0c78, 0x6f510001),
    (0x0c78, 0x6e520001),
    (0x0c78, 0x6d530001),
    (0x0c78, 0x6c540001),
    (0x0c78, 0x6b550001),
    (0x0c78, 0x6a560001),
    (0x0c78, 0x69570001),
    (0x0c78, 0x68580001),
    (0x0c78, 0x67590001),
    (0x0c78, 0x665a0001),
    (0x0c78, 0x655b0001),
    (0x0c78, 0x645c0001),
    (0x0c78, 0x635d0001),
    (0x0c78, 0x625e0001),
    (0x0c78, 0x615f0001),
    (0x0c78, 0x60600001),
    (0x0c78, 0x49610001),
    (0x0c78, 0x48620001),
    (0x0c78, 0x47630001),
    (0x0c78, 0x46640001),
    (0x0c78, 0x45650001),
    (0x0c78, 0x44660001),
    (0x0c78, 0x43670001),
    (0x0c78, 0x42680001),
    (0x0c78, 0x41690001),
    (0x0c78, 0x406a0001),
    (0x0c78, 0x266b0001),
    (0x0c78, 0x256c0001),
    (0x0c78, 0x246d0001),
    (0x0c78, 0x236e0001),
    (0x0c78, 0x226f0001),
    (0x0c78, 0x21700001),
    (0x0c78, 0x20710001),
    (0x0c78, 0x06720001),
    (0x0c78, 0x05730001),
    (0x0c78, 0x04740001),
    (0x0c78, 0x03750001),
    (0x0c78, 0x02760001),
    (0x0c78, 0x01770001),
    (0x0c78, 0x00780001),
    (0x0c78, 0x00790001),
    (0x0c78, 0x007a0001),
    (0x0c78, 0x007b0001),
    (0x0c78, 0x007c0001),
    (0x0c78, 0x007d0001),
    (0x0c78, 0x007e0001),
    (0x0c78, 0x007f0001),
    (0x0c78, 0x3800001e),
    (0x0c78, 0x3801001e),
    (0x0c78, 0x3802001e),
    (0x0c78, 0x3803001e),
    (0x0c78, 0x3804001e),
    (0x0c78, 0x3805001e),
    (0x0c78, 0x3806001e),
    (0x0c78, 0x3807001e),
    (0x0c78, 0x3808001e),
    (0x0c78, 0x3c09001e),
    (0x0c78, 0x3e0a001e),
    (0x0c78, 0x400b001e),
    (0x0c78, 0x440c001e),
    (0x0c78, 0x480d001e),
    (0x0c78, 0x4c0e001e),
    (0x0c78, 0x500f001e),
    (0x0c78, 0x5210001e),
    (0x0c78, 0x5611001e),
    (0x0c78, 0x5a12001e),
    (0x0c78, 0x5e13001e),
    (0x0c78, 0x6014001e),
    (0x0c78, 0x6015001e),
    (0x0c78, 0x6016001e),
    (0x0c78, 0x6217001e),
    (0x0c78, 0x6218001e),
    (0x0c78, 0x6219001e),
    (0x0c78, 0x621a001e),
    (0x0c78, 0x621b001e),
    (0x0c78, 0x621c001e),
    (0x0c78, 0x621d001e),
    (0x0c78, 0x621e001e),
    (0x0c78, 0x621f001e),
];

/// One RF path-A operation. `DelayUs` is a delay in microseconds, not an RF
/// register write. The same chip/board/chain conditions as above apply: chain 0
/// only, non-RTL8192C, DONGLE rather than HIGHPA/MINICARD, and one TX/RX chain.
/// The RTL8188CU fallback value arrays are used; other board variants are not
/// covered.
use crate::rf_init::Entry as RfPathAEntry;

/// RF chain/path A (chain 0), in the six upstream programming-group order.
/// Four raw `0xfe` markers are delays; they are not RF addresses. All actual
/// write addresses are at most 0x2c. Upstream also delays 1 us after each
/// actual RF write; that common delay is not duplicated in these entries.
/// RF_ENV setup, calibration, and PA bias are separate operations and are not
/// included in this table.
pub const RF_PATH_A: &[RfPathAEntry] = &[
    RfPathAEntry::Write(0x00, 0x30159),
    RfPathAEntry::Write(0x01, 0x31284),
    RfPathAEntry::Write(0x02, 0x98000),
    RfPathAEntry::Write(0x03, 0x18c63),
    RfPathAEntry::Write(0x04, 0x210e7),
    RfPathAEntry::Write(0x09, 0x2044f),
    RfPathAEntry::Write(0x0a, 0x1adb1),
    RfPathAEntry::Write(0x0b, 0x54867),
    RfPathAEntry::Write(0x0c, 0x8992e),
    RfPathAEntry::Write(0x0d, 0x0e52c),
    RfPathAEntry::Write(0x0e, 0x39ce7),
    RfPathAEntry::Write(0x0f, 0x00451),
    RfPathAEntry::Write(0x19, 0x00000),
    RfPathAEntry::Write(0x1a, 0x10255),
    RfPathAEntry::Write(0x1b, 0x60a00),
    RfPathAEntry::Write(0x1c, 0xfc378),
    RfPathAEntry::Write(0x1d, 0xa1250),
    RfPathAEntry::Write(0x1e, 0x4445f),
    RfPathAEntry::Write(0x1f, 0x80001),
    RfPathAEntry::Write(0x20, 0x0b614),
    RfPathAEntry::Write(0x21, 0x6c000),
    RfPathAEntry::Write(0x22, 0x00000),
    RfPathAEntry::Write(0x23, 0x01558),
    RfPathAEntry::Write(0x24, 0x00060),
    RfPathAEntry::Write(0x25, 0x00483),
    RfPathAEntry::Write(0x26, 0x4f000),
    RfPathAEntry::Write(0x27, 0xec7d9),
    RfPathAEntry::Write(0x28, 0x577c0),
    RfPathAEntry::Write(0x29, 0x04783),
    RfPathAEntry::Write(0x2a, 0x00001),
    RfPathAEntry::Write(0x2b, 0x21334),
    RfPathAEntry::Write(0x2a, 0x00000),
    RfPathAEntry::Write(0x2b, 0x00054),
    RfPathAEntry::Write(0x2a, 0x00001),
    RfPathAEntry::Write(0x2b, 0x00808),
    RfPathAEntry::Write(0x2b, 0x53333),
    RfPathAEntry::Write(0x2c, 0x0000c),
    RfPathAEntry::Write(0x2a, 0x00002),
    RfPathAEntry::Write(0x2b, 0x00808),
    RfPathAEntry::Write(0x2b, 0x5b333),
    RfPathAEntry::Write(0x2c, 0x0000d),
    RfPathAEntry::Write(0x2a, 0x00003),
    RfPathAEntry::Write(0x2b, 0x00808),
    RfPathAEntry::Write(0x2b, 0x63333),
    RfPathAEntry::Write(0x2c, 0x0000d),
    RfPathAEntry::Write(0x2a, 0x00004),
    RfPathAEntry::Write(0x2b, 0x00808),
    RfPathAEntry::Write(0x2b, 0x6b333),
    RfPathAEntry::Write(0x2c, 0x0000d),
    RfPathAEntry::Write(0x2a, 0x00005),
    RfPathAEntry::Write(0x2b, 0x00808),
    RfPathAEntry::Write(0x2b, 0x73333),
    RfPathAEntry::Write(0x2c, 0x0000d),
    RfPathAEntry::Write(0x2a, 0x00006),
    RfPathAEntry::Write(0x2b, 0x00709),
    RfPathAEntry::Write(0x2b, 0x5b333),
    RfPathAEntry::Write(0x2c, 0x0000d),
    RfPathAEntry::Write(0x2a, 0x00007),
    RfPathAEntry::Write(0x2b, 0x00709),
    RfPathAEntry::Write(0x2b, 0x63333),
    RfPathAEntry::Write(0x2c, 0x0000d),
    RfPathAEntry::Write(0x2a, 0x00008),
    RfPathAEntry::Write(0x2b, 0x0060a),
    RfPathAEntry::Write(0x2b, 0x4b333),
    RfPathAEntry::Write(0x2c, 0x0000d),
    RfPathAEntry::Write(0x2a, 0x00009),
    RfPathAEntry::Write(0x2b, 0x0060a),
    RfPathAEntry::Write(0x2b, 0x53333),
    RfPathAEntry::Write(0x2c, 0x0000d),
    RfPathAEntry::Write(0x2a, 0x0000a),
    RfPathAEntry::Write(0x2b, 0x0060a),
    RfPathAEntry::Write(0x2b, 0x5b333),
    RfPathAEntry::Write(0x2c, 0x0000d),
    RfPathAEntry::Write(0x2a, 0x0000b),
    RfPathAEntry::Write(0x2b, 0x0060a),
    RfPathAEntry::Write(0x2b, 0x63333),
    RfPathAEntry::Write(0x2c, 0x0000d),
    RfPathAEntry::Write(0x2a, 0x0000c),
    RfPathAEntry::Write(0x2b, 0x0060a),
    RfPathAEntry::Write(0x2b, 0x6b333),
    RfPathAEntry::Write(0x2c, 0x0000d),
    RfPathAEntry::Write(0x2a, 0x0000d),
    RfPathAEntry::Write(0x2b, 0x0060a),
    RfPathAEntry::Write(0x2b, 0x73333),
    RfPathAEntry::Write(0x2c, 0x0000d),
    RfPathAEntry::Write(0x2a, 0x0000e),
    RfPathAEntry::Write(0x2b, 0x0050b),
    RfPathAEntry::Write(0x2b, 0x66666),
    RfPathAEntry::Write(0x2c, 0x0001a),
    RfPathAEntry::Write(0x2a, 0xe0000),
    RfPathAEntry::Write(0x10, 0x4000f),
    RfPathAEntry::Write(0x11, 0xe31fc),
    RfPathAEntry::Write(0x10, 0x6000f),
    RfPathAEntry::Write(0x11, 0xff9f8),
    RfPathAEntry::Write(0x10, 0x2000f),
    RfPathAEntry::Write(0x11, 0x203f9),
    RfPathAEntry::Write(0x10, 0x3000f),
    RfPathAEntry::Write(0x11, 0xff500),
    RfPathAEntry::Write(0x10, 0x00000),
    RfPathAEntry::Write(0x11, 0x00000),
    RfPathAEntry::Write(0x10, 0x8000f),
    RfPathAEntry::Write(0x11, 0x3f100),
    RfPathAEntry::Write(0x10, 0x9000f),
    RfPathAEntry::Write(0x11, 0x23100),
    RfPathAEntry::Write(0x12, 0x32000),
    RfPathAEntry::Write(0x12, 0x71000),
    RfPathAEntry::Write(0x12, 0xb0000),
    RfPathAEntry::Write(0x12, 0xfc000),
    RfPathAEntry::Write(0x13, 0x287b3),
    RfPathAEntry::Write(0x13, 0x244b7),
    RfPathAEntry::Write(0x13, 0x204ab),
    RfPathAEntry::Write(0x13, 0x1c49f),
    RfPathAEntry::Write(0x13, 0x18493),
    RfPathAEntry::Write(0x13, 0x1429b),
    RfPathAEntry::Write(0x13, 0x10299),
    RfPathAEntry::Write(0x13, 0x0c29c),
    RfPathAEntry::Write(0x13, 0x081a0),
    RfPathAEntry::Write(0x13, 0x040ac),
    RfPathAEntry::Write(0x13, 0x00020),
    RfPathAEntry::Write(0x14, 0x1944c),
    RfPathAEntry::Write(0x14, 0x59444),
    RfPathAEntry::Write(0x14, 0x9944c),
    RfPathAEntry::Write(0x14, 0xd9444),
    RfPathAEntry::Write(0x15, 0x0f405),
    RfPathAEntry::Write(0x15, 0x4f405),
    RfPathAEntry::Write(0x15, 0x8f405),
    RfPathAEntry::Write(0x15, 0xcf405),
    RfPathAEntry::Write(0x16, 0xe0330),
    RfPathAEntry::Write(0x16, 0xa0330),
    RfPathAEntry::Write(0x16, 0x60330),
    RfPathAEntry::Write(0x16, 0x20330),
    RfPathAEntry::Write(0x00, 0x10159),
    RfPathAEntry::Write(0x18, 0x0f401),
    RfPathAEntry::DelayUs(50000),
    RfPathAEntry::DelayUs(50000),
    RfPathAEntry::Write(0x1f, 0x80003),
    RfPathAEntry::DelayUs(50000),
    RfPathAEntry::DelayUs(50000),
    RfPathAEntry::Write(0x1e, 0x44457),
    RfPathAEntry::Write(0x1f, 0x80000),
    RfPathAEntry::Write(0x00, 0x30159),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn baseband_groups_have_the_upstream_lengths_and_order() {
        assert_eq!(BASEBAND_WRITES.len(), 187);
        assert_eq!(BASEBAND_WRITES[0], (0x0024, 0x0011800d));
        assert_eq!(BASEBAND_WRITES[88], (0x0c70, 0x2c7f000d));
        assert_eq!(BASEBAND_WRITES[89], (0x0c74, 0x018610db));
        assert_eq!(BASEBAND_WRITES[94], (0x0c88, 0x40000100));
        assert_eq!(BASEBAND_WRITES[95], (0x0c8c, 0x20200000));
        assert_eq!(BASEBAND_WRITES[120], (0x0d00, 0x00080740));
        assert_eq!(BASEBAND_WRITES[121], (0x0d04, 0x00020401));
        assert_eq!(BASEBAND_WRITES[122], (0x0d08, 0x0000907f));
        assert_eq!(BASEBAND_WRITES[166], (0x0e5c, 0x28160d05));
        assert_eq!(BASEBAND_WRITES[167], (0x0e60, 0x00000008));
        assert_eq!(BASEBAND_WRITES[186], (0x0f00, 0x00000300));
    }

    #[test]
    fn baseband_uses_rtl8188cu_not_92c_or_high_pa_values() {
        assert_eq!(BASEBAND_WRITES[2], (0x0800, 0x80040000));
        assert_eq!(BASEBAND_WRITES[89], (0x0c74, 0x018610db));
        assert_eq!(BASEBAND_WRITES[121], (0x0d04, 0x00020401));
        assert_eq!(BASEBAND_WRITES[167], (0x0e60, 0x00000008));
    }

    #[test]
    fn agc_is_the_non_high_pa_table_at_the_named_register() {
        assert_eq!(AGC_WRITES.len(), 160);
        assert!(AGC_WRITES.iter().all(|&(register, _)| register == 0x0c78));
        assert_eq!(AGC_WRITES[0], (0x0c78, 0x7b000001));
        assert_eq!(AGC_WRITES[6], (0x0c78, 0x7a060001));
        assert_eq!(AGC_WRITES[159], (0x0c78, 0x621f001e));
    }

    #[test]
    fn rf_path_a_has_137_writes_four_delays_and_no_large_rf_address() {
        assert_eq!(RF_PATH_A.len(), 141);
        assert_eq!(
            RF_PATH_A
                .iter()
                .filter(|entry| matches!(entry, RfPathAEntry::Write(..)))
                .count(),
            137
        );
        let mut delays = RF_PATH_A.iter().filter_map(|entry| match entry {
            RfPathAEntry::DelayUs(us) => Some(*us),
            RfPathAEntry::Write(..) => None,
        });
        for _ in 0..4 {
            assert_eq!(delays.next(), Some(50000));
        }
        assert_eq!(delays.next(), None);
        assert!(RF_PATH_A.iter().all(|entry| match entry {
            RfPathAEntry::Write(register, _) => *register <= 0x3f,
            RfPathAEntry::DelayUs(..) => true,
        }));
        assert_eq!(RF_PATH_A[140], RfPathAEntry::Write(0x00, 0x30159));
    }

    #[test]
    fn rf_path_a_uses_the_rtl8188cu_variants() {
        assert_eq!(RF_PATH_A[6], RfPathAEntry::Write(0x0a, 0x1adb1));
        assert_eq!(RF_PATH_A[25], RfPathAEntry::Write(0x26, 0x4f000));
        assert_eq!(RF_PATH_A[108], RfPathAEntry::Write(0x13, 0x287b3));
        assert_eq!(RF_PATH_A[123], RfPathAEntry::Write(0x15, 0x0f405));
    }
}

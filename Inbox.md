# Inbox

Stand: 2026-12-25

## Vorhandener PC-Stick: D-Link AX9U / Realtek RTL8851BU

- Windows erkennt ein USB-Verbundgerät mit der ID `2001:332a` und den Schnittstellen Bluetooth (`MI_00`) und WLAN (`MI_02`).
- Der WLAN-Treiber ist `RTL8851bu.ndi.NT`; die Busbeschreibung lautet `802.11ax WLAN Adapter`.
- Der Adapter ist daher **kein QCA9377** und nicht direkt für den Port aus #176 geeignet. Realtek und QCA9377 werden in getrennten Branches vorbereitet.
- Ein QEMU-Test ohne physischen Stick bootete den QCA-Branch erfolgreich. Der xHCI-Controller und virtuelle USB-Tastatur/Maus wurden enumeriert; `wifi` meldete ohne Gerät `Transport(Disconnected)`. Ein physischer RTL8851BU-Test steht noch aus.
- USB/IP-Passthrough wurde nicht eingerichtet, weil dafür Administratorrechte erforderlich sind. Der Stick bleibt deshalb für einen späteren PC-/Hardware-Test relevant.

### Linux-Referenz und Minimalumfang

Geprüft gegen Linux `a79543c10b2022bbe6bc557a4c2f945f3b959e9e` und linux-firmware `6569e83cfaab540272bc7ae4a28957a00e9f8d1a`:

- [rtw8851bu.c](https://github.com/torvalds/linux/blob/a79543c10b2022bbe6bc557a4c2f945f3b959e9e/drivers/net/wireless/realtek/rtw89/rtw8851bu.c) nennt `2001:332a` ausdrücklich als **D-Link AX9U rev. A1** und bindet ihn an `rtw8851b_chip_info`.
- [usb.c](https://github.com/torvalds/linux/blob/a79543c10b2022bbe6bc557a4c2f945f3b959e9e/drivers/net/wireless/realtek/rtw89/usb.c) entdeckt Bulk-Endpoints dynamisch: höchstens neun Endpoints, zwei Bulk-IN und sieben Bulk-OUT; mindestens je eine Richtung ist erforderlich. Vendor-Control verwendet Request `0x05`, Read `0xc0` und Write `0x40`.
- RX verwendet 20.480-Byte-Puffer und acht RX-Control-Blöcke. Die tatsächlichen Endpoints und die USB-Geschwindigkeit des AX9U müssen per Deskriptor/`usbmon` verifiziert werden.
- Firmware ist `rtw89/rtw8851b_fw-1.bin` (Format 1) beziehungsweise `rtw89/rtw8851b_fw.bin` (Format 0). Es werden keine Firmware-Binärdateien ins Repository aufgenommen.
- MAC-Adresse, Firmware-Upload, Scan, Association, WPA2/CCMP und TX/RX sind separate Stufen. Ein USB-Probe allein ist noch kein nutzbares WLAN.

| Stufe | Planungsaufwand |
| --- | ---: |
| USB-/Chip-Probe, Firmware und MAC | 3–6 Personenwochen |
| Zusätzlich 2,4-GHz-Scan, WPA2/CCMP und Basis-TX/RX | 10–16 Personenwochen insgesamt |
| Zusätzlich DHCP und Netzwerk/Einstellungen | 12–20 Personenwochen insgesamt |

Falls die asynchrone xHCI-/Multi-Endpoint-USB-Grundlage erst noch erstellt werden muss, kommen etwa 5–10 Personenwochen hinzu. Das sind Planungswerte ohne Hardware-Referenzlogs, keine Zusicherung.

Der Realtek-Branch ist `agent/realtek-rtl8851bu-usb`; QCA9377 bleibt separat auf `agent/issue-176-qca9377-usb`.

## Realtek-Rust-Port: aktueller Stand

- `kernel/x64/src/drivers/rtl8851bu/` enthält hardwareunabhängige Module für Vendor-Setup-Pakete, USB-Deskriptoren, Firmware-Kandidaten und Gerätedaten. Der Deskriptor-Parser wählt die Vendor-Schnittstelle `ff/ff/ff` auch in einem Bluetooth-/WLAN-Verbundgerät aus.
- `kernel/x64/src/drivers/xhci.rs` konfiguriert die dynamisch gefundenen Bulk-Endpoints, stellt synchronisierte Vendor-Control- und Bulk-IN/OUT-Transfers bereit und verwendet für die 20.480-Byte-RX/TX-Puffer passende DMA-Blöcke. Die Transferfolge ist gegen gleichzeitige Timer-/Storage-Zugriffe abgesichert.
- `wifi` führt derzeit nur einen Endpoint-Probe aus. Es lädt keine Firmware, sendet keine erfundenen Registerkommandos und meldet kein erfolgreiches WLAN. Firmware-Upload, Chip-Initialisierung, MAC, Scan, Association, WPA2 und Datenverkehr bleiben offene Implementierungsschritte.
- Validiert mit `bash tools/run_tests.sh unit pc-build`: alle Unit- und PC-Build-Tests waren erfolgreich. Nach den finalen ID-/Pufferanpassungen waren zusätzlich die gezielten x64-Tests (100 + 1 + 8) und `make kernel64_image` erfolgreich.
- QEMU mit virtuellen USB-Tastatur-/Mausgeräten: beide HID-Geräte wurden enumeriert; `wifi` meldete ohne physischen Stick erwartungsgemäß `Transport(Disconnected)`. Ein Test mit dem physischen D-Link-Stick steht noch aus.

## #176: PC-WLAN mit USB-Stick (QCA9377)

### Geprüfte Quellen

- [Issue #176](https://github.com/NeanderThaler/MantOS/issues/176)
- [Rea-PC08/ath10k-qca9377-usb](https://github.com/Rea-PC08/ath10k-qca9377-usb), insbesondere [README](https://github.com/Rea-PC08/ath10k-qca9377-usb/blob/main/README.md) und [Patch](https://github.com/Rea-PC08/ath10k-qca9377-usb/blob/main/patches/0001-ath10k-usb-make-QCA9377-USB-work.patch)
- [Linux ath10k core.c](https://github.com/torvalds/linux/blob/master/drivers/net/wireless/ath/ath10k/core.c)
- [Firmware-Lizenz](https://github.com/erstrom/ath10k-firmware/blob/usb/LICENSE.qca_firmware)

### Erkenntnisse zum Quellcode

- Der vollständige `ath10k`-Treiber umfasst in der geprüften Version 62 C/H-Dateien mit etwa 72.425 Zeilen. Nicht alle Bereiche werden für MantOS benötigt.
- Der USB-Patch ist etwa 5.853 Bytes groß. Er enthält vier Änderungen:
  1. Hardwareeintrag für QCA9377 hw1.1 per USB.
  2. Firmware nach der BMI-Initialisierung weiterlaufen lassen (`start_once`).
  3. TX-Abschluss lokal beim USB-Transfer.
  4. HTC-Credit-Flow auf dem HTT-Datenendpunkt deaktivieren.
- Der Patch baut auf dem vorhandenen Linux-Treiber auf. Der relevante Kern umfasst grob 24.000 Zeilen in USB/HIF, BMI, HTC, WMI/HTT und Core; das ist keine 1:1-Portieranleitung, sondern zeigt den Umfang der Protokollschichten.
- Der USB-Teil verwendet feste Endpunkte `0x81`–`0x84` und `0x01`–`0x04`, 32 RX-/TX-Transfers, 4096-Byte-RX-Puffer sowie Vendor-Control-Befehle für BMI und Diagnose.
- Das Tablet-WLAN im MantOS-`master` ist für einen BCM4354 per SDIO ausgelegt. Der Treiber ist für QCA9377 per USB nicht wiederverwendbar; höchstens die generische WPA-/Ethernet-Schicht kann gemeinsam genutzt werden.

### Lizenz

- Der `ath10k`-Treiber ist ISC-lizenziert; Copyright- und Lizenzhinweise müssen erhalten bleiben.
- Firmware und Boarddaten stehen unter eigenen Qualcomm-Bedingungen. Binäre, unveränderte Weitergabe ist mit Copyright-, Lizenz- und Disclaimer-Hinweisen erlaubt; Reverse Engineering ist ausgeschlossen. Firmware-Dateien daher nicht ungeprüft in das Repository aufnehmen.

### Minimalaufwand für nutzbares 2,4-GHz-WLAN

Minimales Ziel: ein bekanntes WPA2-Netz auf 2,4 GHz verwenden; kein Roaming, keine 5-GHz-Optimierung, keine Energieverwaltung und keine allgemeinen Regulatory-Funktionen. Die Beschränkung auf 2,4 GHz spart vor allem Kanal- und Regulatory-Code; BMI, HTC, WMI und HTT werden weiterhin benötigt.

Diese Schätzung setzt voraus, dass der Stick mit dem gepatchten Linux-Treiber funktioniert, Firmware-/Boarddaten und Linux-Referenzlogs vorliegen und #151 bereits asynchronous Vendor-Control- sowie Bulk-IN/OUT-Transfers bietet.

| Stufe | Enthalten | Minimalaufwand |
| --- | --- | --- |
| Firmware starten und Scan | USB-Endpunkte, BMI/Firmware-Upload, HTC/WMI-Attach, Scan nur 2,4 GHz | 3–5 Personenwochen |
| WPA2-Verbindung und Datenpfad | zusätzlich Join/Schlüsselinstallation, HTT-TX/RX und Ethernet-Frames | insgesamt 6–9 Personenwochen |
| Nutzbarer Netzwerkadapter | zusätzlich DHCP und Integration in Netzwerk/Einstellungen | insgesamt 7–11 Personenwochen |

Für einen Entwickler in Vollzeit entsprechen die 7–11 Personenwochen etwa 7–11 Kalenderwochen plus Hardware-Wartezeiten. Fehlen die Linux-Referenz oder die xHCI-Transfers, kommen zusätzlicher Debugging- und Implementierungsaufwand hinzu; dann ist der Zeitplan unsicherer. Eine Schätzung deutlich unter vier Wochen wäre ohne Stick-Logs nicht begründbar.

### Offene Punkte / nächste Schritte

1. Zuerst den gepatchten Treiber mit dem konkreten AVM-Stick `057c:8602` unter Linux testen; falls das nicht funktioniert, gemäß #176 stoppen und neu entscheiden.
2. USB-Traffic und Treiberlog als Referenz aufzeichnen.
3. Firmware-/Boardversion und WMI-/HTT-Dialekt verifizieren. Issue und Patch nennen teilweise `hw1.0` beziehungsweise `hw1.1`.
4. Vendor-Bulk- und Control-Transfers im xHCI-Treiber mit #151 abstimmen.
5. Firmware und Boarddaten vor einer Aufnahme in MantOS zusätzlich lizenzrechtlich prüfen.

### Status

Quellcode- und Lizenzprüfung sowie erster Rust-Port durchgeführt. Der Port liegt auf `agent/issue-176-qca9377-usb`; ein Hardware-Test steht noch aus.

## Rust-Port auf `agent/issue-176-qca9377-usb`

In einem separaten Worktree (`C:/Projects/MantOS-issue176`) liegt ein erster, noch hardware-ungetesteter Port:

- `kernel/x64/src/drivers/xhci.rs`: bestehende PC-xHCI-Implementierung um QCA-Deskriptor-Auswertung, `SET_CONFIGURATION`, Vendor-Control IN/OUT und synchrone Bulk-IN/OUT erweitert. HID bleibt erhalten. Transfers werden serialisiert und die Timer-ISR während des Pollings gesperrt.
- `kernel/x64/src/drivers/qca9377/`: Rust-Transport-Schnittstelle, BMI-Befehle und Download-Bausteine, HTC-Framing/Credits/Lookaheads, HTT-Version-Negotiation sowie ein synchroner HTC-Client für WMI/HTT-Routing. WMI bleibt bewusst generisch, weil die Firmwarevariante ohne Stick-Referenz nicht sicher bestimmbar ist.
- `kernel/x64/src/shell.rs`: `wifi` führt nach `usb` nur einen BMI-`Target Info`-Probe aus; es lädt keine Firmware und meldet keinen WLAN-Erfolg.

Der Branch wurde mit dem aktuellen `origin/master` (`f778ae3`) mergt. Der neue Storage-/HID-/Autostart-Stand bleibt erhalten; der QCA-Adapter nutzt nun die gemeinsame `BUSY`-Steuerung und den Storage-Host-Architektur-Stil. Control-Transfers unterscheiden IN/OUT und korrelieren Daten- und Status-TRBs; Timeout/Stall sperren das QCA-Gerät für weitere Transfers.

Validiert: `bash tools/run_tests.sh unit pc-build` ist vollständig erfolgreich (unter anderem 579 Shared-, 113 x64- und 400 ARM-Host-Tests sowie alle PC-Images). Zusätzlich sind die gezielten x64-Tests und `make kernel64_image` erfolgreich. Die HTC-Client-Tests verwenden einen Mock-Transport. Nicht getestet: realer Stick, Firmware-Upload, HTC-Ready, WMI-Scan, WPA2, HTT-Daten und Netzwerkadapter. Die Commits `00f992f`, `d5bea18` und `0f58ccb` sind auf `origin/agent/issue-176-qca9377-usb` gepusht; Draft-PR #200 wurde aktualisiert. `0f58ccb` ergänzt HTT-Version-Negotiation und korrigiert die Makefile-Dependencies für verschachtelte Treiberdateien.

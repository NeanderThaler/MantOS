C_SOURCES = boot/kernelCpp/BootMemory.cpp boot/kernelCpp/Fat32.cpp \
	boot/kernelCpp/Graphics.cpp boot/kernelCpp/Kernel.cpp \
	boot/kernelCpp/KernelSet.cpp boot/kernelCpp/KernelState.cpp boot/kernelCpp/Loader64.cpp \
	boot/kernelCpp/Sha256.cpp boot/kernelCpp/drivers/Disk.cpp \
	boot/kernelCpp/drivers/Screen.cpp boot/kernelCpp/drivers/Serialport.cpp \
	boot/kernelCpp/cpu/ports.cpp
HEADERS = $(wildcard boot/kernelCpp/*.h boot/kernelCpp/drivers/*.h boot/kernelCpp/cpu/*.h boot/kernelCpp/libc/*.h)
OBJ = ${C_SOURCES:.cpp=.o}

# Prefer the owner's i386-elf tools, with Ubuntu's tools as a fallback.
I386ELF_BIN := /usr/local/i386elfgcc/bin
CC := $(firstword $(wildcard $(I386ELF_BIN)/i386-elf-g++) $(wildcard /usr/bin/i686-linux-gnu-g++))
LD := $(firstword $(wildcard $(I386ELF_BIN)/i386-elf-ld) $(wildcard /usr/bin/i686-linux-gnu-ld))
GDB := $(firstword $(wildcard $(I386ELF_BIN)/i386-elf-gdb) $(wildcard /usr/bin/i686-linux-gnu-gdb))
CC_SUPPORTS_SAFE_FLAGS := $(shell printf 'int main() { return 0; }\n' | $(CC) -x c++ - -fno-stack-protector -fcf-protection=none -fsyntax-only >/dev/null 2>&1 && echo 1)

KERNEL64_DIR = kernel/x64
KERNEL64_ELF = $(KERNEL64_DIR)/target/x86_64-unknown-none/release/mantos64
KERNEL64_BIN = $(KERNEL64_DIR)/kernel64.bin
KERNEL64_SYS = $(KERNEL64_DIR)/kernel64.sys
KERNEL64_ENTRY = $(KERNEL64_DIR)/src/arch/x86_64/entry.o
KERNEL64_RS_SOURCES = $(wildcard $(KERNEL64_DIR)/src/*.rs $(KERNEL64_DIR)/src/arch/*.rs $(KERNEL64_DIR)/src/arch/x86_64/*.rs $(KERNEL64_DIR)/src/drivers/*.rs $(KERNEL64_DIR)/src/drivers/*/*.rs $(KERNEL64_DIR)/src/drivers/*/*/*.rs $(KERNEL64_DIR)/src/sched/*.rs $(KERNEL64_DIR)/src/fs/*.rs $(KERNEL64_DIR)/src/process/*.rs $(KERNEL64_DIR)/src/net/*.rs)
SHARED_RS_SOURCES = $(wildcard abi/src/*.rs abi/src/net/*.rs kernel/shared/src/*.rs kernel/shared/src/net/*.rs)
SHARED_MANIFEST = abi/Cargo.toml abi/Cargo.lock kernel/shared/Cargo.toml kernel/shared/Cargo.lock
SDK_SOURCES = $(wildcard programs/sdk/src/*.rs abi/src/*.rs abi/src/net/*.rs) programs/sdk/Cargo.toml programs/sdk/Cargo.lock abi/Cargo.toml abi/Cargo.lock
# Crates of drivers which a kernel and a program can use.
DRIVER_SOURCES = $(wildcard drivers/*/src/*.rs drivers/*/src/*/*.rs drivers/*/*.rs drivers/*/Cargo.toml)

MSH_DIR = programs/msh
MSH_ELF = $(MSH_DIR)/target/x86_64-unknown-none/release/msh
MSH_ENTRY = $(MSH_DIR)/target/entry.o
# The library of all settings checks them with the rules of the kernel.
SETTINGS_SOURCES = $(wildcard programs/settings/src/*.rs) programs/settings/Cargo.toml programs/settings/Cargo.lock $(SHARED_RS_SOURCES) $(SHARED_MANIFEST)
MSH_RS_SOURCES = $(wildcard $(MSH_DIR)/src/*.rs) $(SDK_SOURCES) $(SETTINGS_SOURCES)

WORKER_DIR = programs/worker
WORKER_ELF = $(WORKER_DIR)/target/x86_64-unknown-none/release/worker
WORKER_ENTRY = $(WORKER_DIR)/target/entry.o
WORKER_RS_SOURCES = $(wildcard $(WORKER_DIR)/src/*.rs) $(SDK_SOURCES)

MESSAGES_DIR = programs/messages
MESSAGES_ELF = $(MESSAGES_DIR)/target/x86_64-unknown-none/release/messages
MESSAGES_ENTRY = $(MESSAGES_DIR)/target/entry.o
MESSAGES_RS_SOURCES = $(wildcard $(MESSAGES_DIR)/src/*.rs) $(SDK_SOURCES)

AUDIO_SERVICE_DIR = programs/audio-service
AUDIO_SERVICE_ELF = $(AUDIO_SERVICE_DIR)/target/x86_64-unknown-none/release/audio-service
AUDIO_SERVICE_ENTRY = $(AUDIO_SERVICE_DIR)/target/entry.o
AUDIO_SERVICE_RS_SOURCES = $(wildcard $(AUDIO_SERVICE_DIR)/src/*.rs) $(SDK_SOURCES)

AUDIO_TONE_DIR = programs/audio-tone
AUDIO_TONE_ELF = $(AUDIO_TONE_DIR)/target/x86_64-unknown-none/release/audio-tone
AUDIO_TONE_ENTRY = $(AUDIO_TONE_DIR)/target/entry.o
AUDIO_TONE_RS_SOURCES = $(wildcard $(AUDIO_TONE_DIR)/src/*.rs) $(SDK_SOURCES)

TESTMODULE_DIR = programs/testmodule
TESTMODULE_ENTRY = $(TESTMODULE_DIR)/target/entry.o
TESTMODULE_CURRENT = $(TESTMODULE_DIR)/target/x86_64-unknown-none/release/testmodule
TESTMODULE_FALLBACK = $(TESTMODULE_DIR)/target/fallback/x86_64-unknown-none/release/testmodule
TESTMODULE_RS_SOURCES = $(wildcard $(TESTMODULE_DIR)/src/*.rs) $(SDK_SOURCES)

HELLO_DIR = programs/hello
HELLO_ELF = $(HELLO_DIR)/target/x86_64-unknown-none/release/hello
HELLO_ENTRY = $(HELLO_DIR)/target/entry.o
HELLO_RS_SOURCES = $(wildcard $(HELLO_DIR)/src/*.rs) $(SDK_SOURCES)

LARGETEST_DIR = programs/largetest

PARENT_DIR = programs/parent
PARENT_ELF = $(PARENT_DIR)/target/x86_64-unknown-none/release/parent
PARENT_ENTRY = $(PARENT_DIR)/target/entry.o
PARENT_RS_SOURCES = $(wildcard $(PARENT_DIR)/src/*.rs) $(SDK_SOURCES)

DESKTOP_DIR = programs/desktop
DESKTOP_ELF = $(DESKTOP_DIR)/target/x86_64-unknown-none/release/desktop
DESKTOP_ENTRY = $(DESKTOP_DIR)/target/entry.o
DESKTOP_RS_SOURCES = $(wildcard $(DESKTOP_DIR)/src/*.rs) $(SDK_SOURCES) $(wildcard $(DESKTOP_DIR)/../gui/src/*.rs) $(SETTINGS_SOURCES)

CALCULATOR_DIR = programs/calculator
CALCULATOR_ELF = $(CALCULATOR_DIR)/target/x86_64-unknown-none/release/calculator
CALCULATOR_ENTRY = $(CALCULATOR_DIR)/target/entry.o
CALCULATOR_RS_SOURCES = $(wildcard $(CALCULATOR_DIR)/src/*.rs) $(SDK_SOURCES) $(wildcard $(CALCULATOR_DIR)/../gui/src/*.rs)

DESKTOP_COMMON_SOURCES = $(wildcard programs/desktop-common/src/*.rs) programs/desktop-common/Cargo.toml programs/desktop-common/Cargo.lock

NOTEPAD_DIR = programs/notepad
NOTEPAD_ELF = $(NOTEPAD_DIR)/target/x86_64-unknown-none/release/notepad
NOTEPAD_ENTRY = $(NOTEPAD_DIR)/target/entry.o
NOTEPAD_RS_SOURCES = $(wildcard $(NOTEPAD_DIR)/src/*.rs) $(SDK_SOURCES) $(wildcard $(NOTEPAD_DIR)/../gui/src/*.rs) $(DESKTOP_COMMON_SOURCES)

EXPLORER_DIR = programs/explorer
EXPLORER_ELF = $(EXPLORER_DIR)/target/x86_64-unknown-none/release/explorer
EXPLORER_ENTRY = $(EXPLORER_DIR)/target/entry.o
EXPLORER_RS_SOURCES = $(wildcard $(EXPLORER_DIR)/src/*.rs) $(SDK_SOURCES) $(wildcard $(EXPLORER_DIR)/../gui/src/*.rs) $(DESKTOP_COMMON_SOURCES)

WIFI_DIR = programs/wifi
WIFI_ELF = $(WIFI_DIR)/target/x86_64-unknown-none/release/wifi
WIFI_ENTRY = $(WIFI_DIR)/target/entry.o
WIFI_RS_SOURCES = $(wildcard $(WIFI_DIR)/src/*.rs) $(SDK_SOURCES) $(wildcard $(WIFI_DIR)/../gui/src/*.rs)

TASKMANAGER_DIR = programs/taskmanager
TASKMANAGER_ELF = $(TASKMANAGER_DIR)/target/x86_64-unknown-none/release/taskmanager
TASKMANAGER_ENTRY = $(TASKMANAGER_DIR)/target/entry.o
TASKMANAGER_RS_SOURCES = $(wildcard $(TASKMANAGER_DIR)/src/*.rs) $(SDK_SOURCES) $(wildcard $(TASKMANAGER_DIR)/../gui/src/*.rs)

CONTROL_PANEL_DIR = programs/control-panel
CONTROL_PANEL_ELF = $(CONTROL_PANEL_DIR)/target/x86_64-unknown-none/release/control-panel
CONTROL_PANEL_ENTRY = $(CONTROL_PANEL_DIR)/target/entry.o
CONTROL_PANEL_RS_SOURCES = $(wildcard $(CONTROL_PANEL_DIR)/src/*.rs) $(SDK_SOURCES) $(wildcard $(CONTROL_PANEL_DIR)/../gui/src/*.rs) $(DESKTOP_COMMON_SOURCES) $(SETTINGS_SOURCES)

TOP_DIR = programs/top
TOP_ELF = $(TOP_DIR)/target/x86_64-unknown-none/release/top
TOP_ENTRY = $(TOP_DIR)/target/entry.o
TOP_RS_SOURCES = $(wildcard $(TOP_DIR)/src/*.rs) $(SDK_SOURCES)

STATUS_DIR = programs/status
STATUS_ELF = $(STATUS_DIR)/target/x86_64-unknown-none/release/status
STATUS_ENTRY = $(STATUS_DIR)/target/entry.o
STATUS_RS_SOURCES = $(wildcard $(STATUS_DIR)/src/*.rs) $(SDK_SOURCES)

NSLOOKUP_DIR = programs/nslookup
NSLOOKUP_ELF = $(NSLOOKUP_DIR)/target/x86_64-unknown-none/release/nslookup
NSLOOKUP_ENTRY = $(NSLOOKUP_DIR)/target/entry.o
NSLOOKUP_RS_SOURCES = $(wildcard $(NSLOOKUP_DIR)/src/*.rs) $(SDK_SOURCES)
CONSOLE_DIR = programs/console
CONSOLE_ELF = $(CONSOLE_DIR)/target/x86_64-unknown-none/release/console
CONSOLE_ENTRY = $(CONSOLE_DIR)/target/entry.o
CONSOLE_RS_SOURCES = $(wildcard $(CONSOLE_DIR)/src/*.rs) $(SDK_SOURCES)

PING_DIR = programs/ping
PING_ELF = $(PING_DIR)/target/x86_64-unknown-none/release/ping
PING_ENTRY = $(PING_DIR)/target/entry.o
PING_RS_SOURCES = $(wildcard $(PING_DIR)/src/*.rs) $(SDK_SOURCES)

FETCH_DIR = programs/fetch
FETCH_ELF = $(FETCH_DIR)/target/x86_64-unknown-none/release/fetch
FETCH_RS_SOURCES = $(wildcard $(FETCH_DIR)/src/*.rs $(FETCH_DIR)/../sdk/src/*.rs) $(FETCH_DIR)/Cargo.toml $(FETCH_DIR)/Cargo.lock $(FETCH_DIR)/.cargo/config.toml tools/std/https_build.sh tools/std/mantos.patch tools/std/apply_threads.py tools/std/apply_unwind.py $(FETCH_DIR)/../sdk/linker_large.ld tools/std/x86_64-unknown-mantos.json $(SDK_SOURCES)

LOAD_DIR = programs/load
LOAD_ELF = $(LOAD_DIR)/target/x86_64-unknown-none/release/load
LOAD_ENTRY = $(LOAD_DIR)/target/entry.o
LOAD_RS_SOURCES = $(wildcard $(LOAD_DIR)/src/*.rs) $(SDK_SOURCES)

DEMO_DIR = programs/demo
DEMO_ELF = $(DEMO_DIR)/target/x86_64-unknown-none/release/demo
DEMO_ENTRY = $(DEMO_DIR)/target/entry.o
DEMO_RS_SOURCES = $(wildcard $(DEMO_DIR)/src/*.rs) $(SDK_SOURCES)

WEBSERVER_DIR = programs/webserver
WEBSERVER_ELF = $(WEBSERVER_DIR)/target/x86_64-unknown-none/release/webserver
WEBSERVER_ENTRY = $(WEBSERVER_DIR)/target/entry.o

REVERSEPROXY_DIR = programs/reverseproxy
REVERSEPROXY_ELF = $(REVERSEPROXY_DIR)/target/x86_64-unknown-none/release/reverseproxy
REVERSEPROXY_RS_SOURCES = $(wildcard $(REVERSEPROXY_DIR)/src/*.rs $(REVERSEPROXY_DIR)/tests/*.rs) $(REVERSEPROXY_DIR)/Cargo.toml $(REVERSEPROXY_DIR)/Cargo.lock

FILESERVER_DIR = programs/fileserver
FILESERVER_ELF = $(FILESERVER_DIR)/target/x86_64-unknown-none/release/fileserver
FILESERVER_ENTRY = $(FILESERVER_DIR)/target/entry.o
FILESERVER_RS_SOURCES = $(wildcard $(FILESERVER_DIR)/src/*.rs) $(SDK_SOURCES)

TELNETD_DIR = programs/telnetd
TELNETD_ELF = $(TELNETD_DIR)/target/x86_64-unknown-none/release/telnetd
TELNETD_ENTRY = $(TELNETD_DIR)/target/entry.o
TELNETD_RS_SOURCES = $(wildcard $(TELNETD_DIR)/src/*.rs) $(SDK_SOURCES)

PASSWD_DIR = programs/passwd
PASSWD_ELF = $(PASSWD_DIR)/target/x86_64-unknown-none/release/passwd
PASSWD_ENTRY = $(PASSWD_DIR)/target/entry.o
PASSWD_RS_SOURCES = $(wildcard $(PASSWD_DIR)/src/*.rs) $(SDK_SOURCES)

TUNNEL_DIR = programs/tunnel
TUNNEL_ELF = $(TUNNEL_DIR)/target/x86_64-unknown-none/release/tunnel
TUNNEL_ENTRY = $(TUNNEL_DIR)/target/entry.o
TUNNEL_RS_SOURCES = $(wildcard $(TUNNEL_DIR)/src/*.rs) $(SDK_SOURCES)

MRUSTC_DIR = programs/mrustc
MRUSTC_ELF = $(MRUSTC_DIR)/target/x86_64-unknown-none/release/mrustc
MRUSTC_ENTRY = $(MRUSTC_DIR)/target/entry.o
MRUSTC_RS_SOURCES = $(wildcard $(MRUSTC_DIR)/src/*.rs) $(SDK_SOURCES)

# -g: Use debugging symbols in gcc
CFLAGS = -g -Os -ffreestanding -Wall -funsigned-char -Wextra -fno-exceptions -m32 -fno-rtti -Wwrite-strings -fno-pic -fno-pie -ffunction-sections -fdata-sections $(if $(filter 1,$(CC_SUPPORTS_SAFE_FLAGS)),-fno-stack-protector -fcf-protection=none)

# First rule is run by default
boot_stage1: boot/stage1/boot_stage1.bin boot/stage1/stage1_loader.bin
	cat boot/stage1/boot_stage1.bin > boot_stage1.bin
	python3 tools/checks/pc/check_boot_sizes.py boot_stage1.bin boot/stage1/stage1_loader.bin

boot_stage2: boot/stage2/boot_stage2.bin
	cat $^ > boot_stage2.sys
	python3 tools/checks/pc/check_boot_sizes.py boot/stage2/boot_stage2.bin

bootkernel: boot/stage2/bootkernel.bin kernel.bin
	cat $^ > kernel.sys
	python3 tools/checks/pc/check_boot_sizes.py boot/stage2/bootkernel.bin kernel.bin kernel.sys

.PHONY: kernel64_image
kernel64_image: $(KERNEL64_SYS)

.PHONY: pc-stack-report
pc-stack-report: $(KERNEL64_ENTRY)
	python3 tools/qemu/pc_stack_report.py

.PHONY: arm-build arm-check arm-ethernet arm-ethernet-check arm-native-log arm-native-log-check arm-ethernet-log-check arm-display arm-display-check arm-selftest arm-selftest-check arm-system arm-system-check arm-desktop
arm-build:
	python3 tools/build/arm_build.py

# Read-only probe by default; WRITE=1 builds the image that appends one record.
arm-native-log:
	python3 tools/build/arm_build.py --native-log $(if $(filter 1,$(WRITE)),--write) --run-id "$(RUN_ID)" \
	  --log-lba "$(LOG_LBA)" --log-slots "$(LOG_SLOTS)" --marker-run-id "$(MARKER_RUN_ID)"

QEMU_ARM ?= qemu-system-arm
arm-native-log-check:
	python3 tools/checks/arm/check_native_log.py --qemu "$(QEMU_ARM)" $(if $(DTB),--dtb "$(DTB)")

# Galaxy Tab S: test images for the first start, and their check in an emulator.
tab-probe:
	python3 tools/build/tablet_build.py

tab-probe-check:
	python3 tools/checks/tablet/check_probe.py

# The ARM kernel's self-test for the tablet.
tab-selftest:
	python3 tools/build/tablet_build.py --selftest

# The tablet with the status program on its screen.
tab-system:
	python3 tools/build/tablet_build.py --system

arm-ethernet-log-check:
	python3 tools/checks/arm/check_ethernet_log.py --qemu "$(QEMU_ARM)" $(if $(DTB),--dtb "$(DTB)")

arm-check:
	$(MAKE) -C kernel/arm check-reference
	python3 tools/build/arm_build.py --check
	python3 -m unittest discover -s tools/pi -p 'pi_*_test.py'

arm-display:
	python3 tools/build/arm_build.py --display

arm-display-check:
	python3 tools/build/arm_build.py --display --check

arm-selftest:
	python3 tools/build/arm_build.py --selftest

arm-selftest-check:
	python3 tools/checks/arm/check_selftest.py --qemu "$(QEMU_ARM)" $(if $(DTB),--dtb "$(DTB)")

# MantOS with the status program on the ST7789 display.
arm-system:
	python3 tools/build/arm_build.py --system

# MantOS with the desktop on HDMI. The default arm-system image is unchanged.
arm-desktop:
	python3 tools/build/arm_build.py --desktop

arm-system-check:
	python3 tools/checks/arm/check_system.py --qemu "$(QEMU_ARM)" $(if $(DTB),--dtb "$(DTB)") $(if $(PICTURES),--pictures "$(PICTURES)")

arm-ethernet:
	python3 tools/build/arm_build.py --ethernet --local-ip "$(LOCAL_IP)" --peer-ip "$(PEER_IP)" --peer-mac "$(PEER_MAC)" --run-id "$(RUN_ID)"

arm-ethernet-check:
	cargo test --manifest-path kernel/shared/Cargo.toml --locked
	cargo +nightly-2026-12-01 test --manifest-path kernel/arm/rust/Cargo.toml --locked --bin mantos-ethernet
	python3 tools/build/arm_build.py --ethernet --check

# The disk is copied first; it must contain current programs.
QEMU_DISK ?= mantoshdd.img
.PHONY: qemu-regression
qemu-regression: kernel64_image
	python3 tools/qemu/qemu_regression.py --disk "$(QEMU_DISK)" --kernel $(KERNEL64_BIN)

$(KERNEL64_ENTRY): $(KERNEL64_DIR)/src/arch/x86_64/entry.asm
	nasm -f elf64 $< -o $@

$(KERNEL64_ELF): $(KERNEL64_RS_SOURCES) $(wildcard $(KERNEL64_DIR)/assets/*.dat) $(SHARED_RS_SOURCES) $(SHARED_MANIFEST) $(DRIVER_SOURCES) $(KERNEL64_ENTRY) $(KERNEL64_DIR)/linker.ld $(KERNEL64_DIR)/build.rs $(KERNEL64_DIR)/Cargo.toml $(KERNEL64_DIR)/.cargo/config.toml
	rm -f $@
	cd $(KERNEL64_DIR) && cargo build --release --locked

$(KERNEL64_BIN): $(KERNEL64_ELF)
	objcopy -O binary $< $@

$(KERNEL64_SYS): $(KERNEL64_BIN)
	cp $< $@

.PHONY: msh_image
msh_image: $(MSH_ELF)

$(MSH_ENTRY): $(MSH_DIR)/../sdk/src/entry.asm
	mkdir -p $(MSH_DIR)/target
	nasm -f elf64 $< -o $@

$(MSH_ELF): $(MSH_RS_SOURCES) $(MSH_ENTRY) $(MSH_DIR)/../sdk/linker.ld $(MSH_DIR)/Cargo.toml $(MSH_DIR)/.cargo/config.toml
	rm -f $@
	cd $(MSH_DIR) && cargo build --release --locked

.PHONY: worker_image
worker_image: $(WORKER_ELF)

$(WORKER_ENTRY): $(WORKER_DIR)/../sdk/src/entry.asm
	mkdir -p $(WORKER_DIR)/target
	nasm -f elf64 $< -o $@

$(WORKER_ELF): $(WORKER_RS_SOURCES) $(WORKER_ENTRY) $(WORKER_DIR)/../sdk/linker.ld $(WORKER_DIR)/Cargo.toml $(WORKER_DIR)/.cargo/config.toml
	rm -f $@
	cd $(WORKER_DIR) && cargo build --release --locked --features alloc

.PHONY: messages_image
messages_image: $(MESSAGES_ELF)

$(MESSAGES_ENTRY): $(MESSAGES_DIR)/../sdk/src/entry.asm
	mkdir -p $(MESSAGES_DIR)/target
	nasm -f elf64 $< -o $@

$(MESSAGES_ELF): $(MESSAGES_RS_SOURCES) $(MESSAGES_ENTRY) $(MESSAGES_DIR)/../sdk/linker.ld $(MESSAGES_DIR)/Cargo.toml $(MESSAGES_DIR)/.cargo/config.toml
	rm -f $@
	cd $(MESSAGES_DIR) && cargo build --release --locked

.PHONY: audio-service_image
audio-service_image: $(AUDIO_SERVICE_ELF)

$(AUDIO_SERVICE_ENTRY): $(AUDIO_SERVICE_DIR)/../sdk/src/entry.asm
	mkdir -p $(AUDIO_SERVICE_DIR)/target
	nasm -f elf64 $< -o $@

$(AUDIO_SERVICE_ELF): $(AUDIO_SERVICE_RS_SOURCES) $(AUDIO_SERVICE_ENTRY) $(AUDIO_SERVICE_DIR)/../sdk/linker.ld $(AUDIO_SERVICE_DIR)/Cargo.toml $(AUDIO_SERVICE_DIR)/Cargo.lock $(AUDIO_SERVICE_DIR)/.cargo/config.toml
	rm -f $@
	cd $(AUDIO_SERVICE_DIR) && cargo build --release --locked

.PHONY: audio-tone_image
audio-tone_image: $(AUDIO_TONE_ELF)

$(AUDIO_TONE_ENTRY): $(AUDIO_TONE_DIR)/../sdk/src/entry.asm
	mkdir -p $(AUDIO_TONE_DIR)/target
	nasm -f elf64 $< -o $@

$(AUDIO_TONE_ELF): $(AUDIO_TONE_RS_SOURCES) $(AUDIO_TONE_ENTRY) $(AUDIO_TONE_DIR)/../sdk/linker.ld $(AUDIO_TONE_DIR)/Cargo.toml $(AUDIO_TONE_DIR)/Cargo.lock $(AUDIO_TONE_DIR)/.cargo/config.toml
	rm -f $@
	cd $(AUDIO_TONE_DIR) && cargo build --release --locked

.PHONY: testmodule_image
testmodule_image: $(TESTMODULE_CURRENT) $(TESTMODULE_FALLBACK)

$(TESTMODULE_ENTRY): $(TESTMODULE_DIR)/../sdk/src/entry.asm
	mkdir -p $(TESTMODULE_DIR)/target
	nasm -f elf64 $< -o $@

$(TESTMODULE_CURRENT): $(TESTMODULE_RS_SOURCES) $(TESTMODULE_ENTRY) $(TESTMODULE_DIR)/../sdk/linker.ld $(TESTMODULE_DIR)/Cargo.toml $(TESTMODULE_DIR)/.cargo/config.toml
	cd $(TESTMODULE_DIR) && cargo build --release --locked

$(TESTMODULE_FALLBACK): $(TESTMODULE_RS_SOURCES) $(TESTMODULE_ENTRY) $(TESTMODULE_DIR)/../sdk/linker.ld $(TESTMODULE_DIR)/Cargo.toml $(TESTMODULE_DIR)/.cargo/config.toml
	cd $(TESTMODULE_DIR) && CARGO_TARGET_DIR=target/fallback cargo build --release --locked --features fallback

# The module `wifi`, the driver of the USB Wi-Fi stick.
WIFIDRIVER_DIR = programs/wifidriver
WIFIDRIVER_ENTRY = $(WIFIDRIVER_DIR)/target/entry.o
WIFIDRIVER_ELF = $(WIFIDRIVER_DIR)/target/x86_64-unknown-none/release/wifidriver

.PHONY: wifidriver_image
wifidriver_image: $(WIFIDRIVER_ELF)

$(WIFIDRIVER_ENTRY): $(WIFIDRIVER_DIR)/../sdk/src/entry.asm
	mkdir -p $(WIFIDRIVER_DIR)/target
	nasm -f elf64 $< -o $@

$(WIFIDRIVER_ELF): $(wildcard $(WIFIDRIVER_DIR)/src/*.rs) $(SDK_SOURCES) $(SHARED_RS_SOURCES) $(SHARED_MANIFEST) $(wildcard drivers/qca9377/src/*.rs drivers/qca9377/src/station/*.rs) $(WIFIDRIVER_ENTRY) $(WIFIDRIVER_DIR)/../sdk/linker.ld $(WIFIDRIVER_DIR)/Cargo.toml $(WIFIDRIVER_DIR)/.cargo/config.toml
	cd $(WIFIDRIVER_DIR) && cargo build --release --locked

# A program of several MiB, only for the tests.
.PHONY: largetest_program
largetest_program:
	mkdir -p $(LARGETEST_DIR)/target
	nasm -f elf64 $(LARGETEST_DIR)/../sdk/src/entry.asm -o $(LARGETEST_DIR)/target/entry.o
	cd $(LARGETEST_DIR) && cargo build --release --locked

.PHONY: hello_image
hello_image: $(HELLO_ELF)

$(HELLO_ENTRY): $(HELLO_DIR)/../sdk/src/entry.asm
	mkdir -p $(HELLO_DIR)/target
	nasm -f elf64 $< -o $@

$(HELLO_ELF): $(HELLO_RS_SOURCES) $(HELLO_ENTRY) $(HELLO_DIR)/../sdk/linker.ld $(HELLO_DIR)/Cargo.toml $(HELLO_DIR)/.cargo/config.toml
	cd $(HELLO_DIR) && cargo build --release --locked

.PHONY: parent_image
parent_image: $(PARENT_ELF)

$(PARENT_ENTRY): $(PARENT_DIR)/../sdk/src/entry.asm
	mkdir -p $(PARENT_DIR)/target
	nasm -f elf64 $< -o $@

$(PARENT_ELF): $(PARENT_RS_SOURCES) $(PARENT_ENTRY) $(PARENT_DIR)/../sdk/linker.ld $(PARENT_DIR)/Cargo.toml $(PARENT_DIR)/.cargo/config.toml
	cd $(PARENT_DIR) && cargo build --release --locked

.PHONY: desktop_image
desktop_image: $(DESKTOP_ELF)

$(DESKTOP_ENTRY): $(DESKTOP_DIR)/../sdk/src/entry.asm
	mkdir -p $(DESKTOP_DIR)/target
	nasm -f elf64 $< -o $@

$(DESKTOP_ELF): $(DESKTOP_RS_SOURCES) $(wildcard $(DESKTOP_DIR)/assets/*) $(DESKTOP_ENTRY) $(DESKTOP_DIR)/../sdk/linker.ld $(DESKTOP_DIR)/Cargo.toml $(DESKTOP_DIR)/.cargo/config.toml
	cd $(DESKTOP_DIR) && cargo build --release --locked

.PHONY: calculator_image
calculator_image: $(CALCULATOR_ELF)

$(CALCULATOR_ENTRY): $(CALCULATOR_DIR)/../sdk/src/entry.asm
	mkdir -p $(CALCULATOR_DIR)/target
	nasm -f elf64 $< -o $@

$(CALCULATOR_ELF): $(CALCULATOR_RS_SOURCES) $(CALCULATOR_ENTRY) $(CALCULATOR_DIR)/../sdk/linker.ld $(CALCULATOR_DIR)/Cargo.toml $(CALCULATOR_DIR)/.cargo/config.toml
	cd $(CALCULATOR_DIR) && cargo build --release --locked

.PHONY: notepad_image
notepad_image: $(NOTEPAD_ELF)

$(NOTEPAD_ENTRY): $(NOTEPAD_DIR)/../sdk/src/entry.asm
	mkdir -p $(NOTEPAD_DIR)/target
	nasm -f elf64 $< -o $@

$(NOTEPAD_ELF): $(NOTEPAD_RS_SOURCES) $(NOTEPAD_ENTRY) $(NOTEPAD_DIR)/../sdk/linker.ld $(NOTEPAD_DIR)/Cargo.toml $(NOTEPAD_DIR)/Cargo.lock $(NOTEPAD_DIR)/.cargo/config.toml
	cd $(NOTEPAD_DIR) && cargo build --release --locked

.PHONY: explorer_image
explorer_image: $(EXPLORER_ELF)

$(EXPLORER_ENTRY): $(EXPLORER_DIR)/../sdk/src/entry.asm
	mkdir -p $(EXPLORER_DIR)/target
	nasm -f elf64 $< -o $@

$(EXPLORER_ELF): $(EXPLORER_RS_SOURCES) $(EXPLORER_ENTRY) $(EXPLORER_DIR)/../sdk/linker.ld $(EXPLORER_DIR)/Cargo.toml $(EXPLORER_DIR)/Cargo.lock $(EXPLORER_DIR)/.cargo/config.toml
	cd $(EXPLORER_DIR) && cargo build --release --locked

.PHONY: wifi_image
wifi_image: $(WIFI_ELF)

$(WIFI_ENTRY): $(WIFI_DIR)/../sdk/src/entry.asm
	mkdir -p $(WIFI_DIR)/target
	nasm -f elf64 $< -o $@

$(WIFI_ELF): $(WIFI_RS_SOURCES) $(WIFI_ENTRY) $(WIFI_DIR)/../sdk/linker.ld $(WIFI_DIR)/Cargo.toml $(WIFI_DIR)/.cargo/config.toml
	cd $(WIFI_DIR) && cargo build --release --locked

.PHONY: taskmanager_image
taskmanager_image: $(TASKMANAGER_ELF)

$(TASKMANAGER_ENTRY): $(TASKMANAGER_DIR)/../sdk/src/entry.asm
	mkdir -p $(TASKMANAGER_DIR)/target
	nasm -f elf64 $< -o $@

$(TASKMANAGER_ELF): $(TASKMANAGER_RS_SOURCES) $(TASKMANAGER_ENTRY) $(TASKMANAGER_DIR)/../sdk/linker.ld $(TASKMANAGER_DIR)/Cargo.toml $(TASKMANAGER_DIR)/Cargo.lock $(TASKMANAGER_DIR)/.cargo/config.toml
	cd $(TASKMANAGER_DIR) && cargo build --release --locked

.PHONY: control-panel_image
control-panel_image: $(CONTROL_PANEL_ELF)

$(CONTROL_PANEL_ENTRY): $(CONTROL_PANEL_DIR)/../sdk/src/entry.asm
	mkdir -p $(CONTROL_PANEL_DIR)/target
	nasm -f elf64 $< -o $@

$(CONTROL_PANEL_ELF): $(CONTROL_PANEL_RS_SOURCES) $(CONTROL_PANEL_ENTRY) $(CONTROL_PANEL_DIR)/../sdk/linker.ld $(CONTROL_PANEL_DIR)/Cargo.toml $(CONTROL_PANEL_DIR)/Cargo.lock $(CONTROL_PANEL_DIR)/.cargo/config.toml
	cd $(CONTROL_PANEL_DIR) && cargo build --release --locked

.PHONY: top_image
top_image: $(TOP_ELF)

$(TOP_ENTRY): $(TOP_DIR)/../sdk/src/entry.asm
	mkdir -p $(TOP_DIR)/target
	nasm -f elf64 $< -o $@

$(TOP_ELF): $(TOP_RS_SOURCES) $(TOP_ENTRY) $(TOP_DIR)/../sdk/linker.ld $(TOP_DIR)/Cargo.toml $(TOP_DIR)/.cargo/config.toml
	cd $(TOP_DIR) && cargo build --release --locked

.PHONY: status_image
status_image: $(STATUS_ELF)

$(STATUS_ENTRY): $(STATUS_DIR)/../sdk/src/entry.asm
	mkdir -p $(STATUS_DIR)/target
	nasm -f elf64 $< -o $@

$(STATUS_ELF): $(STATUS_RS_SOURCES) $(STATUS_ENTRY) $(STATUS_DIR)/../sdk/linker.ld $(STATUS_DIR)/Cargo.toml $(STATUS_DIR)/.cargo/config.toml
	cd $(STATUS_DIR) && cargo build --release --locked

.PHONY: nslookup_image
nslookup_image: $(NSLOOKUP_ELF)

$(NSLOOKUP_ENTRY): $(NSLOOKUP_DIR)/../sdk/src/entry.asm
	mkdir -p $(NSLOOKUP_DIR)/target
	nasm -f elf64 $< -o $@

$(NSLOOKUP_ELF): $(NSLOOKUP_RS_SOURCES) $(NSLOOKUP_ENTRY) $(NSLOOKUP_DIR)/../sdk/linker.ld $(NSLOOKUP_DIR)/Cargo.toml $(NSLOOKUP_DIR)/.cargo/config.toml
	cd $(NSLOOKUP_DIR) && cargo build --release --locked

.PHONY: console_image
console_image: $(CONSOLE_ELF)

$(CONSOLE_ENTRY): $(CONSOLE_DIR)/../sdk/src/entry.asm
	mkdir -p $(CONSOLE_DIR)/target
	nasm -f elf64 $< -o $@

$(CONSOLE_ELF): $(CONSOLE_RS_SOURCES) $(CONSOLE_ENTRY) $(CONSOLE_DIR)/../sdk/linker.ld $(CONSOLE_DIR)/Cargo.toml $(CONSOLE_DIR)/.cargo/config.toml
	cd $(CONSOLE_DIR) && cargo build --release --locked
.PHONY: ping_image
ping_image: $(PING_ELF)

$(PING_ENTRY): $(PING_DIR)/../sdk/src/entry.asm
	mkdir -p $(PING_DIR)/target
	nasm -f elf64 $< -o $@

$(PING_ELF): $(PING_RS_SOURCES) $(PING_ENTRY) $(PING_DIR)/../sdk/linker.ld $(PING_DIR)/Cargo.toml $(PING_DIR)/.cargo/config.toml
	cd $(PING_DIR) && cargo build --release --locked

.PHONY: fetch_image
fetch_image: $(FETCH_ELF)

$(FETCH_ELF): $(FETCH_RS_SOURCES)
	cd $(FETCH_DIR) && MANTOS_HTTPS_CRATE=$(CURDIR)/$(FETCH_DIR) MANTOS_HTTPS_BIN=fetch MANTOS_HTTPS_OUTPUT=$(CURDIR)/$(FETCH_ELF) bash ../../tools/std/https_build.sh x86_64-unknown-mantos build

.PHONY: load_image
load_image: $(LOAD_ELF)

$(LOAD_ENTRY): $(LOAD_DIR)/../sdk/src/entry.asm
	mkdir -p $(LOAD_DIR)/target
	nasm -f elf64 $< -o $@

$(LOAD_ELF): $(LOAD_RS_SOURCES) $(LOAD_ENTRY) $(LOAD_DIR)/../sdk/linker.ld $(LOAD_DIR)/Cargo.toml $(LOAD_DIR)/.cargo/config.toml
	cd $(LOAD_DIR) && cargo build --release --locked

.PHONY: demo_image
demo_image: $(DEMO_ELF)

$(DEMO_ENTRY): $(DEMO_DIR)/../sdk/src/entry.asm
	mkdir -p $(DEMO_DIR)/target
	nasm -f elf64 $< -o $@

$(DEMO_ELF): $(DEMO_RS_SOURCES) $(DEMO_ENTRY) $(DEMO_DIR)/../sdk/linker.ld $(DEMO_DIR)/Cargo.toml $(DEMO_DIR)/.cargo/config.toml
	cd $(DEMO_DIR) && cargo build --release --locked

# Cargo tracks the documentation tree, including new and deleted guides.
.PHONY: webserver_image $(WEBSERVER_ELF)
webserver_image: $(WEBSERVER_ELF)

$(WEBSERVER_ENTRY): $(WEBSERVER_DIR)/../sdk/src/entry.asm
	mkdir -p $(WEBSERVER_DIR)/target
	nasm -f elf64 $< -o $@

$(WEBSERVER_ELF): $(WEBSERVER_ENTRY) $(WEBSERVER_DIR)/../sdk/linker_large.ld $(WEBSERVER_DIR)/Cargo.toml $(WEBSERVER_DIR)/.cargo/config.toml
	cd $(WEBSERVER_DIR) && cargo build --release --locked

.PHONY: reverseproxy_image $(REVERSEPROXY_ELF)
reverseproxy_image: $(REVERSEPROXY_ELF)

$(REVERSEPROXY_ELF): $(REVERSEPROXY_RS_SOURCES) $(REVERSEPROXY_DIR)/build_std.py
	python3 $(REVERSEPROXY_DIR)/build_std.py x86_64-unknown-mantos $@

.PHONY: fileserver_image
fileserver_image: $(FILESERVER_ELF)

$(FILESERVER_ENTRY): $(FILESERVER_DIR)/../sdk/src/entry.asm
	mkdir -p $(FILESERVER_DIR)/target
	nasm -f elf64 $< -o $@

$(FILESERVER_ELF): $(FILESERVER_RS_SOURCES) $(FILESERVER_ENTRY) $(FILESERVER_DIR)/../sdk/linker.ld $(FILESERVER_DIR)/Cargo.toml $(FILESERVER_DIR)/.cargo/config.toml
	cd $(FILESERVER_DIR) && cargo build --release --locked

.PHONY: telnetd_image
telnetd_image: $(TELNETD_ELF)

$(TELNETD_ENTRY): $(TELNETD_DIR)/../sdk/src/entry.asm
	mkdir -p $(TELNETD_DIR)/target
	nasm -f elf64 $< -o $@

$(TELNETD_ELF): $(TELNETD_RS_SOURCES) $(TELNETD_ENTRY) $(TELNETD_DIR)/../sdk/linker.ld $(TELNETD_DIR)/Cargo.toml $(TELNETD_DIR)/.cargo/config.toml
	cd $(TELNETD_DIR) && cargo build --release --locked

.PHONY: passwd_image
passwd_image: $(PASSWD_ELF)

$(PASSWD_ENTRY): $(PASSWD_DIR)/../sdk/src/entry.asm
	mkdir -p $(PASSWD_DIR)/target
	nasm -f elf64 $< -o $@

$(PASSWD_ELF): $(PASSWD_RS_SOURCES) $(PASSWD_ENTRY) $(PASSWD_DIR)/../sdk/linker.ld $(PASSWD_DIR)/Cargo.toml $(PASSWD_DIR)/.cargo/config.toml
	cd $(PASSWD_DIR) && cargo build --release --locked

.PHONY: tunnel_image
tunnel_image: $(TUNNEL_ELF)

$(TUNNEL_ENTRY): $(TUNNEL_DIR)/../sdk/src/entry.asm
	mkdir -p $(TUNNEL_DIR)/target
	nasm -f elf64 $< -o $@

$(TUNNEL_ELF): $(TUNNEL_RS_SOURCES) $(TUNNEL_ENTRY) $(TUNNEL_DIR)/../sdk/linker.ld $(TUNNEL_DIR)/Cargo.toml $(TUNNEL_DIR)/.cargo/config.toml
	cd $(TUNNEL_DIR) && cargo build --release --locked

.PHONY: mrustc_image
mrustc_image: $(MRUSTC_ELF)

$(MRUSTC_ENTRY): $(MRUSTC_DIR)/../sdk/src/entry.asm
	mkdir -p $(MRUSTC_DIR)/target
	nasm -f elf64 $< -o $@

$(MRUSTC_ELF): $(MRUSTC_RS_SOURCES) $(MRUSTC_ENTRY) $(MRUSTC_DIR)/../sdk/linker.ld $(MRUSTC_DIR)/Cargo.toml $(MRUSTC_DIR)/.cargo/config.toml
	cd $(MRUSTC_DIR) && cargo build --release --locked

PC_DISK_MANIFEST = tools/pc_disk_manifest.json
PC_DISK_PROGRAM_TARGETS := $(shell python3 -c 'import json; print(" ".join(x["target"] for x in json.load(open("$(PC_DISK_MANIFEST)"))["programs"]))')
PC_DISK_INPUTS := $(shell python3 -c 'import glob,json; m=json.load(open("$(PC_DISK_MANIFEST)")); print(" ".join(p for x in m["files"] for p in glob.glob(x["source"])))')

.PHONY: copystuff
copystuff: boot_stage1 boot_stage2 bootkernel kernel64_image $(PC_DISK_PROGRAM_TARGETS) $(PC_DISK_INPUTS)
	@if [ -f mantoshdd.img ]; then python3 tools/misc/make_disk.py --update --output mantoshdd.img --kernel $(KERNEL64_BIN) --version $$(git rev-parse --short HEAD 2>/dev/null || echo 1); else python3 tools/misc/make_disk.py --output mantoshdd.img --kernel $(KERNEL64_BIN) --version $$(git rev-parse --short HEAD 2>/dev/null || echo 1); fi

# Keep one ELF as the source of both the debug symbols and the raw boot image.
kernel.bin: kernel.elf
	objcopy -O binary $< $@

kernel.elf: boot/kernelCpp/kernel_entry.o boot/kernelCpp/bios_disk.o boot/kernelCpp/long_mode.o ${OBJ} boot/kernelCpp/linker.ld Makefile
	${LD} -o $@ boot/kernelCpp/kernel_entry.o boot/kernelCpp/bios_disk.o boot/kernelCpp/long_mode.o ${OBJ} -T boot/kernelCpp/linker.ld --gc-sections --Map kernel.map


run: os-image.bin
	qemu-system-i386 -fda os-image.bin -hda hdd0_fat32.img -serial file:serial.log -boot d

QEMU_USER_NET = user,id=net0,ipv4=on,ipv6=on,ipv6-prefix=fd42:6::,ipv6-prefixlen=64,ipv6-host=fd42:6::2
QEMU_NETWORK = -netdev $(QEMU_USER_NET),hostfwd=tcp:127.0.0.1:8080-:80,hostfwd=tcp:127.0.0.1:2323-:23 -device e1000,netdev=net0

.PHONY: qemu-ipv6-check
qemu-ipv6-check: boot_stage1 boot_stage2 bootkernel copystuff
	python3 tools/qemu/ipv6_user_qemu_test.py --network "$(QEMU_USER_NET)"
	python3 tools/std/ipv6.py --disk mantoshdd.img

.PHONY: qemu-reverseproxy-check
qemu-reverseproxy-check: boot_stage1 boot_stage2 bootkernel copystuff
	python3 tools/qemu/reverseproxy_qemu.py --disk mantoshdd.img --kernel kernel/x64/kernel64.bin --mcopy mcopy

runMant: boot_stage1 boot_stage2 bootkernel copystuff
	qemu-system-x86_64 -hda mantoshdd.img -serial file:serial.log $(QEMU_NETWORK)

runDebug: boot_stage1 boot_stage2 bootkernel kernel.elf copystuff
	qemu-system-x86_64 -hda mantoshdd.img -serial file:serial.log $(QEMU_NETWORK) -s -S &
	${GDB} -ex "file kernel.elf" -ex "target remote localhost:1234"

emptyDiskImage:
		qemu-img create -f raw hd0.bin 135M

mountImage: #sectors: 2048 1005951 1003904
	sudo losetup -o1048576 /dev/loop40 mantoshdd.img
	sudo mount /dev/loop40 /mnt/mantosHD -t vfat

umountImage:
	sudo sync
	sudo umount /dev/loop40
	sudo losetup -d /dev/loop40


# Generic rules for wildcards
# To make an object, always compile from its .c
%.o: %.cpp ${HEADERS}
	${CC} ${CFLAGS} -c $< -o $@

%.o: %.asm
	nasm $< -f elf -o $@

boot/stage1/boot_stage1.bin boot/stage1/stage1_loader.bin: $(wildcard boot/stage1/*.asm)
boot/stage2/boot_stage2.bin boot/stage2/bootkernel.bin: $(wildcard boot/stage2/*.asm) $(wildcard boot/stage1/*.asm)

%.bin: %.asm
	nasm $< -f bin -o $@

clean:
	rm -f kernel.map
	rm -rf *.bin *.dis *.o os-image.bin *.elf
	rm -rf boot/*.bin boot/*.o boot/stage1/*.bin boot/stage2/*.bin boot/kernelCpp/*.o boot/kernelCpp/drivers/*.o boot/kernelCpp/cpu/*.o boot/kernelCpp/libc/*.o boot/stage1/*.o boot/stage2/*.o
	cd $(KERNEL64_DIR) && cargo clean
	rm -f $(KERNEL64_BIN) $(KERNEL64_SYS) $(KERNEL64_ENTRY)
	cd $(MSH_DIR) && cargo clean
	rm -f $(MSH_ENTRY)
	cd $(WORKER_DIR) && cargo clean
	cd $(MESSAGES_DIR) && cargo clean
	rm -f $(WORKER_ENTRY)
	rm -f $(MESSAGES_ENTRY) $(TESTMODULE_ENTRY) $(WIFIDRIVER_ENTRY)
	rm -rf $(TESTMODULE_DIR)/target/current $(TESTMODULE_DIR)/target/fallback
	cd $(HELLO_DIR) && cargo clean
	cd $(LARGETEST_DIR) && cargo clean
	cd $(PARENT_DIR) && cargo clean
	cd $(TOP_DIR) && cargo clean
	rm -f $(TOP_ENTRY)
	cd $(STATUS_DIR) && cargo clean
	rm -f $(STATUS_ENTRY)
	cd $(CONSOLE_DIR) && cargo clean
	rm -f $(CONSOLE_ENTRY)
	cd $(PING_DIR) && cargo clean
	rm -f $(PING_ENTRY)
	cd $(FETCH_DIR) && cargo clean
	rm -f $(FETCH_ENTRY)
	cd $(LOAD_DIR) && cargo clean
	rm -f $(LOAD_ENTRY)
	cd $(WEBSERVER_DIR) && cargo clean
	rm -f $(WEBSERVER_ENTRY)
	rm -rf $(REVERSEPROXY_DIR)/target
	cd $(FILESERVER_DIR) && cargo clean
	rm -f $(FILESERVER_ENTRY)
	cd $(TELNETD_DIR) && cargo clean
	rm -f $(TELNETD_ENTRY)
	cd $(PASSWD_DIR) && cargo clean
	rm -f $(PASSWD_ENTRY)
	cd $(TUNNEL_DIR) && cargo clean
	rm -f $(TUNNEL_ENTRY)
	cd $(MRUSTC_DIR) && cargo clean
	rm -f $(MRUSTC_ENTRY)
	cd $(TASKMANAGER_DIR) && cargo clean
	rm -f $(TASKMANAGER_ENTRY)
	cd $(CONTROL_PANEL_DIR) && cargo clean
	rm -f $(CONTROL_PANEL_ENTRY)
	cd $(AUDIO_SERVICE_DIR) && cargo clean
	rm -f $(AUDIO_SERVICE_ENTRY)
	cd $(AUDIO_TONE_DIR) && cargo clean
	rm -f $(AUDIO_TONE_ENTRY)

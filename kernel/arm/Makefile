AS = arm-linux-gnueabihf-as
LD = arm-linux-gnueabihf-ld
OBJCOPY = arm-linux-gnueabihf-objcopy
BUILD_DIR ?= build

.PHONY: all check check-reference clean
all: $(BUILD_DIR)/mantos-arm-test.bin

check: $(BUILD_DIR)/mantos-arm-test.bin
	python3 ../../tools/checks/arm/check_probe.py $<

check-reference: check
	@printf '%s  %s\n' ae927dd68137c63f63c83ec0666112b828cb834e6a75568071fa57261c47dd8f \
		'$(BUILD_DIR)/mantos-arm-test.bin' | sha256sum --check -

$(BUILD_DIR):
	mkdir -p $@

$(BUILD_DIR)/start.o: start.S | $(BUILD_DIR)
	$(AS) -march=armv6 -o $@ $<

$(BUILD_DIR)/mantos-arm-test.elf: $(BUILD_DIR)/start.o linker.ld
	$(LD) -T linker.ld -o $@ $(BUILD_DIR)/start.o

$(BUILD_DIR)/mantos-arm-test.bin: $(BUILD_DIR)/mantos-arm-test.elf
	$(OBJCOPY) -O binary $< $@

clean:
	rm -f $(BUILD_DIR)/start.o $(BUILD_DIR)/mantos-arm-test.elf $(BUILD_DIR)/mantos-arm-test.bin

CARGO ?= cargo
NASM ?= nasm
READELF ?= readelf
PYTHON ?= python3

TARGET_DIR := target
ENTRY := $(TARGET_DIR)/entry.o
ELF := $(TARGET_DIR)/x86_64-unknown-none/release/audio-tone

.PHONY: all check test clean

all: $(ELF)

$(ENTRY): ../sdk/src/entry.asm
	mkdir -p $(TARGET_DIR)
	$(NASM) -f elf64 $< -o $@

$(ELF): $(ENTRY) ../sdk/src/lib.rs ../sdk/linker.ld src/main.rs Cargo.toml .cargo/config.toml
	$(CARGO) build --release

test:
	$(CARGO) test --target x86_64-unknown-linux-gnu

check: $(ELF)
	$(READELF) -h $(ELF)
	$(READELF) -l $(ELF)
	$(PYTHON) ../sdk/validate_elf.py $(ELF)

clean:
	$(CARGO) clean
	rm -rf $(TARGET_DIR)

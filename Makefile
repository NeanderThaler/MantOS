C_SOURCES = $(wildcard kernel/*.c drivers/*.c cpu/*.c libc/*.c)
HEADERS = $(wildcard kernel/*.h drivers/*.h cpu/*.h libc/*.h)
# Nice syntax for file extension replacement
OBJ = ${C_SOURCES:.c=.o cpu/interrupt.o}

# Change this if your cross-compiler is somewhere else
CC = /usr/local/i386elfgcc/bin/i386-elf-gcc
GDB = /usr/local/i386elfgcc/bin/i386-elf-gdb
LD = /usr/local/i386elfgcc/bin/i386-elf-ld

# -g: Use debugging symbols in gcc
CFLAGS = -g -ffreestanding -Wall -Wextra -fno-exceptions -m32

# First rule is run by default
boot_stage1: boot/boot_stage1.bin
	cat $^ > boot_stage1.bin

boot_stage2: boot/boot_stage2.bin
		cat $^ > boot_stage2.bin

		sudo losetup -o1048576 /dev/loop40 mantoshdd.img
		sudo mount /dev/loop40 /mnt/mantosHD -t vfat
		sudo sync
		sudo cp boot_stage2.bin /mnt/mantosHD/ABC.D
		sudo umount /dev/loop40
		sudo losetup -d /dev/loop40

kernelhello.bin: boot/bootsect_hello.bin
		cat $^ > kernelhello.bin

		sudo losetup -o1048576 /dev/loop40 mantoshdd.img
		sudo mount /dev/loop40 /mnt/mantosHD -t vfat
		sudo sync
		sudo cp kernelhello.bin /mnt/mantosHD/ABC.D
		sudo umount /dev/loop40
		sudo losetup -d /dev/loop40


# '--oformat binary' deletes all symbols as a collateral, so we don't need
# to 'strip' them manually on this case
kernel.bin: boot/kernel_entry.o ${OBJ}
	${LD} -o $@ -Ttext 0x1000 $^ --oformat binary

# Used for debugging purposes
kernel.elf: boot/kernel_entry.o ${OBJ}
	${LD} -o $@ -Ttext 0x1000 $^

run: os-image.bin
	qemu-system-i386 -fda os-image.bin -hda hdd0_fat32.img -serial file:serial.log -boot d

runMant: boot_stage1 boot_stage2
	python copyboot.py
	qemu-system-i386 -hda mantoshdd.img -serial file:serial.log

emptyDiskImage:
		qemu-img create -f raw hd0.bin 135M

mountImage: #sectors: 2048 1005951 1003904
	sudo losetup -o1048576 /dev/loop40 mantoshdd.img
	sudo mount /dev/loop40 /mnt/mantosHD -t vfat

umountImage:
	sudo sync
	sudo umount /dev/loop40
	sudo losetup -d /dev/loop40


# Open the connection to qemu and load our kernel-object file with symbols
debug: os-image.bin kernel.elf
	qemu-system-i386 -s -fda os-image.bin -d guest_errors,int &
	${GDB} -ex "target remote localhost:1234" -ex "symbol-file kernel.elf"



# Generic rules for wildcards
# To make an object, always compile from its .c
%.o: %.c ${HEADERS}
	${CC} ${CFLAGS} -c $< -o $@

%.o: %.asm
	nasm $< -f elf -o $@

%.bin: %.asm
	nasm $< -f bin -o $@

clean:
	rm -rf *.bin *.dis *.o os-image.bin *.elf
	rm -rf kernel/*.o boot/*.bin drivers/*.o boot/*.o cpu/*.o libc/*.o

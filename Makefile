C_SOURCES = $(wildcard kernel/*.cpp drivers/*.cpp cpu/*.cpp libc/*.cpp)
HEADERS = $(wildcard kernel/*.h drivers/*.h cpu/*.h libc/*.h)
# Nice syntax for file extension replacement
OBJ = ${C_SOURCES:.cpp=.o}

# Change this if your cross-compiler is somewhere else
CC = /usr/local/i386elfgcc/bin/i386-elf-g++
GDB = /usr/local/i386elfgcc/bin/i386-elf-gdb
LD = /usr/local/i386elfgcc/bin/i386-elf-ld

# -g: Use debugging symbols in gcc
CFLAGS = -g -ffreestanding -Wall -funsigned-char -Wextra -fno-exceptions -m32 -fno-rtti -Wwrite-strings -fno-pic -fno-pie

# First rule is run by default
boot_stage1: boot/boot_stage1.bin
	cat $^ > boot_stage1.bin

boot_stage2: boot/boot_stage2.bin
		cat $^ > boot_stage2.sys

bootkernel: boot/bootkernel.bin kernel.bin
		cat $^ > kernel.sys

copystuff:
	sudo losetup -o1048576 /dev/loop40 mantoshdd.img
	sudo mount /dev/loop40 /mnt/mantosHD -t vfat
	sudo sync
	sudo cp boot_stage2.sys /mnt/mantosHD/BOOT2.SYS
	sudo cp kernel.sys /mnt/mantosHD/KERNEL.SYS
	sudo umount /dev/loop40
	sudo losetup -d /dev/loop40
	python copyboot.py

kernelhello.bin: boot/bootsect_hello.bin
		cat $^ > kernelhello.bin

# '--oformat binary' deletes all symbols as a collateral, so we don't need
# to 'strip' them manually on this case
kernel.bin: boot/kernel_entry.o cpu/_Assembly.o ${OBJ}
	${LD} -o $@ $^ -Ttext 0xB200 --oformat binary

kernel.elf: boot/kernel_entry.o cpu/_Assembly.o ${OBJ}
	${LD} -o $@ $^ -Ttext 0xB200


run: os-image.bin
	qemu-system-i386 -fda os-image.bin -hda hdd0_fat32.img -serial file:serial.log -boot d

runMant: boot_stage1 boot_stage2 bootkernel copystuff
	qemu-system-i386 -hda mantoshdd.img -serial file:serial.log

runDebug: boot_stage1 boot_stage2 bootkernel kernel.elf copystuff
	qemu-system-i386 -hda mantoshdd.img -serial file:serial.log -s -S &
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

%.bin: %.asm
	nasm $< -f bin -o $@

clean:
	rm -rf *.bin *.dis *.o os-image.bin *.elf
	rm -rf kernel/*.o boot/*.bin drivers/*.o boot/*.o cpu/*.o libc/*.o

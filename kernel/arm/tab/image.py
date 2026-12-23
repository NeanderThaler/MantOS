"""The boot image that the Galaxy Tab S bootloader accepts, in either partition.

It is an Android boot image without a ramdisk, with the addresses of the
tablet's own images and Samsung's trailer. The bootloader loads the kernel at
0x20008000 whatever the header says.
"""

import struct

MAGIC = b"ANDROID!"
PAGE = 2048
TRAILER = b"SEANDROIDENFORCE"
HEADER = struct.Struct("<8s10I16s512s")


def pack(kernel, name):
    """Returns the boot image of a raw kernel with a zImage header."""
    encoded = name.encode("ascii")
    if len(encoded) > 15:
        raise ValueError("the name is longer than 15 characters")
    if len(kernel) < 48 or struct.unpack_from("<I", kernel, 36)[0] != 0x016F2818:
        raise ValueError("the kernel has no zImage header")
    # The end of the zImage, which equals its size in the tablet's own images.
    kernel = kernel[:44] + struct.pack("<I", len(kernel)) + kernel[48:]
    header = HEADER.pack(MAGIC, len(kernel), 0x10008000, 0, 0x11000000, 0, 0x10F00000,
                         0x10000100, PAGE, 0, 0, encoded, b"")
    pages = header.ljust(PAGE, b"\0") + kernel.ljust((len(kernel) + PAGE - 1) // PAGE * PAGE, b"\0")
    return pages + TRAILER


def unpack(image):
    """Returns the kernel and the name of a boot image."""
    if len(image) < PAGE or not image.startswith(MAGIC):
        raise ValueError("not an Android boot image")
    fields = HEADER.unpack_from(image)
    size, page = fields[1], fields[8]
    if page != PAGE or page + size > len(image):
        raise ValueError("unexpected page or kernel size")
    return image[page:page + size], fields[11].rstrip(b"\0").decode("ascii", "replace")

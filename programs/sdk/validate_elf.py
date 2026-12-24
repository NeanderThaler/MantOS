"""Validate the static ELF64 profile used by MantOS user programs."""

from pathlib import Path
import struct
import sys

ELF_HEADER_SIZE = 64
PROGRAM_HEADER_SIZE = 56
ET_EXEC = 2
EM_X86_64 = 62
PT_LOAD = 1
PT_DYNAMIC = 2
PT_INTERP = 3
PF_X = 1
MAX_LOAD_SEGMENTS = 8
USER_START = 0x400000
USER_END = 0x500000
LARGE_USER_START = 0x10000000
IMAGE_LIMIT = 128 * 1024 * 1024
LARGE_USER_END = LARGE_USER_START + IMAGE_LIMIT


class ElfValidationError(ValueError):
    pass


def _unpack(fmt, data, offset, description):
    size = struct.calcsize(fmt)
    if offset < 0 or offset > len(data) or size > len(data) - offset:
        raise ElfValidationError("truncated " + description)
    return struct.unpack_from(fmt, data, offset)


def validate_elf(data):
    if len(data) > IMAGE_LIMIT:
        raise ElfValidationError("executable exceeds the image limit")
    if len(data) < ELF_HEADER_SIZE:
        raise ElfValidationError("truncated ELF header")
    if data[:4] != b"\x7fELF":
        raise ElfValidationError("invalid ELF magic")
    if data[4] != 2 or data[5] != 1 or data[6] != 1:
        raise ElfValidationError("expected 64-bit little-endian ELF")

    header = _unpack("<HHIQQQIHHHHHH", data, 16, "ELF header")
    (
        file_type,
        machine,
        version,
        entry,
        program_offset,
        _section_offset,
        _flags,
        header_size,
        program_entry_size,
        program_count,
        _section_entry_size,
        _section_count,
        _section_names,
    ) = header

    if file_type != ET_EXEC:
        raise ElfValidationError("expected a static ET_EXEC image")
    if machine != EM_X86_64 or version != 1:
        raise ElfValidationError("expected x86-64 ELF version 1")
    if header_size != ELF_HEADER_SIZE:
        raise ElfValidationError("invalid ELF header size")
    if program_entry_size < PROGRAM_HEADER_SIZE:
        raise ElfValidationError("invalid program-header entry size")
    if program_count == 0 or program_count == 0xFFFF:
        raise ElfValidationError("unsupported program-header count")

    table_size = program_entry_size * program_count
    if program_offset < ELF_HEADER_SIZE or table_size > len(data) - program_offset:
        raise ElfValidationError("program-header table is outside the file")

    segments = []
    for index in range(program_count):
        offset = program_offset + index * program_entry_size
        fields = _unpack("<IIQQQQQQ", data, offset, "program header")
        (
            segment_type,
            segment_flags,
            file_offset,
            virtual_address,
            _physical_address,
            file_size,
            memory_size,
            alignment,
        ) = fields

        if segment_type in (PT_DYNAMIC, PT_INTERP):
            raise ElfValidationError("dynamic executables are not supported")
        if segment_type != PT_LOAD:
            continue
        if len(segments) == MAX_LOAD_SEGMENTS:
            raise ElfValidationError("too many load segments")
        if file_size > memory_size:
            raise ElfValidationError("segment file size exceeds memory size")
        if file_offset > len(data) or file_size > len(data) - file_offset:
            raise ElfValidationError("segment data is outside the file")
        if memory_size == 0:
            continue
        segment_end = virtual_address + memory_size
        small = USER_START <= virtual_address and segment_end <= USER_END
        large = LARGE_USER_START <= virtual_address and segment_end <= LARGE_USER_END
        if not small and not large:
            raise ElfValidationError("segment is outside the user image windows")
        if alignment > 1:
            if alignment & (alignment - 1):
                raise ElfValidationError("segment alignment is not a power of two")
            if (file_offset - virtual_address) % alignment:
                raise ElfValidationError("segment file and virtual alignment differ")

        segments.append(
            (virtual_address, virtual_address + memory_size, segment_flags)
        )

    if not segments:
        raise ElfValidationError("image has no loadable segments")

    if not (
        all(USER_START <= start and end <= USER_END for start, end, _ in segments)
        or all(
            LARGE_USER_START <= start and end <= LARGE_USER_END
            for start, end, _ in segments
        )
    ):
        raise ElfValidationError("segments use different image windows")

    ordered = sorted(segments, key=lambda segment: segment[0])
    for previous, current in zip(ordered, ordered[1:]):
        if current[0] < previous[1]:
            raise ElfValidationError("load segments overlap")

    if not any(
        flags & PF_X and start <= entry < end
        for start, end, flags in segments
    ):
        raise ElfValidationError("entry point is not in an executable segment")


def main(argv=None):
    args = sys.argv[1:] if argv is None else argv
    if len(args) != 1:
        print("usage: validate_elf.py <executable>", file=sys.stderr)
        return 2
    try:
        validate_elf(Path(args[0]).read_bytes())
    except (OSError, ElfValidationError) as error:
        print("invalid MantOS executable: %s" % error, file=sys.stderr)
        return 1
    print("MantOS ELF64 profile validation passed")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

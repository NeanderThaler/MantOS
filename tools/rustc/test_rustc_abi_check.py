import os
from pathlib import Path
import struct
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
from rustc_abi_check import check


class AbiDiagnostic(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.obj = Path(tmp.name) / 'fixture.o'
        self.exe = Path(tmp.name) / 'fixture'

    def assemble(self, instruction):
        source = f'''
            .data
            pxor %xmm0, %xmm0
            .text
            .global _start
        _start:
            mov $0xc0ef0f66, %eax
            ret
            .section .text.other,"ax"
            {instruction}
        '''
        subprocess.run(['as', '--64', '-o', self.obj], input=source, text=True, check=True)
        subprocess.run(['ld', '-o', self.exe, self.obj], check=True)
        data = bytearray(self.exe.read_bytes())
        # Keep only the file-backed portions described by the program headers.
        phoff = struct.unpack_from('<Q', data, 32)[0]
        stride, count = struct.unpack_from('<HH', data, 54)
        end = 0
        for i in range(count):
            start, length = struct.unpack_from('<Q16xQ', data, phoff + i * stride + 8)
            end = max(end, start + length)
        struct.pack_into('<Q', data, 40, 0)
        struct.pack_into('<HH', data, 60, 0, 0)
        self.exe.write_bytes(data[:end])
        return self.obj, self.exe

    def test_data_and_immediate_are_not_instructions(self):
        for path in self.assemble('rep movsb; ret'):
            check(path)

    def test_explicit_and_implicit_registers(self):
        for instruction in ('pxor %xmm0, %xmm0', 'vxorps %ymm1, %ymm1, %ymm1',
                            'vaddps %zmm31, %zmm1, %zmm0', 'fld1', 'fninit',
                            'movq %mm0, %mm1', 'emms', 'ldmxcsr (%rax)',
                            'stmxcsr (%rax)', 'vzeroupper'):
            for path in self.assemble(instruction):
                with self.subTest(instruction=instruction, path=path.name):
                    with self.assertRaisesRegex(ValueError, 'vector/FP'):
                        check(path)

    def test_bad_opcode_and_trailing_prefix(self):
        for raw in ('0x60', '0x0f', '0x48', '0xf3'):
            for path in self.assemble('.byte ' + raw):
                with self.subTest(raw=raw, path=path.name):
                    with self.assertRaisesRegex(ValueError, 'undecodable'):
                        check(path)

    def test_invalid_header_table_and_truncated_payload(self):
        for path in self.assemble('ret'):
            data = path.read_bytes()
            for broken in (data[:63], data[:-1], data[:18] + b'\x03\0' + data[20:],
                           data[:32] + b'\xff' * 16 + data[48:]):
                path.write_bytes(broken)
                with self.assertRaises(ValueError):
                    check(path)

    def test_no_executable_bytes(self):
        subprocess.run(['as', '--64', '-o', self.obj], input=b'.data\n.long 0\n', check=True)
        with self.assertRaisesRegex(ValueError, 'no file-backed'):
            check(self.obj)

    def test_missing_or_silent_decoder(self):
        self.assemble('ret')
        with patch.dict(os.environ, PATH=str(self.obj.parent)):
            with self.assertRaises(FileNotFoundError):
                check(self.obj)
        with patch('subprocess.run') as run:
            run.return_value.stdout = ''
            with self.assertRaisesRegex(ValueError, 'incomplete'):
                check(self.exe)


if __name__ == '__main__':
    unittest.main()

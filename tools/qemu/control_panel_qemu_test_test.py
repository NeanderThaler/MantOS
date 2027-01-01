import json
from pathlib import Path
import tempfile
import unittest
from unittest import mock

from tools.qemu import control_panel_qemu_test as panel


BACKGROUND = (7, 17, 15)
INK = (241, 247, 238)


def glyph_rows(character):
    code = ord(character)
    index = code - 0x20 if code <= 0x7E else code - 0xA0 + 96
    return panel.FONT[index * 16:(index + 1) * 16]


def picture(text, width=None, height=16):
    width = width or max(8, len(text) * 8)
    rows = []
    for y in range(height):
        row = bytearray(BACKGROUND * width)
        if y < 16:
            for column, character in enumerate(text):
                bits = glyph_rows(character)[y]
                for x in range(8):
                    if bits & (0x80 >> x):
                        at = (column * 8 + x) * 3
                        row[at:at + 3] = bytes(INK)
        rows.append(bytes(row))
    data = b"".join(rows)
    return panel.Picture(f"P6\n{width} {height}\n255\n".encode() + data)


class PictureTests(unittest.TestCase):
    def test_decodes_ascii_and_latin1_with_the_desktop_font(self):
        image = picture("A z\xa4")
        self.assertEqual(image.text(0, 0, 4), "A z\xa4")

    def test_rejects_a_changed_glyph_instead_of_guessing(self):
        image = picture("A")
        at = (2 * image.width + 1) * 3
        image.pixels = image.pixels[:at] + bytes(BACKGROUND) + image.pixels[at + 3:]
        self.assertIsNone(image.text(0, 0, 1))

    def test_rejects_truncated_and_wrong_size_screenshots(self):
        with self.assertRaisesRegex(ValueError, "truncated"):
            panel.Picture(b"P6\n8 16\n255\n" + bytes(8 * 16 * 3 - 1))
        with self.assertRaisesRegex(ValueError, "unexpected screen size"):
            panel.Picture(b"P6\n8 16\n255\n" + bytes(8 * 16 * 3), *panel.SCREEN)

    def test_rejects_a_non_ppm_header(self):
        with self.assertRaisesRegex(ValueError, "binary PPM"):
            panel.Picture(b"not a screenshot")

    def test_rejects_empty_dimensions(self):
        with self.assertRaisesRegex(ValueError, "empty PPM"):
            panel.Picture(b"P6\n0 16\n255\n")

    def test_cursor_requires_the_complete_arrow(self):
        image = picture(" ", width=32, height=32)
        for row, (outline, fill) in enumerate(panel.CURSOR_SHAPE):
            for column in range(16):
                bit = 0x8000 >> column
                color = (0, 0, 0) if outline & bit else INK if fill & bit else BACKGROUND
                at = ((10 + row) * 32 + 10 + column) * 3
                image.pixels = image.pixels[:at] + bytes(color) + image.pixels[at + 3:]
        self.assertEqual(image.cursor(), [(10, 10)])
        at = (12 * 32 + 11) * 3
        image.pixels = image.pixels[:at] + bytes(BACKGROUND) + image.pixels[at + 3:]
        self.assertEqual(image.cursor(), [])

    def test_screenshot_can_accept_vga_text_mode_dimensions(self):
        with tempfile.TemporaryDirectory() as temporary:
            path = Path(temporary) / "text.ppm"
            path.write_bytes(b"P6\n8 16\n255\n" + bytes(8 * 16 * 3))
            image = panel.screenshot(mock.Mock(), path, expected=None)
        self.assertEqual((image.width, image.height), (8, 16))


class ConsoleTests(unittest.TestCase):
    def test_console_waits_for_the_text_mode_screenshot_size(self):
        text = mock.Mock(width=720, height=400)
        self.assertTrue(panel.console_ready(text))
        graphics = mock.Mock(width=1920, height=1080)
        self.assertFalse(panel.console_ready(graphics))

    def test_desktop_wait_ignores_the_initial_text_mode_screen(self):
        with mock.patch.object(panel, "wait_picture") as wait, \
                mock.patch.object(panel, "move_to"):
            panel.open_menu(mock.Mock(), Path("unused"))
        first = wait.call_args_list[0]
        self.assertIsNone(first.kwargs["expected"])
        predicate = first.args[3]
        text = mock.Mock(width=720, height=400)
        self.assertFalse(predicate(text))
        text.has_text.assert_not_called()
        graphics = mock.Mock(width=1920, height=1080)
        graphics.has_text.return_value = True
        self.assertTrue(predicate(graphics))


class LayoutTests(unittest.TestCase):
    def test_full_screen_editor_coordinates(self):
        # Full-screen window is 1920x1024; the taskbar leaves 56 pixels.
        content_x, content_y, content_height = 8, 46, 970
        margin, content_top, row_height = 8, 100, 28
        available = content_height - content_top - margin
        results_height = min(280, available - (row_height + 124 + 8) - 8)
        results_local_x = 8 + 160 + 8
        details_local_y = content_top + results_height + 8
        details_x = content_x + results_local_x
        details_y = content_y + details_local_y
        self.assertEqual((details_x, details_y), (184, 434))
        self.assertEqual((details_x, details_y + 40), (184, 474))
        self.assertEqual((details_x + 56, details_y + 40), (240, 474))
        self.assertEqual((details_x + 8, details_y + 60), (192, 494))
        self.assertEqual((details_x + 4, details_y + 88), (188, 522))
        self.assertEqual((details_x + 4, details_y + 112), (188, 546))
        self.assertEqual((content_x + results_local_x + 4,
                          content_y + content_top + (row_height - 16) // 2),
                         (188, 152))


class InputTests(unittest.TestCase):
    def test_german_and_english_use_their_own_key_map(self):
        self.assertEqual(panel.key_for("y", "de"), "z")
        self.assertEqual(panel.key_for("z", "de"), "y")
        self.assertEqual(panel.key_for("y", "en"), "y")
        self.assertEqual(panel.key_for("z", "en"), "z")
        self.assertEqual(panel.key_for("/", "de"), "shift-7")
        self.assertEqual(panel.key_for("/", "en"), "slash")
        self.assertEqual(panel.key_for("-", "de"), "slash")
        self.assertEqual(panel.key_for(":", "de"), "shift-dot")
        self.assertEqual(panel.key_for(":", "en"), "shift-semicolon")
        self.assertEqual(panel.key_for("Y", "de"), "shift-z")
        self.assertEqual(panel.key_for("Z", "en"), "shift-z")

    def test_send_key_uses_qmp_and_backspace_name(self):
        machine = mock.Mock()
        panel.send_key(machine, "bspace")
        machine.call.assert_called_once_with(
            "send-key", keys=[{"type": "qcode", "data": "backspace"}], **{"hold-time": 40})
        panel.send_key(machine, "shift-7")
        machine.call.assert_called_with(
            "send-key", keys=[
                {"type": "qcode", "data": "shift"},
                {"type": "qcode", "data": "7"},
            ], **{"hold-time": 40})

    def test_text_sends_each_key_with_the_selected_layout(self):
        machine = mock.Mock()
        panel.send_text(machine, "yz/", "de")
        keys = [[item["data"] for item in call.kwargs["keys"]]
                for call in machine.call.call_args_list]
        self.assertEqual(keys, [["z"], ["y"], ["shift", "7"]])

    def test_pointer_move_recomputes_from_the_verified_cursor(self):
        machine = mock.Mock()
        before = mock.Mock()
        before.cursor.return_value = [(10, 10)]
        after = mock.Mock()
        after.cursor.return_value = [(12, 8)]
        with mock.patch.object(panel, "wait_picture", side_effect=[before, after]):
            panel.move_to(machine, Path("unused"), "pointer", 12, 8)
        events = [call.kwargs["events"] for call in machine.call.call_args_list]
        self.assertEqual(events[0][0]["data"], {"axis": "x", "value": 2})
        self.assertEqual(events[0][1]["data"], {"axis": "y", "value": -2})
        self.assertEqual(events[1][0]["data"], {"button": "left", "down": True})
        self.assertEqual(events[2][0]["data"], {"button": "left", "down": False})


class MachineTests(unittest.TestCase):
    def test_qmp_errors_are_not_accepted_as_success(self):
        machine = object.__new__(panel.Machine)
        machine.process = mock.Mock()
        machine.process.stdin = mock.Mock()
        machine._readline = mock.Mock(return_value=json.dumps(
            {"error": {"class": "GenericError", "desc": "bad"}}))
        with self.assertRaisesRegex(RuntimeError, "bad"):
            machine.call("screendump")

    def test_wait_picture_stops_when_qemu_exits(self):
        machine = mock.Mock()
        machine.process.poll.return_value = 1
        with tempfile.TemporaryDirectory() as temporary:
            with self.assertRaisesRegex(RuntimeError, "QEMU exited"):
                panel.wait_picture(machine, Path(temporary), "screen", lambda _: True)

    def test_prepare_resets_both_fixture_settings_on_the_copy(self):
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            base = directory / "base.img"
            kernel = directory / "kernel.bin"
            base.write_bytes(b"original image")
            kernel.write_bytes(b"kernel")
            copied = directory / "copy.img"
            sets = mock.Mock()
            with mock.patch.object(panel, "_prepare_x86_disk", return_value=copied) as prepare, \
                    mock.patch.object(panel, "DiskSets", return_value=sets):
                result = panel.prepare(base, kernel, directory, "mcopy")
            self.assertEqual(result, copied)
            prepare.assert_called_once()
            self.assertEqual(base.read_bytes(), b"original image")
            writes = {call.args[1]: call.args[0].read_text() for call in sets.copy_in.call_args_list}
            self.assertEqual(writes["/MantOS/conf/desktop.yml"],
                             "screen:\n  width: 1920\n  height: 1080\n")
            self.assertEqual(writes["/MantOS/conf/keyboard.yml"], "layout: de\n")


if __name__ == "__main__":
    unittest.main()

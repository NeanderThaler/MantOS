"""Offline tests for the optional storage-watchdog clock trace."""

import importlib.util
import io
from pathlib import Path
import unittest

CHECK_NATIVE = Path(__file__).resolve().parents[2] / "tools/checks/arm/check_native_log.py"
spec = importlib.util.spec_from_file_location("check_native_log_under_test", CHECK_NATIVE)
native_log = importlib.util.module_from_spec(spec)
spec.loader.exec_module(native_log)


class WatchdogTraceTest(unittest.TestCase):
    def setUp(self):
        self.output = io.StringIO()
        self.trace = native_log.WatchdogTrace(self.output)

    def test_output_is_bounded_and_final_sample_is_visible(self):
        for index in range(30):
            self.trace.observe(index * 1000, index, float(index))
        self.trace.close()
        lines = self.output.getvalue().splitlines()
        self.assertLessEqual(len(lines), native_log.WatchdogTrace.MAX_PRINTED + 1)
        self.assertIn('"final": true', lines[-1])
        self.assertIn('"timer": 29000', lines[-1])

    def test_timer_wrap(self):
        first = self.trace.observe(0xFFFFFF00, 10, 1.0)
        second = self.trace.observe(0x00000100, 10, 2.0)
        self.assertEqual(first["event"], "start")
        self.assertEqual(second["timer_delta"], 0x200)
        self.assertEqual(second["timer_unwrapped"], 0x100000100)
        self.assertEqual(second["since_feed"], 0x200)
        self.assertFalse(second["feed_changed"])

    def test_equal_timer_sample_is_unchanged(self):
        self.trace.observe(1000, 20, 1.0)
        sample = self.trace.observe(1000, 20, 2.0)
        self.assertEqual(sample["event"], "unchanged")
        self.assertEqual(sample["timer_delta"], 0)
        self.assertFalse(sample["feed_changed"])
        self.assertEqual(sample["since_feed"], 0)
        self.assertEqual(sample["mono"], 2.0)
        self.trace.close()
        final = self.output.getvalue().splitlines()[-1]
        self.assertIn('"event": "unchanged"', final)
        self.assertIn('"final": true', final)

    def test_continued_feeds(self):
        self.trace.observe(1000, 0xFFFFFFFF, 1.0)
        feed = self.trace.observe(2000, 0, 2.0)
        self.assertTrue(feed["feed_changed"])
        self.assertEqual(feed["event"], "feed")
        self.assertEqual(feed["since_feed"], 0)
        stopped = self.trace.observe(3000, 0, 3.0)
        self.assertFalse(stopped["feed_changed"])
        self.assertEqual(stopped["since_feed"], 1000)
        feed = self.trace.observe(4000, 30, 4.0)
        self.assertTrue(feed["feed_changed"])
        self.assertEqual(feed["since_feed"], 0)


if __name__ == "__main__":
    unittest.main()

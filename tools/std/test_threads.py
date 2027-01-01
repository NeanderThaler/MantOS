import sys
import unittest
from pathlib import Path


ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tools"))
from std import apply_threads  # noqa: E402


class ThreadEntryTest(unittest.TestCase):
    def test_x86_wrappers_cover_thread_and_reaper(self):
        text = apply_threads.THREAD
        self.assertIn('"call mantos_std_thread_entry_impl"', text)
        self.assertIn('"call mantos_std_reaper_entry_impl"', text)
        self.assertEqual(text.count("entry: thread_start_entry()"), 1)
        self.assertEqual(text.count("entry: reaper_start_entry()"), 1)
        self.assertEqual(text.count("stack_top: stack + stack_bytes"), 2)

    def test_non_x86_entries_remain_direct(self):
        text = apply_threads.THREAD
        self.assertIn(
            '#[cfg(not(target_arch = "x86_64"))]\n'
            "fn thread_start_entry() -> usize {\n"
            "    mantos_std_thread_entry_impl as *const () as usize\n",
            text,
        )
        self.assertIn(
            '#[cfg(not(target_arch = "x86_64"))]\n'
            "fn reaper_start_entry() -> usize {\n"
            "    mantos_std_reaper_entry_impl as *const () as usize\n",
            text,
        )


if __name__ == "__main__":
    unittest.main()

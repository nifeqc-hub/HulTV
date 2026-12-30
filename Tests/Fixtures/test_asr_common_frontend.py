import unittest

from asr_common_frontend import plan, sample_time


class CommonFrontEndTests(unittest.TestCase):
    def cuts(self, regions, end_ms):
        regions = [(sample_time(start), sample_time(end)) for start, end in regions]
        return list(plan(regions, sample_time(end_ms), 3200))

    def test_confirmed_pause_accounts_for_waiting_time(self):
        first, _ = self.cuts([(0, 1400), (2200, 2800)], 3500)
        self.assertEqual(first["end_sample"], sample_time(1400))
        self.assertEqual(first["available_sample"], sample_time(2040))
        self.assertEqual(first["reason"], "pause")
        self.assertFalse(first["continues"])

    def test_short_pause_uses_the_window_deadline(self):
        first, second = self.cuts([(0, 2500), (2700, 5100)], 5500)
        self.assertEqual(first["end_sample"], sample_time(2600))
        self.assertEqual(first["available_sample"], sample_time(3200))
        self.assertEqual(first["reason"], "short_pause")
        self.assertTrue(first["continues"])
        self.assertEqual(second["start_sample"], first["end_sample"])

    def test_continuous_speech_has_no_gap_at_forced_cut(self):
        first, second, tail = self.cuts([(0, 8100)], 8200)
        for current, following in ((first, second), (second, tail)):
            self.assertEqual(current["reason"], "window_limit")
            self.assertTrue(current["continues"])
            self.assertEqual(current["end_sample"], current["available_sample"])
            self.assertEqual(current["end_sample"], following["start_sample"])
        self.assertEqual(tail["end_sample"], sample_time(8200))

    def test_no_voice_creates_no_window(self):
        self.assertEqual(self.cuts([], 3500), [])


if __name__ == "__main__":
    unittest.main()

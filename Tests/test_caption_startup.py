import sys
import unittest
from datetime import datetime
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'scripts' / 'caption-lab'))
from caption_startup import startup


class StartupTest(unittest.TestCase):
    def setUp(self):
        self.events = [dict(event='start', uptime_ns=0,
                            wall_unix_s=datetime(2025, 1, 1, 23, 59, 59).timestamp())]
        self.log = ('[23:59:58.850] [DISPLAY] gen=1 firstFrameMS=80\n'
                    '[00:00:01.000] [DISPLAY] gen=2 firstFrameMS=1950')

    def test_midnight_and_no_translation(self):
        result = startup(self.events, self.log)
        self.assertEqual(result['first_frame_ms'], 1950)
        self.assertEqual(result['first_frame_elapsed_ms'], 2000)
        self.assertIsNone(result['frame_to_translation_ms'])
        self.assertIsNone(result['first_display_error_ms'])
        with self.assertRaises(ValueError):
            startup(self.events, self.log * 2)

    def test_first_missing_and_separate_delay(self):
        self.events += [
            dict(event='recognition', uptime_ns=100000000, stage='final', speech_start_us=1500000),
            dict(event='subtitle_presented', uptime_ns=2100000000, translation_id=''),
            dict(event='subtitle_presented', uptime_ns=5000000000, translation_id='2',
                 clock_error_us=-20000, expected_us=4520000),
            dict(event='subtitle_presented', uptime_ns=62000000000, translation_id='3',
                 clock_error_us=90000, expected_us=61410000)]
        result = startup(self.events, self.log)
        self.assertEqual(result['frame_to_translation_ms'], 3000)
        self.assertEqual(result['first_display_error_ms'], -20)
        self.assertNotEqual(result['first_final_onset_us'], result['first_display_onset_us'])
        self.assertEqual(result['first_minute_displays'], 1)
        self.assertEqual(result['first_minute_outside_80ms'], 0)

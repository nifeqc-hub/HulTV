import sys
import unittest
from datetime import datetime
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "scripts" / "caption-lab"))
from caption_startup_audit import android_budget, android_trace, apple_trace


class CaptionStartupAuditTest(unittest.TestCase):
    def setUp(self):
        self.row = dict(run="fixture", onset_ms=3000, trigger_pts_ms=5900,
                        trigger_packet_clock_ms=2500, lead_at_trigger_ms=500,
                        trigger_to_result_wall_ms=2100, result_to_draw_wall_ms=50,
                        asr_wall_ms=1900, draw_clock_ms=4600, late_vs_onset_ms=1600)

    def test_onset_headroom_and_pcm_headroom(self):
        result = android_budget(self.row)
        self.assertEqual(result["onset_lead_ms"], 500)
        self.assertEqual(result["pcm_lead_ms"], 3400)
        self.assertEqual(result["required_pcm_lead_1x_ms"], 5050)
        self.assertEqual(result["extra_at_1x_ms"], 1650)
        self.assertEqual(result["observed_shift_ms"], 1600)

    def test_no_negative_wait_and_no_missing_as_zero(self):
        row = dict(self.row, trigger_packet_clock_ms=400, lead_at_trigger_ms=2600,
                   draw_clock_ms=2500, late_vs_onset_ms=-500)
        self.assertEqual(android_budget(row)["extra_at_1x_ms"], 0)
        self.assertEqual(android_budget(row)["observed_shift_ms"], 0)
        with self.assertRaises(ValueError):
            android_budget(dict(row, asr_wall_ms=""))
        with self.assertRaises(ValueError):
            android_budget(dict(row, lead_at_trigger_ms=100))

    def test_cross_midnight_and_ambiguous_fetch(self):
        lines = ["12-28 23:59:59.900 enable ASR translation=false",
                 "12-29 00:00:00.100 kind=MEDIA status=200 bytes=20 split-hit=1",
                 "12-29 00:00:02.100 QA95 : pcm 5896000 2500000",
                 "12-29 00:00:04.200 CutQA : trigger_us=5900000"]
        result = android_trace(self.row, lines, 20)
        self.assertEqual(result["audio_fetch_ms"], 200)
        self.assertEqual(result["fetch_to_pcm_ms"], 2000)
        with self.assertRaises(ValueError):
            android_trace(self.row, lines + [lines[1]], 20)

    def test_same_ticket_and_time_origin(self):
        events = [dict(event="start", uptime_ns=0,
                       wall_unix_s=datetime(2025, 1, 1, 12).timestamp())]
        def add(kind, ms, **kw):
            events.append(dict(event=kind, uptime_ns=ms*1000000,
                               epoch="2", revision="1", **kw))
        add("audio_input", 250)
        add("speech_inference", 600, cue_id="1", inference_us=300000)
        add("recognition", 601, stage="final", speech_start_us=3000000)
        add("translation_requested", 610, ticket="5", generation="1",
            cue_id="1", speech_start_us=3000000)
        add("translation_finished", 900, ticket="5", generation="1", outcome="returned")
        add("translation_submission", 910, ticket="5", generation="1", status="queued")
        add("subtitle_presented", 4500, translation_id="5", expected_us=3000000,
            clock_error_us=0)
        log = "[12:00:01.500] [DISPLAY] gen=2 firstFrameMS=1485"
        result = apple_trace("fixture", events, log)
        self.assertEqual(result["frame_minus_queued_ms"], 590)
        self.assertEqual(result["service_ms"], 290)
        events[-2]["generation"] = "2"
        with self.assertRaisesRegex(ValueError, "translation_submission"):
            apple_trace("fixture", events, log)

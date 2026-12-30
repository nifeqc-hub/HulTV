import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "scripts" / "caption-lab"))
from caption_wait_replay import replay


class WaitReplayTest(unittest.TestCase):
    def test_bounded_wait_and_speaker_guard(self):
        log = []
        def add(kind, ms, **values):
            log.append(dict(event=kind, uptime_ns=ms*1000000, epoch="1", revision="1", **values))
        for t in range(4):
            add("translation_requested", t*250, generation=1, ticket=t, speech_start_us=str(t))
            add("translation_finished", t*250+150, outcome="returned", ticket=t)
        for t in (1000, 1500):
            add("video_enqueue", t, enqueue_ns=t*1000000, clock_pts=t, clock_scale=1000)
        a = dict(speech_start_us="3000000", speech_end_us="4000000", stage="final",
                 speaker=1, language="en", pause_ms=300, split_reason="end_pause", text="They went to the")
        add("recognition", 1590, **a)
        add("translation_requested", 1600, generation=1, ticket=4, speech_start_us="3000000")
        add("recognition", 1780, **dict(a, speech_start_us="4300000", speech_end_us="5300000", text="market."))
        def match(wait):
            return replay(log, 2000000, 6000000, wait, set()).get("compatible", 0)
        self.assertEqual((match(0), match(120), match(250)), (0, 0, 1))
        log[-1]["speaker"] = 2
        self.assertEqual(match(250), 0)
        log[-1]["speaker"] = 1
        # At the second dispatch there is enough lead only if the first
        # answer is already queued. A joined request is not a new opportunity.
        add("translation_submission", 1790, status="queued", ticket=4)
        add("translation_requested", 1800, generation=1, ticket=5, speech_start_us="4300000")
        def staged():
            return replay(log, 2000000, 6000000, 0, {3000000}).get("wrong_staged_budget", 0)
        self.assertEqual(staged(), 0)  # 1.2 s left
        log[8]["clock_pts"] -= 500
        log[9]["clock_pts"] -= 500
        self.assertEqual(staged(), 1)
        log[-1]["joined_from_us"] = "3000000"
        self.assertEqual(staged(), 0)
        log[-1]["joined_from_us"] = ""
        log[-2]["uptime_ns"] = 1801000000
        self.assertEqual(staged(), 0)
        # A late prior completion cannot supply an estimate for a past decision.
        log[7]["uptime_ns"] = 2000000000
        self.assertEqual(match(250), 0)


if __name__ == "__main__":
    unittest.main()

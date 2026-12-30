import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "scripts" / "caption-lab"))
from caption_deadlines import analyze, interpolate


def capture():
    def event(name, ms, **values):
        return dict(event=name, epoch="1", revision="3", uptime_ns=str(ms * 1000000), **values)
    job = dict(ticket="1", generation="2")
    return [
        event("recognition", 700, cue_id="100", stage="final", speech_start_us="100", ready_ns="700000000"),
        event("translation_requested", 750, speech_start_us="100", **job),
        event("translation_finished", 1100, outcome="returned", **job),
        event("translation_submission", 1110, status="queued", **job),
        event("subtitle_presented", 1130, translation_id="1", expected_us="100", clock_error_us="130000"),
    ]


class DeadlineTests(unittest.TestCase):
    def test_original_replaced_in_time_is_not_a_missing_translation(self):
        log = capture()
        log.insert(-1, dict(log[-1], translation_id="", clock_error_us="0"))
        report = analyze(log, 0, 101)
        self.assertEqual(report["displays"], {"provider": 1})
        self.assertEqual(report["coverage"]["counts"], {"translated": 1})

    def test_non_speech_requests_do_not_mask_spoken_fallback(self):
        log = capture()
        log[-1].update(translation_id="")
        log.extend([dict(log[1], ticket="2", speech_start_us=""),
                    dict(log[-1], translation_id="2")])
        report = analyze(log, 0, 101)
        self.assertEqual(report["requests_without_speech_onset"], 1)
        self.assertEqual(report["requests"], {"queued": 1})
        self.assertEqual(report["displays"], {"source_only": 1})
        self.assertTrue(report["coverage"]["gaps"][0]["source_visible"])
        self.assertEqual(report["coverage"]["gaps"][0]["tickets"], ["1"])

    def test_first_missed_stage(self):
        for ms, stage in [(550, "recognition"), (470, "dispatch"), (130, "provider"),
                          (105, "validation"), (90, "presentation"), (80, "on_time"),
                          (-80, "on_time"), (-81, "early")]:
            log = capture()
            log[-1]["clock_error_us"] = str(ms * 1000)
            self.assertEqual(analyze(log, 0, 101)["displays"], {stage: 1})

    def test_joined_and_fallback(self):
        log = capture()
        log.extend([log[-1].copy(), dict(log[-1], expected_us="200", clock_error_us="0"),
                    dict(log[-1], expected_us="300", translation_id="")])
        report = analyze(log, 100, 400)
        self.assertEqual(report["requests"], {"queued": 1})
        self.assertEqual(report["displays"], {"provider": 1, "on_time": 1, "source_only": 1})
        self.assertEqual(report["late"][0]["service_ms"], 350)
        self.assertEqual(analyze(log, 200, 300)["displays"], {"on_time": 1})

    def test_missing_rejected_and_unseen(self):
        log = capture()[:-1]
        def report():
            return analyze(log, 0, 101)["coverage"]["gaps"][0]
        self.assertEqual(report()["stage"], "queued_unseen")
        log[-1].update(status="rejected", reason="numbers")
        self.assertEqual(report()["reason"], "numbers")
        self.assertIsNone(report()["estimated_ready_lead_ms"])
        log.pop()
        log.pop()
        self.assertEqual(report()["stage"], "unfinished")
        log.pop()
        log.append(dict(event="translation_requested", epoch="1", revision="3",
                        generation="2", ticket="2", speech_start_us="300"))
        self.assertEqual(report()["stage"], "no_request")

    def test_no_interpolation_through_stall_or_jump(self):
        self.assertEqual(interpolate([(0, 100), (500000, 500000100)], 250000), 250000100)
        self.assertIsNone(interpolate([(0, 100), (500000, 900000100)], 250000))
        self.assertIsNone(interpolate([(0, 100), (2500000, 2500000100)], 250000))
        self.assertIsNone(interpolate([], 250000))

    def test_drop_is_correlated_with_the_unseen_cue_only(self):
        log = capture()[:-1]
        log.append(dict(event="speech_drop", epoch="1", revision="3", start_us="100",
                        stage="timeline", reason="unreadable", cue_id="100", clock_us="101",
                        deadline_us="110100", text="not for export"))
        gap = analyze(log, 0, 101)["coverage"]["gaps"][0]
        self.assertEqual(gap["display_drop"], dict(stage="timeline", reason="unreadable",
                                                  clock_us="101", deadline_us="110100"))
        log[-1]["cue_id"] = "99"
        self.assertIsNone(analyze(log, 0, 101)["coverage"]["gaps"][0]["display_drop"])
        log[-1].pop("cue_id")
        log[-1].update(stage="renderer", reason="early")
        log.append(dict(capture()[-1], translation_id=""))
        self.assertIsNone(analyze(log, 0, 101)["coverage"]["gaps"][0]["display_drop"])

    def test_voice_decisions_without_transcripts_are_not_missing_lines(self):
        window = dict(event="speech_inference", epoch="1", revision="3", trigger_us="90",
                      vad_reason="transient", asr_reason="not_run", cue_id="")
        log = [window, dict(window, trigger_us="93", vad_reason="speech", asr_reason="low_confidence"),
               dict(window, trigger_us="101"), dict(window, trigger_us="0")]
        report = analyze(log, 0, 101)
        self.assertEqual(report["speech_windows"]["vad_reason"], {"transient":1, "speech":1})
        self.assertEqual(report["speech_windows"]["asr_reason"], {"not_run":1, "low_confidence":1})
        self.assertEqual(report["coverage"]["gaps"], [])

    def test_audio_review_separate_from_transcript_filter(self):
        window = dict(event="speech_inference", epoch="1", revision="3", trigger_us="90",
                      vad_reason="sustained_audio", gate_reason="confirmed_music_sfx",
                      review_us="23000", schedule="normal", attempts="0", asr_reason="not_run", cue_id="")
        report = analyze([window, dict(window, trigger_us="97", gate_reason="review_no_budget",
                                       review_us="0", schedule="fast_busy", attempts="1",
                                       asr_reason="weak_unconfirmed")], 0, 101)
        self.assertEqual(report["speech_windows"]["gate_reason"],
                         {"confirmed_music_sfx": 1, "review_no_budget": 1})
        self.assertEqual(report["review_ms"]["n"], 1)
        self.assertEqual(report["speech_windows"]["schedule"], {"normal": 1, "fast_busy": 1})
        self.assertEqual(report["speech_windows"]["attempts"], {"0": 1, "1": 1})
        self.assertEqual(report["coverage"]["gaps"], [])

    def test_enhancement_retains_raw_fallback(self):
        window = dict(event="speech_inference", epoch="1", revision="3", trigger_us="90",
                      enhancement_model="deepfilternet3", enhancement="mixed", enhancement_us="73000", asr_reason="recognized", cue_id="")
        report = analyze([window, dict(window, trigger_us="97", enhancement="timeout",
                                       enhancement_us="80000")], 0, 101)
        self.assertEqual(report["speech_windows"]["enhancement"], {"mixed": 1, "timeout": 1})
        self.assertEqual(report["speech_windows"]["enhancement_model"], {"deepfilternet3": 2})
        self.assertEqual(report["enhancement_ms"]["n"], 2)

    def test_reject_inconsistent_evidence(self):
        for change in [dict(epoch="2"), dict(uptime_ns="0")]:
            log = capture()
            log[-1].update(change)
            with self.assertRaises(ValueError):
                analyze(log, 0, 101)
        with self.assertRaises(ValueError):
            analyze(capture() + [dict(event="stop", discarded="4")], 0, 101)


if __name__ == "__main__":
    unittest.main()

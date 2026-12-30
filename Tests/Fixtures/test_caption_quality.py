import unittest

from caption_quality import exposure, presentations, score, score_viewer, window


def sample():
    rows = [{"event": "start"}]
    for i in range(1, 605):
        common = dict(epoch="2", revision="1", clock_pts=str(i), clock_scale="1",
                      uptime_ns=str(i * 1_000_000_000))
        rows.append(dict(common, event="audio_enqueue"))
        if i in (1, 2, 3, 602):
            rows.append(dict(common, event="overlay_changed", text="译文", translation_id=str(i)))
        if i == 4:
            rows.append(dict(common, event="overlay_changed", text="source"))
            rows.append(dict(common, event="translation_finished", text="译文", ticket="4"))
    rows.append(dict(event="stop", discarded="0"))
    return rows


class QualityTest(unittest.TestCase):
    def test_display_window(self):
        self.assertEqual(set(window(sample(), 2)), {"2", "3"})

    def test_display_ticket_identity(self):
        events = sample()
        index = next(i for i, row in enumerate(events) if row.get("translation_id") == "3")
        # A repaint counts once. A different translation or session cannot
        # silently replace the evidence associated with that ticket.
        events.insert(index, events[index].copy())
        self.assertEqual(len(window(events, 2)), 2)
        for change in (dict(text="另一句"), dict(epoch="4"), dict(revision="3")):
            events[index] = dict(events[index + 1], **change)
            with self.assertRaises(ValueError):
                window(events, 2)

    def test_partial_missing_and_extra(self):
        refs = [dict(id=str(i), source="reference") for i in range(4)]
        shown = {str(i): "译文" for i in range(4)}
        rows = [dict(id=str(i), verdict=verdict, tickets=str(i) if i < 3 else "")
                for i, verdict in enumerate(("correct", "wrong", "partial", "missing"))]
        rows.append(dict(id="", verdict="extra", tickets="3"))
        result = score(refs, shown, rows)
        self.assertEqual(result["accuracy"], .25)
        self.assertEqual(result["completeness"], .5)
        with self.assertRaises(ValueError):
            score(refs, shown, rows + [rows[-1]])
        with self.assertRaises(ValueError):
            score(refs, shown, rows + [dict(id="", verdict="extra", tickets="0")])

    def test_exposure_uses_uptime(self):
        events = sample()
        self.assertEqual(exposure(events, 2)["appearances"], 2)
        event = next(e for e in events if e.get("translation_id") == "3")
        event["uptime_ns"] = str(2_580_000_000)
        self.assertEqual(exposure(events, 2)["under_600ms"], 1)
        event["uptime_ns"] = str(2_600_000_000)
        self.assertEqual(exposure(events, 2)["under_600ms"], 0)

    def test_reject_invalid_capture(self):
        for change in (dict(epoch="3"), dict(revision="2"), dict(clock_pts="1234"),
                       dict(uptime_ns="999999999999")):
            events = sample()
            events[150].update(change)
            with self.assertRaises(ValueError):
                window(events, 2)
        events = sample()
        events[-1]["discarded"] = "1"
        with self.assertRaises(ValueError):
            window(events, 2)
        with self.assertRaises(ValueError):
            window(sample(), 5)

    def test_coverage_and_accuracy(self):
        refs = [dict(id=str(i), source="reference") for i in range(20)]
        shown = {"1": "text", "2": "other"}
        rows = [dict(id=str(i), verdict="correct", tickets="1") for i in range(19)]
        rows.append(dict(id="19", verdict="missing", tickets=""))
        rows.append(dict(id="", verdict="extra", tickets="2"))
        result = score(refs, shown, rows)
        self.assertEqual(result["accuracy"], .95)
        self.assertEqual(result["completeness"], .95)
        self.assertTrue(result["passed"])
        rows[0]["verdict"] = "partial"
        self.assertFalse(score(refs, shown, rows)["passed"])
        with self.assertRaises(ValueError):
            score(refs, shown, rows[:-1])
        with self.assertRaises(ValueError):
            score(refs, shown, rows[1:])
        rows[0]["tickets"] = "4"
        with self.assertRaises(ValueError):
            score(refs, shown, rows)

    def test_viewer_rates_separate_readability_coverage_and_sync(self):
        refs = [
            dict(id="a", source="first", voice_onset_pts="2"),
            dict(id="b", source="second", voice_onset_pts="3"),
            dict(id="c", source="third", voice_onset_pts="4"),
            dict(id="d", source="fourth"),
        ]
        shown = {"1": (2, "first"), "2": (3, "second"), "3": (4, "third"), "4": (5, "extra")}
        reviews = [
            dict(id="a", verdict="correct", tickets="1", readability="readable"),
            dict(id="b", verdict="correct", tickets="2", readability="fragmented"),
            dict(id="c", verdict="missing", tickets=""),
            dict(id="d", verdict="partial", tickets="3"),
            dict(id="", verdict="extra", tickets="4"),
        ]
        result = score_viewer(refs, shown, reviews, {"1": 2.08, "2": 3.081})
        self.assertEqual(result["sync_rate"], .5)
        self.assertEqual(result["timed"], 2)
        self.assertEqual(result["completeness"], .5)
        self.assertEqual(result["effectiveness"], .2)
        reviews[1].pop("readability")
        result = score_viewer(refs, shown, reviews, {})
        self.assertIsNone(result["effectiveness"])
        self.assertEqual(result["pending_readability"], 1)
        self.assertIsNone(result["sync_rate"])

    def test_sync_uses_first_matching_frame_instead_of_overlay_event(self):
        events = sample()
        index = next(i for i, row in enumerate(events) if row.get("translation_id") == "2")
        events.insert(index + 1, dict(event="subtitle_presented", epoch="2", revision="1",
                                     translation_id="2", expected_us="2000000", clock_error_us="50000"))
        index = next(i for i, row in enumerate(events) if row.get("translation_id") == "3")
        events.insert(index + 1, dict(event="subtitle_presented", epoch="3", revision="1",
                                     translation_id="3", expected_us="3000000", clock_error_us="0"))
        self.assertEqual(presentations(events, window(events, 2), 2), {"2": 2.05})


if __name__ == "__main__":
    unittest.main()

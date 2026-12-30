import io
import json
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "scripts" / "caption-lab"))
from caption_calibration import analyze, main


def samples(split, model="base:one", score=.9, n=100):
    # Accuracy 75% and odds 9:1 give an exact temperature of two.
    return [dict(model=model, group=f"{split}-{i % 5}", split=split,
                 score=score, correct=i % 4 != 3, grade="ABCD"[i % 4]) for i in range(n)]


def feed(rows, **opts):
    with patch("sys.stdin", io.StringIO("\n".join(map(json.dumps, rows)))):
        return analyze(["-"], **opts)["models"]


class CalibrationTests(unittest.TestCase):
    def test_scalar_temperature_and_held_out_metrics(self):
        model = feed(samples("fit") + samples("eval"), thresholds=[.8])["base:one"]
        self.assertEqual(model["status"], "evaluated")
        self.assertAlmostEqual(model["temperature"], 2.)
        raw, calibrated = model["eval"]["raw"], model["eval"]["calibrated"]
        self.assertAlmostEqual(raw["ece"], .15)
        self.assertAlmostEqual(raw["brier"], .21)
        self.assertAlmostEqual(calibrated["ece"], 0.)
        self.assertAlmostEqual(calibrated["brier"], .1875)
        self.assertEqual(raw["thresholds"][0]["kept_incorrect"], 25)
        self.assertEqual(calibrated["thresholds"][0]["dropped_correct"], 75)
        self.assertEqual(model["eval"]["grades"]["D"]["incorrect"], 25)

    def test_separate_exact_model_keys_and_no_tuning_on_eval(self):
        # Fit two models on the same recordings but with different scores.
        rows = samples("fit") + samples("fit", "base:two", .75)
        held_out = samples("eval") + samples("eval", "base:two", .75)
        before = feed(rows + held_out)
        after = feed(rows + [dict(r, correct=not r["correct"]) for r in held_out])
        self.assertAlmostEqual(before["base:one"]["temperature"], 2.)
        self.assertAlmostEqual(before["base:two"]["temperature"], 1.)
        for name in before:
            self.assertEqual(before[name]["temperature"], after[name]["temperature"])
            self.assertNotEqual(before[name]["eval"]["calibrated"]["brier"],
                                after[name]["eval"]["calibrated"]["brier"])

    def test_same_recording_in_different_files_and_splits_is_rejected(self):
        with tempfile.TemporaryDirectory() as directory:
            fit = Path(directory) / "fit.ndjson"
            test = Path(directory) / "eval.ndjson"
            fit.write_text(json.dumps(samples("fit", n=1)[0]))
            for model in ("base:one", "base:two"):
                row = dict(samples("eval", model, n=1)[0], group=" fit-0 ", noise="changed")
                test.write_text("\n" + json.dumps(row))
                with self.assertRaisesRegex(ValueError, "eval.ndjson:2 recording group"):
                    analyze([fit, test])

    def test_endpoints_unequal_bins_and_inclusive_threshold(self):
        rows = [dict(samples("eval", n=1)[0], score=p, correct=y)
                for p, y in [(0, False), (.25, False), (.25, True), (.5, True), (1, True)]]
        report = feed(rows, bins=2, thresholds=[0, .25, .5, 1])["base:one"]
        raw = report["eval"]["raw"]
        self.assertAlmostEqual(raw["ece"], (.5 + .5) / 5)
        self.assertAlmostEqual(raw["brier"], (.25 ** 2 + .75 ** 2 + .5 ** 2) / 5)
        self.assertEqual(raw["thresholds"][0]["dropped_incorrect"], 0)
        self.assertEqual(raw["thresholds"][1], dict(threshold=.25, kept_correct=3,
                         kept_incorrect=1, dropped_correct=0, dropped_incorrect=1))
        self.assertEqual(raw["thresholds"][-1]["kept_correct"], 1)

    def test_insufficient_support_and_non_finite_optima_only_report_observations(self):
        fit, held_out = samples("fit"), samples("eval")
        for rows, reason in [
            (held_out, "missing_fit"),
            (fit, "missing_eval"),
            (fit[:80] + held_out, "too_few_fit_rows"),
            (fit + held_out[:40], "too_few_eval_rows"),
            ([dict(r, group="origin") for r in fit] + held_out, "too_few_fit_groups"),
            (fit + [dict(r, group="origin") for r in held_out], "too_few_eval_groups"),
            (fit + [dict(r, correct=True) for r in held_out], "too_few_eval_examples_per_class"),
            ([dict(r, correct=True) for r in fit] + held_out, "too_few_fit_examples_per_class"),
            (samples("fit", score=.5) + held_out, "no_finite_positive_optimum"),
            (samples("fit", score=.2) + held_out, "no_finite_positive_optimum"),
            ([dict(r, score=int(r["correct"])) for r in fit] + held_out, "no_finite_positive_optimum"),
        ]:
            with self.subTest(reason=reason):
                model = feed(rows)["base:one"]
                self.assertEqual(model["status"], "raw_only")
                self.assertIn(reason, model["reasons"])
                self.assertNotIn("temperature", model)
                self.assertNotIn("calibrated", model["eval"])
                self.assertIn("raw", model["eval"] if model["eval"]["n"] else model["fit"])

    def test_saturated_scores_still_have_finite_metrics(self):
        rows = samples("fit", score=1.) + samples("eval", score=0.)
        model = feed(rows)["base:one"]
        json.dumps(model, allow_nan=False)
        self.assertGreater(model["temperature"], 1.)
        self.assertAlmostEqual(model["eval"]["raw"]["brier"], .75)

    def test_invalid_rows_fail_with_line_numbers(self):
        valid = samples("fit", n=1)[0]
        for values in [dict(model=" "), dict(group=None), dict(split="test"), dict(correct=1),
                       dict(score=True), dict(score=float("nan")), dict(score=float("inf")),
                       dict(score=1.1), dict(score=-.1), dict(grade="unknown")]:
            with self.subTest(values=values), self.assertRaisesRegex(ValueError, "-:2 invalid"):
                feed([valid, dict(valid, **values)])
        for line in ("{", "[]", "{}"):
            with patch("sys.stdin", io.StringIO(line)), self.assertRaisesRegex(ValueError, "-:1"):
                analyze(["-"])
        for opts in ({"bins": 0}, {"thresholds": [float("nan")]}, {"thresholds": []}):
            with self.assertRaises(ValueError):
                feed([valid], **opts)
        with self.assertRaisesRegex(ValueError, "no observations"):
            feed([])

    def test_cli_with_eval_only_and_unused_transcript(self):
        row = dict(samples("eval", n=1)[0], text="private dialogue")
        with patch("sys.argv", ["program", "-", "--thresholds", ".4", ".55", "--bins", "4"]), \
                patch("sys.stdin", io.StringIO(json.dumps(row))), patch("sys.stdout", io.StringIO()) as out:
            main()
        self.assertNotIn("private dialogue", out.getvalue())
        result = json.loads(out.getvalue())
        self.assertEqual(result["bins"], 4)
        model = result["models"]["base:one"]
        self.assertEqual(model["status"], "raw_only")
        self.assertEqual(len(model["eval"]["raw"]["thresholds"]), 2)


if __name__ == "__main__":
    unittest.main()

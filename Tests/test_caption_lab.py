import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "scripts" / "caption-lab"))
from caption_lab import cases


class CaptionLabTest(unittest.TestCase):
    def setUp(self):
        source = dict(event='recognition', stage='final', language='en', epoch='1', revision='1', speaker='unknown')
        self.events = [
            dict(source, speech_start_us='10', speech_end_us='30', text='The park opened.'),
            dict(source, speech_start_us='40', speech_end_us='70', text='It has a lack.'),
            dict(event='translation_requested', epoch='1', revision='1', generation='2',
                 ticket='8', text='It has a lack.', speech_start_us='40')]
        self.fix = dict(sha256='run', onset_us='40', original='It has a lack.',
                        corrected='It has a lake.', provenance='checked transcript')

    def rows(self, *refs):
        return list(cases(self.events, 'run', refs, 0, 100))

    def test_matched_edits_and_unchanged_context(self):
        _, arms = self.rows(self.fix)[0]
        self.assertEqual(arms['A'], ('It has a lack.', ''))
        self.assertEqual(arms['B'], ('It has a lack.', 'The park opened.'))
        self.assertEqual(arms['C'], ('It has a lake.', ''))
        self.assertEqual(arms['D'], ('It has a lake.', 'The park opened.'))
        self.assertEqual(set(self.rows()[0][1]), {'A', 'B'})

    def test_refuse_misattributed_reference(self):
        for fields in [dict(sha256='other'), dict(original='other'), dict(provenance=''),
                       dict(onset_us=90), dict(corrected='')]:
            with self.assertRaises(ValueError):
                self.rows(dict(self.fix, **fields))
        with self.assertRaises(ValueError):
            self.rows(self.fix, self.fix)

    def test_never_cross_known_speaker_or_count_retry_as_original(self):
        self.events[0]['speaker'] = 1
        self.assertEqual(self.rows()[0][1]['B'][1], '')
        self.events[-1]['context_mode'] = 'retry'
        self.assertFalse(self.rows())
        self.events[-1]['context_mode'] = 'none'
        self.events[-1]['joined_from_us'] = '10'
        self.assertFalse(self.rows())


class ContextReportTest(unittest.TestCase):
    def test_decisions_and_explicit_fallback(self):
        from caption_context_report import report

        class Engine:
            def instruction(self, job, text, previous):
                return ('static' + previous, text)

        jobs = [dict(epoch=1, revision=1, generation=1, event='translation_requested',
                     ticket=str(i), speech_start_us=onset, context_mode=mode, text='probe')
                for i, (onset, mode) in enumerate([(1, 'none'), (2, 'readonly'), (2, 'retry')])]
        cues = [dict(event='recognition', stage='final', speech_start_us=i, text='probe')
                for i in [1, 2]]
        result = report(cues + jobs, Engine(), 0, 3)
        self.assertEqual(result['modes'], {'none': 1, 'readonly': 1, 'retry': 1})
        self.assertEqual(result['equal_adjacent_instructions'].get('actual', 0), 0)
        self.assertEqual(result['equal_adjacent_instructions']['off'], 2)
        with self.assertRaises(ValueError):
            report(cues + jobs[:1] + jobs[2:], Engine(), 0, 3)
        del jobs[1]['context_mode']
        with self.assertRaises(ValueError):
            report(cues + jobs, Engine(), 0, 3)

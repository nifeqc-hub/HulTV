"""Offline regression checks for short and sustained Android ASR traces."""
import json
from pathlib import Path
import tempfile
import unittest

from results import collect, units


class MeasurementTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.path = Path(tmp.name)
        self.ref = dict(ref='歡迎 NBA', start=100, end=900)
        (self.path/'references.json').write_text(json.dumps({'mixed':self.ref}))

    def test_first_draw_does_not_substitute_for_final(self):
        (self.path/'zip-mixed-asr.log').write_text(
            'ASR pts=300000 from=100000 to=290000 final=0 text=欢迎\n'
            'HUD pts=500000 lag=120000 rows=[{"body":"欢迎"}]\n'
            'HUD pts=1600000 lag=-1 rows=[]\n'
            'finish clock=10000000 frames=480000 discarded=0 busyUs=3400000\n')
        case, = collect([self.path])
        self.assertEqual((case['firstMs'], case['screenMs'], case['visibleMs']), (200,400,1100))
        self.assertIsNone(case['finalMs'])
        self.assertIsNone(case['screenErrors'])
        self.assertEqual(case['errors'], 5)
        self.assertEqual(case['pushMsPerSec'], 340)

    def test_dropped_final_is_counted_separately_from_decoder_errors(self):
        (self.path/'whisper-mixed-asr.log').write_text(
            'ASR pts=800000 from=100000 to=400000 final=1 text=欢迎\n'
            'HUD pts=820000 lag=420000 rows=[{"body":"欢迎"}]\n'
            'ASR pts=3750000 from=500000 to=900000 final=1 text=NBA\n'
            'finish clock=5000000\n')
        case, = collect([self.path])
        self.assertEqual((case['errors'],case['screenErrors']), (0,3))
        self.assertEqual((case['finalCount'],case['screenCount']), (2,1))

    def test_cumulative_samples(self):
        (self.path/'variant.txt').write_text('single\n')
        (self.path/'continuous.json').write_text(json.dumps({'continuous':self.ref}))
        log = self.path/'zip-continuous-asr.log'
        raw = ('AudioPath: primeMs=6220\n'
               'ASR pts=1350000 from=100000 to=900000 final=1 text=欢迎 nba!\n'
               'AudioPath: checkpoint=10 pts=10010000 frames=480000 discarded=0 cpuMs=10200\n')
        log.write_text(raw)
        early, = collect([self.path])
        self.assertFalse(early['complete'])
        self.assertEqual([item['checkpoint'] for item in early['checkpoints']], [10])
        log.write_text(raw+'AudioPath: cpuMs=92000\n'
                       'IPTVAudioProbe: finish clock=60020000 frames=2880000 discarded=0\n')
        case, = collect([self.path])
        self.assertEqual(case['variant'], 'single')
        self.assertEqual(case['errors'], 0)
        self.assertEqual(case['finalMs'], 450)
        self.assertEqual(case['processedMs'], 60000)
        self.assertEqual([item['checkpoint'] for item in case['checkpoints']], [10,60])
        self.assertEqual([item['cpuMs'] for item in case['checkpoints']], [10200,92000])
        self.assertFalse(case['closed'])
        self.assertFalse(case['release'])

    def test_reject_changed_reference(self):
        other = self.path/'second'
        other.mkdir()
        (other/'references.json').write_text(json.dumps({'mixed':dict(self.ref, start=120)}))
        with self.assertRaises(ValueError):
            collect([self.path,other])
        self.assertEqual(units('歡迎 NBA', 'continuous'),units('欢迎 nba', 'mixed'))


if __name__ == '__main__':
    unittest.main()

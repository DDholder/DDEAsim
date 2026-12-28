"""U5 生产工作台。将 M2 切到 M3 并逐项对照已提交的外设记录。"""
import os
from pathlib import Path
import shutil
import tempfile
import unittest

from webview2_g2 import HOST, ROOT, UI, exercise, read, recorded_frames
from webview2_topology import evidence
from webview2_joint import wired_run


CASE = ROOT / 'tests/control/unified/joint'


class WebView2Hardware(unittest.TestCase):
    def test_wired_adc_isr_pwm(self):
        frames, events = wired_run(self, 'adc_isr_pwm', 'wired-adc', 801, 3)
        for source, offset in [('adc.trigger', 0), ('adc.latch', 1), ('adc.ready', 3),
                               ('isr.start', 3), ('isr.write', 11), ('pwm.load', 0)]:
            seq = [e for e in events if e['source'] == source]
            self.assertEqual(len(seq), 4)
            for i, event in enumerate(seq):
                self.assertAlmostEqual(event['eventTime'], (i * 100 + offset) * 1e-7, places=15)
        self.assertEqual([(e['period'], e['right']) for e in events if e['source'] == 'pwm.load'],
                         [(100, 0), (100, 60), (100, 60), (100, 35)])
        values = [r['values'] for r in frames]
        self.assertEqual(values[405]['Y["ADC1"]'], 0.6)
        self.assertEqual(values[406]['Y["ADC1"]'], 89 / 255)
        self.assertEqual(values[421]['Y["ISR1"]'], 0.6)
        self.assertEqual(values[422]['Y["PWM1"]'], 89 / 255)
        self.assertEqual(values[599]['D["PWM1"]'], 0.6)
        self.assertEqual(values[600]['D["PWM1"]'], 0.35)

    def test_m3_hardware_timing(self):
        with tempfile.TemporaryDirectory() as work:
            folder = Path(work)
            for name in ['m2.ddec', 'buck-model.json', 'controller.ddea']:
                shutil.copyfile(CASE / name, folder / name)
            data, _ = exercise(folder / 'm2.ddec', driver=Path(__file__).with_suffix('.js'),
                               ui_dir=Path(os.getenv('DDEA_TOPOLOGY_UI', UI)))
            evidence('hardware-m3', dict(host=str(HOST), smoke=read(folder / 'smoke.json'), result=data))
            for name in ['m2.ddec', 'controller.ddea']:
                self.assertEqual((folder / name).read_bytes(), (CASE / name).read_bytes())
            expected = read(CASE / 'm3.ddec')
            for name, value in expected.items():
                if name != 'view':
                    self.assertEqual(data['frozen'][name], value, name)
            self.assertNotEqual(data['original'], data['plan'])
            run = Path(data['completed']['outDir'])
            self.assertTrue(run.parent.samefile(folder / '.ddea_runs'))
            manifest = read(run / 'manifest.json')
            self.assertEqual((manifest['S'], manifest['D']), (2001, 2001))
            self.assertEqual(manifest['worker']['planDigest'], data['plan'])
            events = [e for frame in recorded_frames(run) for e in frame['events']]
            self.assertEqual(len(events), data['count'])
            self.assertIn('积分=', data['detail'])
            self.assertEqual([s['n'] for s in data['samples']], [0, 1, 2, 3, 1999])
            for sample in data['samples']:
                self.check_sample(sample, events)
            print(f"M3 共 2,001 帧和 {len(events)} 条事件，计划 {data['plan']}", flush=True)

    def check_sample(self, sample, events):
        start = 100 * sample['n']
        for row in sample['rows']:
            event = events[row['sequence']]
            self.assertEqual(event['source'], row['source'])
            self.assertEqual(row['event']['time'], event['eventTime'])
            self.assertEqual(row['event']['stateChanges'], {k: v for k, v in event.items() if k not in ('eventTime', 'source')})
        by_name = {r['source']: r for r in sample['rows']}
        for key, offset in [('adc.trigger', 0), ('adc.latch', 1), ('adc.ready', 3),
                            ('isr.start', 3), ('control.sample', 3), ('isr.write', 11)]:
            data = by_name[key]['event']['stateChanges']
            self.assertEqual(data['hardwareTick'], start + offset)
            self.assertEqual(data.get('sourceTick', start), start)
        ready = by_name['adc.ready']
        self.assertIn('量化码 ' + str(ready['event']['stateChanges']['code']), ready['text'])
        self.assertEqual(by_name['control.sample']['event']['stateChanges']['inputs']['measurement'],
                         ready['event']['stateChanges']['right'])
        commits = [r for r in sample['rows'] if r['commit']]
        if sample['n'] == 1999:
            self.assertFalse(commits)
            self.assertIn('尚无后续装载', sample['status'])
        else:
            self.assertEqual(len(commits), 1)
            load = commits[0]['event']
            self.assertEqual(load['source'], 'pwm.load')
            self.assertEqual(load['stateChanges']['hardwareTick'], start + 100)
            self.assertEqual(load['stateChanges']['right'], by_name['isr.write']['event']['stateChanges']['shadow'])
            self.assertIn('gate.duty', by_name)


if __name__ == '__main__':
    unittest.main()

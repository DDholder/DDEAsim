"""Q05 自空白工作台搭建分压器，核对真实示波器、保存记录与 CLI 重放。"""
import os
import json
import re
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from webview2_g2 import HOST, UI, exercise, read, recorded_frames
import webview2_topology as topology


def drive(entry, mode):
    result, _ = exercise(entry, editor=mode, driver=Path(__file__).with_suffix('.js'),
                         ui_dir=Path(os.getenv('DDEA_TOPOLOGY_UI', UI)))
    topology.evidence('divider-' + mode, dict(host=str(HOST), smoke=read(entry.parent / 'smoke.json'), result=result))
    return result


class WebView2Divider(unittest.TestCase):
    def test_engineering_power(self):
        with tempfile.TemporaryDirectory() as work:
            seed = Path(work) / 'empty.ddec'
            seed.write_text(json.dumps(dict(schemaVersion='1.0', interfaceVersion='1.0', projectId='empty',
                                            kind='circuit', ports=[], components=[], connections=[])), encoding='utf8')
            with patch.dict(os.environ, {'DDEA_SMOKE_SAVE_CIRCUIT': 'power.ddec'}):
                result = drive(seed, 'engineering')
            parts = {part['id']: part for part in read(seed.with_name('power.ddec'))['components']}
            source, upper = (parts[result[key]] for key in ('source', 'upper'))
            self.assertEqual((source['modelLevel'], source['internalResistance']), ('engineering', 1))
            self.assertEqual(upper['powerRole'], 'loss')
            self.check_readings(result['record'], 8, upper['n'], '0')
            self.assertIn('66.67%', result['efficiency'])
            self.assertRegex(result['watts'], r'^4(?:\.0+)?\s*W$')

    def test_ammeter(self):
        with tempfile.TemporaryDirectory() as work:
            seed = Path(work) / 'empty.ddec'
            seed.write_text(json.dumps(dict(schemaVersion='1.0', interfaceVersion='1.0', projectId='empty',
                                            kind='circuit', ports=[], components=[], connections=[])), encoding='utf8')
            with patch.dict(os.environ, {'DDEA_SMOKE_SAVE_CIRCUIT': 'meter.ddec'}):
                result = drive(seed, 'ammeter')
            placement = read(seed.with_name('meter.ddec'))['view']['components'][result['meter']]
            self.assertEqual((placement['width'], placement['height']), (72, 50))
            for reading in result['readings']:
                self.assertRegex(reading, r'^2(?:\.0+)?\s*A$')

    def check_readings(self, row, expected, p, n):
        self.assertEqual(row['key'], topology.channel('V', p, n))
        self.assertGreater(row['tracks'], 0)
        self.assertEqual(len(row['readings']), 2)
        for text in row['readings']:
            match = re.fullmatch(r'([+-]?(?:\d+(?:\.\d*)?|\.\d+)(?:[eE][+-]?\d+)?)\s*V', text.replace('−', '-'))
            self.assertIsNotNone(match, text)
            self.assertAlmostEqual(float(match[1]), expected, delta=1e-6)

    def test_blank_divider(self):
        with tempfile.TemporaryDirectory() as work:
            # 宿主的冒烟另存目标以启动工程为根。此空壳无预设元件、实验和外部依赖。
            seed = Path(work) / 'empty.ddec'
            initial = dict(schemaVersion='1.0', interfaceVersion='1.0', projectId='empty', kind='circuit',
                           ports=[], components=[], connections=[])
            seed.write_text(json.dumps(initial), encoding='utf8')
            with patch.dict(os.environ, {'DDEA_SMOKE_SAVE_CIRCUIT': 'divider.ddec'}):
                result = drive(seed, 'blank')
            self.assertEqual(read(seed), initial)
            entry = seed.with_name('divider.ddec')
            self.assertEqual(Path(result['saved']['path']), entry)
            saved = read(entry)
            self.assertEqual(saved, result['exported'])
            parts = {c['id']: c for c in saved['components']}
            vs, r1, r2 = (parts[result[k]] for k in ('source', 'upper', 'lower'))
            self.assertEqual((vs['value'], r1['value'], r2['value']), (12, 1000, 2000))
            self.assertEqual(vs['n'], '0')
            self.assertEqual(r2['n'], '0')
            self.assertEqual(vs['p'], r1['p'])
            mid = r1['n']
            self.assertEqual(mid, r2['p'])
            self.assertEqual(len({mid, '0', vs['p']}), 3)
            rows = result['records']
            expected = [('正接', 8, mid, '0'), ('反接', -8, '0', mid), ('同网', 0, mid, mid),
                        ('调阻', 6, mid, '0'), ('撤销', 8, mid, '0')]
            self.assertEqual(len({row['result']['id'] for row in rows}), len(expected))
            for row, (label, value, p, n) in zip(rows, expected, strict=True):
                self.assertEqual(row['label'], label)
                self.check_readings(row, value, p, n)
                for part in row['frozen']['components']:
                    wanted = dict(parts[part['id']])
                    if label == '调阻' and part['id'] == r2['id']:
                        wanted['value'] = 1000
                    self.assertEqual(part, wanted)
            self.assertEqual(rows[-1]['planDigest'], rows[0]['planDigest'])
            self.assertNotEqual(rows[-2]['planDigest'], rows[-1]['planDigest'])
            reopened = drive(entry, 'reopen')
            self.check_readings(reopened, 8, mid, '0')
            self.assertEqual(reopened['planDigest'], rows[-1]['planDigest'])
            run = topology.WebView2Topology.check_run(self, entry, reopened)
            reference = {topology.channel('V', mid, '0'): 8.0, topology.channel('I', vs['id']): -0.004,
                         topology.channel('I', r1['id']): 0.004, topology.channel('I', r2['id']): 0.004}
            count = 0
            errors = {key: 0.0 for key in reference}
            for frame in recorded_frames(run):
                count += 1
                for key, expected_value in reference.items():
                    measured = frame['values'][key]
                    self.assertAlmostEqual(measured, expected_value, delta=1e-8)
                    errors[key] = max(errors[key], abs(measured - expected_value))
            self.assertEqual(count, read(run / 'manifest.json')['D'])
            self.assertGreater(count, 0)
            proof = dict(frames=count, reference=reference, errors=errors, replay=True,
                         readings={row['label']: row['readings'] for row in [*rows, reopened]})
            topology.evidence('divider-Q05', proof)
            print(json.dumps(proof, ensure_ascii=False), flush=True)


if __name__ == '__main__':
    unittest.main()

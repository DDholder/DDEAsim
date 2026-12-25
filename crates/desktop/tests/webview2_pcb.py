"""PCB 工作台定向桌面验收。使用真实 WebView2、临时文件与独立 CLI 记录。"""
import base64
import hashlib
import json
import os
from pathlib import Path
import shutil
import tempfile
import unittest
from unittest.mock import patch

from webview2_g2 import CASE, ROOT, UI, cli, exercise, read

PCB = ROOT / 'tests/pcb'
DRIVER = ROOT / 'ui/packages/workbench/tests/pcb_webview.js'


def prepare(base, name):
    study = read(PCB / 'studies' / (name + '.json'))
    source = PCB / 'studies' / study['boardPath']
    study['boardPath'] = source.name
    shutil.copyfile(source, base / source.name)
    entry = base / (name + '.json')
    entry.write_text(json.dumps(study, ensure_ascii=False), encoding='utf8')
    return entry


def drive(folder, mode, **options):
    with patch.dict(os.environ, {'DDEA_SMOKE_PCB_' + k.upper(): str(v) for k, v in options.items()}):
        result, _ = exercise(folder / 'buck_coupled.ddec', editor='pcb-' + mode,
                             driver=DRIVER, ui_dir=Path(os.getenv('DDEA_PCB_UI', UI)))
    shots = result.pop('shots')
    if target := os.getenv('DDEA_PCB_EVIDENCE'):
        destination = Path(target)
        destination.mkdir(exist_ok=True, parents=True)
        (destination / (mode + '.json')).write_text(
            json.dumps(result, ensure_ascii=False, indent=2), encoding='utf8')
        for key, raw in shots.items():
            if key not in {'v09-current', 't01-pair', 'v07-pair', 'eka-top'}:
                raise AssertionError('不支持的画布证据标识')
            (destination / (key + '.png')).write_bytes(base64.b64decode(raw, validate=True))
    return result


class WebView2Pcb(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.folder = Path(temp.name) / '工作台'
        shutil.copytree(CASE, self.folder, ignore=shutil.ignore_patterns('.ddea_runs'))

    def test_workbench(self):
        source = prepare(self.folder, 'v09')
        board = self.folder / read(source)['boardPath']
        before = hashlib.sha256(board.read_bytes()).hexdigest()
        output = self.folder / '另存分析.json'
        result = drive(self.folder, 'v09', open=source.name, save=output.name)
        data = result['data']
        self.assertEqual(data['open']['boardSha256'], before)
        self.assertEqual(hashlib.sha256(board.read_bytes()).hexdigest(), before)
        self.assertEqual(data['id'], '00000000-0000-4000-8000-000000000009')
        self.assertGreater(data['hotspot'], 0)
        self.assertAlmostEqual(data['mean'], 10 / (0.5 * 0.035), delta=2)
        self.assertEqual([p['sequence'] for p in result['progress']], list(range(1, 11)))
        self.assertEqual(len([r for r in result['results'] if r['action'] == 'run']), 1)
        rerun = cli('pcb', 'run', output, '--out', self.folder / 'cli')['record']
        verified = cli('pcb', 'verify', data['run']['dir'])['record']
        self.assertEqual(rerun['inputDigest'], verified['inputDigest'])
        self.assertEqual(verified['inputDigest'], data['run']['digest'])
        for left, right in zip(verified['paths'][0]['levels'], rerun['paths'][0]['levels'], strict=True):
            for key in ('voltageDropV', 'resistanceOhm', 'copperLossW'):
                reference = right['solution'][key]
                self.assertAlmostEqual(left['solution'][key], reference, delta=abs(reference) * 1e-6 + 1e-9)
            for a, b in zip(left['solution']['vias'], right['solution']['vias'], strict=True):
                self.assertEqual(a['id'], b['id'])
                self.assertEqual(a['layers'], b['layers'])
                self.assertAlmostEqual(a['currentA'], b['currentA'], delta=abs(b['currentA']) * 1e-6 + 1e-6)
        voltage = verified['paths'][0]['levels'][-1]['solution']['voltageDropV']
        self.assertAlmostEqual(data['voltage'] * 1e-3, voltage, delta=1e-9)

    def test_compare(self):
        source = prepare(self.folder, 'v07')
        original = self.folder / '均匀铜条'
        record = cli('pcb', 'run', prepare(self.folder, 't01'), '--out', original)['record']
        report = self.folder / '两版对照.md'
        result = drive(self.folder, 'compare', open=source.name, history=original.name, export=report.name)
        data = result['data']
        self.assertEqual(data['first']['runId'], record['runId'])
        self.assertAlmostEqual(data['t01'], 49.142857, delta=1e-5)
        comparison = cli('pcb', 'compare', original, data['second']['dir'])['comparison']
        self.assertTrue(comparison['comparable'])
        self.assertGreater(comparison['copperLossW']['change'], 0)
        self.assertTrue(comparison['copperLossW']['resolved'])
        self.assertEqual(data['loss'], '增大')
        self.assertIn(data['first']['runId'], report.read_text(encoding='utf8'))
        self.assertIn(data['second']['runId'], report.read_text(encoding='utf8'))

    def test_eka(self):
        result = drive(self.folder, 'eka')
        data = result['data']
        self.assertEqual(data['first']['demoCase'], 't04-gnd-a')
        self.assertEqual(data['second']['demoCase'], 't04-gnd-b')
        self.assertEqual(data['first']['boardSha256'], data['second']['boardSha256'])
        self.assertEqual(data['first']['boardSha256'], read(PCB / 'studies/t04-gnd-a.json')['boardSha256'])
        self.assertNotEqual(data['instance'], '未提供')
        self.assertEqual(data['variable'], read(PCB / 'studies/t04-gnd-b.json')['researchVariable'])
        self.assertLessEqual(data['cancelMs'], 5000)
        self.assertFalse(list((self.folder / 'pcb-runs').glob('*/manifest.json')))


if __name__ == '__main__':
    unittest.main()

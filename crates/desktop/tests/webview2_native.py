"""U6 以工程夹具的独立副本验证授权、逐端口调试、同拍差异和历史读回。"""
import json
import os
from pathlib import Path
import shutil
import tempfile
import unittest

from webview2_g2 import HOST, ROOT, UI, exercise, read
from webview2_topology import evidence


CASE = ROOT / 'tests/control/unified/joint'


class WebView2Native(unittest.TestCase):
    def test_cblock_vectors(self):
        with tempfile.TemporaryDirectory() as work:
            folder = Path(work)
            names = ['native.ddea', 'native.c', 'native.h', 'dual.ddec', 'dual-controller.ddea', 'buck-model.json']
            for name in names:
                shutil.copyfile(CASE / name, folder / name)
            inputs = [read(CASE / name) for name in ['vectors.json', 'native-dual.json']]
            script = Path(__file__).with_suffix('.js').read_text(encoding='utf8')
            driver = folder / 'driver.js'
            driver.write_text('const vectorsForTest = ' + json.dumps(inputs) + ';\n' + script, encoding='utf8')
            data, _ = exercise(folder / 'native.ddea', driver=driver, ui_dir=Path(os.getenv('DDEA_TOPOLOGY_UI', UI)))
            evidence('native-uc23', dict(host=str(HOST), smoke=read(folder / 'smoke.json'), result=data))
            for name in names:
                self.assertEqual((folder / name).read_bytes(), (CASE / name).read_bytes())
            self.assertEqual(data['header'].replace('\r\n', '\n'), (CASE / 'native.h').read_text(encoding='utf8'))
            self.assertEqual(data['opened'], data['independent']['runId'])
            self.assertEqual(data['sent'], 2)
            for kind, supplied in zip(['independent', 'joint'], inputs):
                sample = data[kind]
                run = Path(sample['dir'])
                self.assertTrue(run.parent.samefile(folder / '.ddea_runs'))
                manifest = read(run / 'manifest.json')
                self.assertEqual(manifest['runId'], sample['runId'])
                self.assertTrue(manifest['recordComplete'])
                self.assertEqual(manifest['D'], sample['frames'])
                self.assertEqual(read(run / 'snapshot/input.json')['nativeInput']['vectors'], supplied)
                events = [json.loads(row) for row in (run / 'events.jsonl').read_text(encoding='utf8').splitlines()]
                self.assertEqual(len(events), sample['count'])
                for row in sample['rows']:
                    event = row['event']
                    expected = events[event['sequence']]
                    self.assertEqual(event['stateChanges'], expected)
                    self.assertEqual(expected['source'], 'cblock.step')
                    self.assertIn(str(expected['tick']) + ' ps', row['detail'])
                    self.assertAlmostEqual(float(row['cells'][1]), expected['outputs']['duty'], places=5)
                    if kind == 'joint':
                        reference = expected['referenceOutputs']['duty']
                        self.assertAlmostEqual(float(row['cells'][3]), reference, places=5)
                        self.assertAlmostEqual(float(row['cells'][4]), expected['outputs']['duty'] - reference, places=5)
                    else:
                        self.assertEqual(row['cells'][2:], ['—', '—', '—'])
                        self.assertEqual(expected['outputs']['calls'], 1 if expected['path'] == ['ctrlA'] else 3)
                print(f"{sample['label']}，共 {sample['frames']} 帧和 {len(events)} 条事件。", flush=True)
            self.assertTrue(any(row.get('first') for row in data['joint']['rows']))


if __name__ == '__main__':
    unittest.main()

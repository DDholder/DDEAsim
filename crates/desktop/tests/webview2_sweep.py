"""U8 工作台加载真实 CLI 的 L1 清单和独立合成外部夹具。全程不使用样机数据。"""
import json
import math
import os
from pathlib import Path
import shutil
import tempfile
import unittest

from webview2_g2 import HOST, ROOT, UI, exercise, read
from webview2_topology import evidence


class WebView2Sweep(unittest.TestCase):
    def test_uc28_sweep(self):
        fixtures = ROOT / 'tests/control/unified/sweep'
        with tempfile.TemporaryDirectory() as work:
            folder = Path(work)
            entry = folder / 'second-order.ddea'
            shutil.copyfile(ROOT / 'tests/control/unified/independent' / entry.name, entry)
            driver = folder / 'driver.js'
            script = Path(__file__).with_suffix('.js').read_text(encoding='utf8')
            outputs = {fmt: str(folder / filename) for fmt, filename in
                       [('json', 'comparison.json'), ('markdown', 'comparison.md'), ('html', 'comparison.html')]}
            files = dict(l1=(fixtures / 'l1-result.json').read_text(encoding='utf8'),
                         external=(fixtures / 'external-synthetic.json').read_text(encoding='utf8'), outputs=outputs)
            driver.write_text('const sweepFiles = ' + json.dumps(files) + ';\n' + script, encoding='utf8')
            data, _ = exercise(entry, driver=driver, ui_dir=Path(os.getenv('DDEA_TOPOLOGY_UI', UI)))
            evidence('sweep-uc28', dict(host=str(HOST), smoke=read(folder / 'smoke.json'), result=data))
            self.assertIn('样机待验', data['missing'])
            self.assertIn('合成外部夹具', data['synthetic'])
            self.assertIn('未达到稳态', data['gaps'])
            self.assertIn('合成缺测点', data['gaps'])
            self.assertIn('不确定度', data['sources'])
            self.assertIn('两档注入峰值', data['sources'])
            self.assertEqual(data['rows'], 11)
            self.assertAlmostEqual(float(data['rad']) / float(data['hz']), math.tau, delta=0.01)
            for paths in data['chart']:
                self.assertTrue(any(p.count('M') == 2 for p in paths))
            report = read(Path(outputs['json']))['sweepOverlay']
            self.assertEqual(report['comparisons'], [data['comparison']])
            self.assertEqual(report['comparisons'][0]['compared'], 2)
            self.assertIsNone(report['comparisons'][0]['differences'][4]['gainDb'])
            self.assertEqual([r['sourceKind'] for r in report['curves']], ['L1_injection', 'software'])
            self.assertEqual(json.loads(report['curves'][0]['operatingCondition']['evidence']['manifestJson']),
                             json.loads(files['l1']))
            for fmt, path in outputs.items():
                text = Path(path).read_text(encoding='utf8')
                for marker in ['合成外部夹具', '未达到稳态', '不确定度', '两档注入峰值', '样机待验']:
                    self.assertIn(marker, text)
                if os.getenv('DDEA_TOPOLOGY_EVIDENCE'):
                    shutil.copyfile(path, Path(os.environ['DDEA_TOPOLOGY_EVIDENCE']) / Path(path).name)
            print('L1 与合成外部夹具共 11 次交越、2 点可比。三种报告均保留缺测与来源。', flush=True)


if __name__ == '__main__':
    unittest.main()

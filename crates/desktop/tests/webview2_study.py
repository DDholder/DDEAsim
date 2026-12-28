"""U7 只读加载本次 CLI 的 PFC 与 LLC 批量、单案与实际波形。"""
import json
import os
from pathlib import Path
import shutil
import tempfile
import unittest

from webview2_g2 import HOST, ROOT, UI, exercise, read
from webview2_topology import evidence


class WebView2Study(unittest.TestCase):
    def test_study_records(self):
        inputs = {}
        expected = {}
        for kind in ['pfc', 'llc']:
            source = Path(os.environ['DDEA_' + kind.upper() + '_BATCH']).resolve(strict=True)
            cases = read(source)['cases']
            selected = next(c for c in cases if c['caseId'] == 'pfc-warm-160') if kind == 'pfc' else cases[0]
            self.assertEqual(selected['caseId'], selected['result']['caseId'])
            expected[kind] = selected['result']
            inputs[kind] = dict(summary=str(source), kind=kind, id=selected['caseId'], count=len(cases))
            if kind == 'pfc':
                fault = next(c for c in cases if c['caseId'] == 'pfc-fault-160')['result']
                expected['fault'] = fault
                inputs['fault'] = dict(id=fault['caseId'], dir=str(source.parent / fault['output']))
        with tempfile.TemporaryDirectory() as work:
            folder = Path(work)
            entry = folder / 'second-order.ddea'
            shutil.copyfile(ROOT / 'tests/control/unified/independent' / entry.name, entry)
            driver = folder / 'driver.js'
            script = Path(__file__).with_suffix('.js').read_text(encoding='utf8')
            driver.write_text('const inputs = ' + json.dumps(inputs) + ';\n' + script, encoding='utf8')
            data, _ = exercise(entry, driver=driver, ui_dir=Path(os.getenv('DDEA_TOPOLOGY_UI', UI)))
            evidence('study-u7', dict(host=str(HOST), smoke=read(folder / 'smoke.json'), result=data))
            self.assertFalse((folder / '.ddea_runs').exists())
            self.assertEqual([r['type'] for r in data['requests']],
                             ['batch.load', 'run.loadPath', 'run.loadPath', 'batch.load', 'run.loadPath'])
            self.assertNotIn('study', data['requests'][2]['payload'])
            for i, key in [(1, 'pfc'), (4, 'llc')]:
                self.assertEqual(data[key]['count'], inputs[key]['count'])
                identity = data['requests'][i]['payload']['study']
                for name in ['caseId', 'kind', 'runId', 'framesSha256', 'snapshotSha256']:
                    self.assertEqual(identity[name], expected[key][name])
            for key, result in expected.items():
                sample = data[key]
                self.assertEqual(sample['runId'], result['runId'])
                self.assertEqual(sample['format'], 'ddea.study-record/1')
                self.assertEqual(sample['engine'], 'study-' + result['kind'] + '/1')
                self.assertEqual(sample['frames'], result['frames'])
                signals = {s['id']: s for s in sample['descriptors']}
                self.assertEqual(set(signals), set(sample['ids']))
                self.assertGreater(int(sample['wave']['drawnTracks']), 0)
                gates = ['fast_high', 'fast_low', 'line_high', 'line_low'] if key != 'llc' else ['gate_high', 'gate_low']
                for gate in gates:
                    self.assertEqual(signals[gate]['kind'], 'discrete')
                    self.assertGreater(signals[gate]['rawSampleCount'], 2)
                probe = 'high.vds_v' if key == 'llc' else 'current_a'
                self.assertEqual(signals[probe]['rawSampleCount'], result['frames'])
            self.assertEqual(data['pfc']['metrics']['母线均值'], '399.9991 V')
            self.assertEqual(data['pfc']['metrics']['THD'], '6.80465 %')
            self.assertEqual(data['fault']['metrics']['封波'], '6 拍')
            self.assertNotIn('%', data['fault']['metrics']['THD'])
            for arm, label in [('high', '上管ZVS'), ('low', '下管ZVS')]:
                verdict = expected['llc']['summary']['fine'][arm]['verdict']
                self.assertEqual(data['llc']['metrics'][label], {'Established': '成立', 'Critical': '临界', 'Failed': '失效'}[verdict])
            print(f"批量导入 PFC {data['pfc']['count']} 案、LLC {data['llc']['count']} 案，单独打开故障记录。", flush=True)


if __name__ == '__main__':
    unittest.main()

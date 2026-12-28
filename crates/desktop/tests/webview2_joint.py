"""U4 生产工作台实测。两种入口、反馈改接、增益覆盖及逐拍状态都与原生记录比对。"""
import hashlib
import json
import os
from pathlib import Path
import shutil
import tempfile
import unittest

from webview2_g2 import HOST, ROOT, UI, exercise, read, recorded_frames
from webview2_topology import evidence


CASE = ROOT / 'tests/control/unified/joint'


class WebView2Joint(unittest.TestCase):
    def launch(self, entry, mode):
        with tempfile.TemporaryDirectory() as work:
            folder = Path(work)
            for name in [entry, 'm2.ddec', 'buck-model.json', 'controller.ddea',
                         'controller-pid.ddea', 'dual-controller.ddea']:
                shutil.copyfile(CASE / name, folder / name)
            files = {item: item.read_bytes() for item in folder.iterdir()}
            data, _ = exercise(folder / entry, editor=mode, driver=Path(__file__).with_suffix('.js'),
                               ui_dir=Path(os.getenv('DDEA_TOPOLOGY_UI', UI)))
            evidence('joint-' + mode, dict(host=str(HOST), smoke=read(folder / 'smoke.json'), result=data))
            self.assertTrue((folder / entry).samefile(data['entry']))
            root = folder / ('m2.ddec' if entry == 'm2-control.ddea' else entry)
            self.assertTrue(root.samefile(data['root']))
            self.assertEqual(read(root)['projectId'], data['project'])
            for path, original in files.items():
                self.assertEqual(path.read_bytes(), original, path)
            job = data['completed']
            self.assertEqual(job['status'], 'completed')
            run = Path(job['outDir'])
            self.assertTrue(run.parent.samefile(folder / '.ddea_runs'))
            manifest = read(run / 'manifest.json')
            self.assertEqual(manifest['engine'], 'circuit-l1/1')
            self.assertEqual(manifest['worker']['planDigest'], data['plan'])
            self.assertIn('L1 联合仿真', data['revision'])
            frames = list(recorded_frames(run))
            count = 21 if mode == 'dual' else 2001
            self.assertEqual((manifest['S'], manifest['D'], len(frames)), (count, count, count))
            events = [e for frame in frames for e in frame['events']]
            self.assertEqual(len(events), data['count'])
            duty = data['selected']
            for channel in (f'Y["{duty}"]', f'G["{duty}"]'):
                self.assertIn(channel, data['channels'])
            for row in data['events']:
                item = row['event']
                raw = events[item['sequence']]
                self.assertEqual(raw['source'], 'controller.out')
                self.assertEqual(raw['path'], [row['instance']])
                self.assertEqual(raw['sequence'], row['sequence'])
                self.assertEqual(item['stateChanges'], {k: v for k, v in raw.items() if k not in ('eventTime', 'source')})
                self.assertIn('积分=', row['detail'])
                self.assertIn(row['instance'], row['detail'])
            if mode != 'feedback':
                self.assertEqual(data['plan'], data['original'])
            digest = hashlib.sha256(json.dumps(frames, sort_keys=True).encode()).hexdigest()
            print(f"{entry} 共 {count} 帧和 {len(events)} 条事件，计划 {data['plan']}，逐帧摘要 {digest}", flush=True)
            return data, digest

    def test_joint_dual_entry(self):
        circuit, digest = self.launch('m2.ddec', 'pi')
        control, other = self.launch('m2-control.ddea', 'alias')
        self.assertEqual(circuit['control'], control['control'])
        self.assertEqual(circuit['plan'], control['plan'])
        self.assertEqual(digest, other)
        mapped = circuit['adjusted']['parameters']
        self.assertAlmostEqual(mapped['kp'], 0.0199, places=12)
        self.assertEqual((mapped['ki'], mapped['bias'], mapped['initialIntegral']), (10, 0.5, 0))
        self.assertIn('ctrl_pi', circuit['adjusted']['diff'])

    def test_joint_pid(self):
        data, _ = self.launch('m2-pid.ddec', 'pid')
        pid = data['adjusted']['parameters']
        self.assertEqual((pid['realization'], pid['kp'], pid['kd'], pid['filterRadS']), ('c3', 0.02, 2e-6, 20000))
        self.assertIn('滤波状态=', data['events'][1]['detail'])
        self.assertNotEqual(data['events'][1]['event']['stateChanges']['state']['filter'], 0)

    def test_joint_feedback(self):
        data, _ = self.launch('buck.ddec', 'feedback')
        self.assertNotEqual(data['original'], data['plan'])
        self.assertAlmostEqual(data['events'][0]['event']['stateChanges']['right'], 0.6212, places=10)

    def test_joint_instances(self):
        data, _ = self.launch('dual.ddec', 'dual')
        self.assertEqual([row['event']['stateChanges']['state']['reset'] for row in data['events']], [True, False, True])


if __name__ == '__main__':
    unittest.main()

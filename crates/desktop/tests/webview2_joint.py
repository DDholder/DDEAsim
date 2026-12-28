"""U4 生产工作台实测。两种入口、反馈改接、增益覆盖及逐拍状态都与原生记录比对。"""
import hashlib
import json
import os
from pathlib import Path
import shutil
import tempfile
import unittest

from webview2_g2 import HOST, ROOT, UI, cli, exercise, read, recorded_frames
from webview2_topology import evidence


CASE = ROOT / 'tests/control/unified/joint'


def wired_run(test, fixture, mode, count, tracks):
    """经正式参数面板改动并撤销，核对原工程、示波器、执行计划、事件与独立重放。"""
    with tempfile.TemporaryDirectory() as work:
        folder = Path(work)
        source = ROOT / 'tests/app/fixtures/wired' / (fixture + '.ddec')
        root = folder / source.name
        shutil.copyfile(source, root)
        entry = root
        if mode == 'wired-pid':
            source_doc = read(root)
            exp = source_doc['experiment']
            for blocks in (exp['controls'], exp['wiring']['components']):
                control = next(c for c in blocks if c['id'] == 'PI1')
                control.update(type='PID', kd=2e-6)
            root.write_text(json.dumps(source_doc, ensure_ascii=False), encoding='utf8')
        if mode == 'wired-alias':
            entry = folder / 'control.ddea'
            entry.write_text(json.dumps(dict(schemaVersion='1.0', interfaceVersion='1.0', projectId='control',
                                              kind='control', ports=[], experimentRoot=dict(
                                                  targetProjectId=read(root)['projectId'], relativePath=root.name,
                                                  interfaceVersion='1.0'))), encoding='utf8')
        if mode == 'wired-cells':
            shutil.copyfile(source.with_name('cell.ddec'), folder / 'cell.ddec')
        originals = {p: p.read_bytes() for p in folder.iterdir()}
        data, _ = exercise(entry, editor=mode, driver=Path(__file__).with_suffix('.js'),
                           ui_dir=Path(os.getenv('DDEA_TOPOLOGY_UI', UI)))
        evidence(mode, dict(host=str(HOST), smoke=read(folder / 'smoke.json'), result=data))
        for path, original in originals.items():
            test.assertEqual(path.read_bytes(), original)
        test.assertTrue(entry.samefile(data['entry']))
        test.assertTrue(root.samefile(data['root']))
        test.assertNotEqual(data['original'], data['changed'])
        test.assertEqual(data['plan'], data['original'])
        plan = cli('compile', entry, '--target', 'L1', '--explain')
        test.assertEqual(data['plan'], plan['planDigest'])
        test.assertTrue(data['simulated'])
        test.assertEqual(data['engine'], 'circuit-l1/1')
        run = Path(data['completed']['outDir'])
        test.assertTrue(run.parent.samefile(folder / '.ddea_runs'))
        manifest = read(run / 'manifest.json')
        test.assertEqual(manifest['worker']['planDigest'], data['plan'])
        frames = list(recorded_frames(run))
        test.assertEqual((manifest['S'], manifest['D'], len(frames)), (count, count, count))
        channels = read(root)['experiment']['measurementPlan']['channels']
        test.assertCountEqual(data['channels'], [[ch['id'], count] for ch in plan['channels']])
        test.assertCountEqual(data['shown'], channels[:tracks])
        raw = [e for frame in frames for e in frame['events']]
        test.assertEqual(len(raw), len(data['events']))
        for index, (actual, shown) in enumerate(zip(raw, data['events'], strict=True)):
            test.assertEqual((shown['sequence'], shown['source'], shown['time']),
                             (index, actual['source'], actual['eventTime']))
            test.assertEqual(shown['stateChanges'], {k: v for k, v in actual.items() if k not in ('eventTime', 'source')})
        replay = cli('replay', run, '--out', folder / 'replay')
        test.assertTrue(replay['match'] and replay['simulated'])
        test.assertEqual(frames, list(recorded_frames(folder / 'replay')))
        return frames, raw


class WebView2Joint(unittest.TestCase):
    def test_wired_closed_loop(self):
        frames, _ = wired_run(self, 'closed_loop_buck', 'wired-pi', 5001, 2)
        alias, _ = wired_run(self, 'closed_loop_buck', 'wired-alias', 5001, 2)
        self.assertEqual(hashlib.sha256(json.dumps(frames, sort_keys=True).encode()).digest(),
                         hashlib.sha256(json.dumps(alias, sort_keys=True).encode()).digest())
        self.check_controller(frames, 0)

    def test_wired_pid(self):
        frames, _ = wired_run(self, 'closed_loop_buck', 'wired-pid', 5001, 2)
        self.check_controller(frames, 2e-6)

    def check_controller(self, frames, kd):
        state, previous = 0.5, 0
        for i, frame in enumerate(frames):
            values = frame['values']
            if i % 50 == 0 and i < 5000:
                error = 12 - values['V["out","0"]']
                state += error * 10 * 1e-5
                duty = min(0.95, max(0, state + 0.01 * error + kd * (error - previous) / 1e-5))
                previous = error
            self.assertAlmostEqual(values['Y["PWM1"]'], duty, places=10)
            self.assertAlmostEqual(values['D["PWM1"]'], duty, places=10)
            self.assertAlmostEqual(values['V["g","sw"]'], values['G["Q1"]'] * 15, places=9)
        self.assertGreater(duty, 0.51)
        self.assertGreater(values['I["L1"]'], 1)

    def test_wired_signal_instances(self):
        frames, _ = wired_run(self, 'two_cells', 'wired-cells', 101, 2)
        for frame in frames:
            for instance, target in [('A', 6), ('B', 12)]:
                values = frame['values']
                self.assertAlmostEqual(values[f'B["{instance}","output"]'], target, places=10)
                self.assertAlmostEqual(values[f'V["{instance}/p","{instance}/0"]'], target, places=10)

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

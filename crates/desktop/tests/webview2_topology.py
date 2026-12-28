"""通用 L1 桌面验收。使用生产工作台、隔离的临时工程、真实工作进程与 CLI 重放。"""
import json
import hashlib
import math
import os
from pathlib import Path
import shutil
import tempfile
import unittest
from unittest.mock import patch

from webview2_g2 import CASE, HOST, UI, cli, exercise, read, recorded_frames


def copy_v06(folder):
    # 用户可能已经在样例旁保存过副本，只复制本例声明的原始依赖。
    folder.mkdir()
    for name in ('buck_circuit_entry.ddec', 'buck_control_entry.ddea', 'buck_coupled.ddec',
                 'buck_pi.ddea', 'buck-model.json'):
        shutil.copyfile(CASE / name, folder / name)


def evidence(name, data):
    if folder := os.getenv('DDEA_TOPOLOGY_EVIDENCE'):
        target = Path(folder)
        target.mkdir(parents=True, exist_ok=True)
        (target / (name + '.json')).write_text(
            json.dumps(data, ensure_ascii=False, indent=2), encoding='utf8')


def drive(entry, action):
    result, _ = exercise(entry, editor=action, driver=Path(__file__).with_suffix('.js'),
                         ui_dir=Path(os.getenv('DDEA_TOPOLOGY_UI', UI)))
    evidence(action + '-' + entry.stem, dict(host=str(HOST), smoke=read(entry.parent / 'smoke.json'), result=result))
    return result


def channel(kind, *names):
    return kind + json.dumps(names, ensure_ascii=False, separators=(',', ':'))


class WebView2Topology(unittest.TestCase):
    def check_run(self, entry, result, *, device_cards=False):
        run = Path(result['outDir'])
        manifest = read(run / 'manifest.json')
        self.assertEqual(manifest['engine'], 'circuit-l1/1')
        self.assertTrue(manifest['simulated'])
        self.assertEqual(manifest['worker']['planDigest'], result['planDigest'])
        self.assertGreater(result['tracks'], 0)
        self.assertTrue(all(s[1] == manifest['D'] for s in result['result']['signals']))
        snapshot = read(run / 'snapshot/input.json')
        components = read(entry)['components']
        if device_cards:
            for part in components:
                part.pop('l2Model', None)
                part.pop('l2Config', None)
            self.assertEqual([r['relativePath'] for r in snapshot['resources']], ['buck-model.json'])
        self.assertEqual(snapshot['model']['components'], components)
        compiled = cli('compile', entry, '--target', 'L1', '--explain')
        self.assertEqual(compiled['planDigest'], result['planDigest'])
        replay = cli('replay', run, '--out', entry.parent / ('replay-' + run.name))
        self.assertTrue(replay['match'] and replay['simulated'])
        evidence('record-' + run.name, dict(
            source=entry.name, sha256=hashlib.sha256(entry.read_bytes()).hexdigest(),
            plan=compiled, manifest=manifest, replay=replay))
        return run

    def test_blank_rc_reopen_edit_and_replay(self):
        with tempfile.TemporaryDirectory() as work:
            root = Path(work)
            copy_v06(root / 'old')
            original = root / 'old' / 'buck_coupled.ddec'
            before = original.read_bytes()
            with patch.dict(os.environ, {'DDEA_SMOKE_SAVE_CIRCUIT': 'rc.ddec'}):
                blank = drive(original, 'blank')
            self.assertTrue(blank['blocking'])
            self.assertEqual(before, original.read_bytes())
            self.assertFalse((original.parent / '.ddea_runs').exists())
            self.assertEqual(blank['exported']['experiment'], blank['frozen']['experiment'])
            entry = original.parent / 'rc.ddec'
            self.assertEqual(Path(blank['saved']['path']), entry)
            self.assertEqual(read(entry), blank['exported'])
            for mode, expected in [('reopen', 10), ('edit', 20)]:
                result = drive(entry, mode)
                run = self.check_run(entry, result)
                if mode == 'reopen':
                    self.assertEqual(blank['planDigest'], result['planDigest'])
                doc = read(entry)
                parts = {part['id']: part for part in doc['components']}
                resistor, capacitor = parts[result['resistor']], parts[result['capacitor']]
                self.assertEqual(resistor['value'], expected)
                self.assertEqual(capacitor['n'], '0')
                self.assertEqual(resistor['n'], capacitor['p'])
                self.assertIn({'p': capacitor['p'], 'n': '0'}, doc['experiment']['observations']['pairs'])
                key = channel('V', capacitor['p'], '0')
                tau = expected * capacitor['value']
                error = 0
                for frame in recorded_frames(run):
                    reference = 24 * (1 - math.exp(-frame['time'] / tau))
                    error = max(error, abs(frame['values'][key] - reference))
                    self.assertAlmostEqual(frame['values'][key], reference, delta=1e-4)
                evidence('rc-' + mode, dict(channel=key, resistance=expected, timeConstant=tau,
                                            maxAbsoluteError=error, tolerance=1e-4, ok=True))

    def test_open_loop_standard_pwm(self):
        with tempfile.TemporaryDirectory() as work:
            folder = Path(work) / 'open-loop'
            shutil.copytree(CASE.parents[1] / 'a4/v09_model_diff', folder, ignore=shutil.ignore_patterns('.ddea_runs'))
            entry = folder / 'buck_l2_valid.ddec'
            before = entry.read_bytes()
            result = drive(entry, 'open-loop')
            self.assertEqual(entry.read_bytes(), before)
            saved = Path(result['saved']['path'])
            model = read(saved)
            self.assertEqual(model['resources'], read(entry)['resources'])
            self.assertEqual(model['components'][1]['l2Config'], read(entry)['components'][1]['l2Config'])
            self.assertEqual(model['experiment']['endTime'], 4e-5)
            run = self.check_run(saved, result, device_cards=True)
            gates = [row['values'][channel('G', 'PWM_1')] for row in recorded_frames(run)]
            self.assertEqual(gates[:100], [1] * 50 + [0] * 50)

    def test_feedback_meter_rewire_reopen_and_replay(self):
        with tempfile.TemporaryDirectory() as work:
            folder = Path(work) / 'feedback'
            copy_v06(folder)
            entry = folder / 'buck_coupled.ddec'
            before = entry.read_bytes()
            edited = drive(entry, 'feedback')
            self.assertEqual(entry.read_bytes(), before)
            saved = Path(edited['saved']['path'])
            self.assertNotEqual(saved, entry)
            self.assertEqual(read(saved)['experiment']['feedback'], {'p': 'in', 'n': '0'})
            reopened = drive(saved, 'feedback-reopen')
            self.assertEqual(reopened['planDigest'], edited['planDigest'])
            run = self.check_run(saved, reopened)
            sample = next(recorded_frames(run))
            self.assertAlmostEqual(sample['values'][channel('V', 'in', '0')], 24)
            self.assertAlmostEqual(sample['values'][channel('V', 'out', '0')], 12)
            self.assertLess(sample['values'][channel('Y', 'duty')], 0.5)

    def test_v06_migrate_extend_and_preserve_source(self):
        with tempfile.TemporaryDirectory() as work:
            digest = None
            for alias in ('buck_circuit_entry.ddec', 'buck_control_entry.ddea'):
                folder = Path(work) / alias
                copy_v06(folder)
                occupied = folder / 'buck_coupled.circuit-l1.ddec'
                if alias.endswith('.ddea'):
                    occupied.write_bytes(b'{"previous":true}')
                root = folder / 'buck_coupled.ddec'
                entry = folder / alias
                before = entry.read_bytes()
                result = drive(entry, 'migrate')
                if digest:
                    self.assertEqual(digest, result['planDigest'])
                digest = result['planDigest']
                self.assertEqual(before, entry.read_bytes())
                self.assertEqual(root.read_bytes(), (CASE / root.name).read_bytes())
                root = Path(result['saved']['path'])
                if alias.endswith('.ddea'):
                    self.assertEqual(root, folder / 'buck_coupled.circuit-l1-2.ddec')
                    self.assertEqual(occupied.read_bytes(), b'{"previous":true}')
                else:
                    self.assertEqual(root, occupied)
                self.assertEqual(read(root)['experiment']['workload'], {'kind': 'circuit-l1', 'mode': 'pi'})
                self.assertEqual(read(root)['experiment']['step']['time'], .005)
                run = self.check_run(root, result)
                first = next(recorded_frames(run))
                self.assertAlmostEqual(first['values'][channel('I', result['resistor'])], 1.2, delta=1e-6)
            self.assertEqual(read(CASE / 'buck_coupled.ddec')['experiment']['workload']['kind'], 'buck-g1')

    def test_v06_existing_branch_automatic_plan_and_replay(self):
        with tempfile.TemporaryDirectory() as work:
            folder = Path(work) / 'branch'
            copy_v06(folder)
            root = folder / 'buck_coupled.ddec'
            doc = read(root)
            doc['components'].extend([
                dict(id='C_11', type='C', p='node_1', n='0', value=.00001, initialVoltage=0),
                dict(id='Rf', type='R', p='out', n='node_1', value=10),
            ])
            root.write_text(json.dumps(doc), encoding='utf8')
            before = root.read_bytes()
            result = drive(root, 'branch')
            self.assertFalse(result.get('blocking'))
            self.assertTrue(result['cleared'])
            self.assertEqual(root.read_bytes(), before)
            root = Path(result['saved']['path'])
            self.assertEqual(read(root)['components'], doc['components'])
            self.assertEqual(read(root)['experiment']['feedback'], {'p': 'out', 'n': '0'})
            run = self.check_run(root, result)
            data = recorded_frames(run)
            first, second = next(data), next(data)
            self.assertAlmostEqual(first['values'][channel('I', 'Rf')], 1.2, delta=1e-6)
            self.assertAlmostEqual(first['values'][channel('V', 'node_1', '0')], 0, delta=1e-6)
            self.assertGreater(second['values'][channel('V', 'node_1', '0')], 0)

    def test_paused_edit_step_cancel_and_stale_result(self):
        with tempfile.TemporaryDirectory() as work:
            folder = Path(work)
            entry = folder / 'freeze.ddec'
            doc = dict(kind='circuit', schemaVersion='1.0', interfaceVersion='1.0',
                       projectId='freeze', ports=[], components=[
                           dict(id='E', type='Voltage', p='bus', n='0', value=24),
                           dict(id='Rm', type='R', p='bus', n='out', value=10),
                           dict(id='Cs', type='C', p='out', n='0', value=.00022, initialVoltage=0),
                           dict(id='G', type='Ground'),
                       ], experiment=dict(workload=dict(kind='circuit-l1'), endTime=.003,
                                          maxStep=.000001, samplePeriod=.00001))
            entry.write_text(json.dumps(doc), encoding='utf8')
            result = drive(entry, 'freeze')
            before, after = result['original'], result['edited']
            self.assertEqual(before['frozenDocument']['components'][1]['value'], 10)
            self.assertEqual(after['frozenDocument']['components'][1]['value'], 20)
            self.assertGreater(after['frozenRevision'], before['frozenRevision'])
            self.assertNotEqual(after['circuitPlanDigest'], before['circuitPlanDigest'])
            self.assertEqual(read(entry)['components'][1]['value'], 20)
            self.assertTrue(result['staleText'])
            for key, count in [('first', 5), ('step', 6), ('complete', 301)]:
                job = result[key]
                self.assertEqual(job['runId'], result['first']['runId'])
                self.assertEqual(job['frozenRevision'], before['frozenRevision'])
                self.assertEqual((job['S'], job['D']), (count, count))
            stop = result['stopped']
            self.assertEqual(stop['runId'], result['second']['runId'])
            self.assertEqual(stop['frozenRevision'], after['frozenRevision'])
            self.assertEqual(stop['S'], 5)
            manifest = read(Path(stop['outDir']) / 'manifest.json')
            self.assertEqual(manifest['status'], 'cancelled')
            self.assertFalse(manifest['simulated'])
            for key, resistance, frozen in [('complete', 10, before), ('current', 20, result['frozen'])]:
                run = Path(result[key]['outDir'])
                snapshot = read(run / 'snapshot/input.json')
                self.assertEqual(snapshot['model']['components'][1]['value'], resistance)
                self.assertEqual(read(run / 'manifest.json')['worker']['planDigest'], frozen['circuitPlanDigest'])
                replay = cli('replay', run, '--out', folder / ('replay-' + key))
                self.assertTrue(replay['match'] and replay['simulated'])
                self.assertAlmostEqual(next(recorded_frames(run))['values'][channel('I', 'Rm')],
                                       24 / resistance, delta=1e-6)


if __name__ == '__main__':
    unittest.main()

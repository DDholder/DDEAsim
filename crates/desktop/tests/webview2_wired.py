"""在临时副本上验证闭环电路、实际接线、两台示波器与原生采样记录。"""
import json
import os
from pathlib import Path
import shutil
import tempfile
import unittest
from unittest.mock import patch

from webview2_g2 import HOST, ROOT, UI, exercise, read, recorded_frames


def drive(project, editor=''):
    packaged = HOST.name.lower() == 'ddeasim.exe'
    bundle = Path(os.getenv('DDEA_TOPOLOGY_UI', HOST.parent / 'ui' if packaged else UI))
    return exercise(project, editor=editor, ui_dir=bundle, driver=Path(__file__).with_suffix('.js'))[0]


def channel(kind, *pins):
    return kind + json.dumps(pins, separators=(',', ':'))


class WebView2Wired(unittest.TestCase):
    @unittest.skipUnless(os.getenv('DDEA_NGSPICE') and os.getenv('DDEA_NGSPICE_SHA256'), '未配置已授权的 ngspice')
    def test_continuous_window(self):
        """从已保存的临时工程验证授信、自动准备 L1 以及 L2 来源。"""
        with tempfile.TemporaryDirectory() as work:
            entry = Path(work) / 'buck_step.ddec'
            shutil.copyfile(ROOT / 'tests/app/fixtures/wired/buck_step.ddec', entry)
            for name in ('double.json', 'demo.lib'):
                shutil.copyfile(ROOT / 'tests/platform/p4' / name, entry.parent / name)
            reply = drive(entry, editor='continuous')
            replay = reply['replay']
            self.assertEqual(reply['label'], '开环重放（不向 L1 反馈）')
            self.assertEqual(replay['source']['runId'], reply['runId'])
            self.assertEqual(replay['source']['engine'], 'circuit-l1/1')
            self.assertEqual([replay[k+'Commit'] for k in ('origin', 'start', 'end')], [1, 11, 101])
            self.assertAlmostEqual(replay['gates'][0]['eventTime'], 5e-6, delta=1e-15)

    def test_small_signal(self):
        """工作台提交冻结电路，校验实际双幅注入测得的分压比。"""
        with tempfile.TemporaryDirectory() as work:
            entry = Path(work) / 'divider.ddec'
            shutil.copyfile(ROOT / 'tests/app/fixtures/wired/divider.ddec', entry)
            reply = drive(entry, editor='small-signal')
            result = reply['result']
            self.assertEqual(result['planDigest'], reply['plan'])
            self.assertEqual(result['sourceId'], 'Vin')
            self.assertEqual([p['frequencyHz'] for p in result['points']], [100, 1000, 5000])
            for point in result['points']:
                self.assertTrue(point['valid'], point)
                self.assertAlmostEqual(point['re'], 0.5, delta=1e-9)
                self.assertAlmostEqual(point['im'], 0, delta=1e-9)
            self.assertFalse((entry.parent / '.ddea_runs').exists())

    def test_model_audit_temperature(self):
        """由预检清单定位 IGBT，检查温度插值、保存和实际导通电流。"""
        with tempfile.TemporaryDirectory() as work:
            entry = Path(work) / 'high_side_pwm.ddec'
            shutil.copyfile(ROOT / 'tests/app/fixtures/wired/high_side_pwm.ddec', entry)
            result = drive(entry, editor='temperature')
            before, after = result['before'], result['after']
            self.assertGreater(after['revision'], before['revision'])
            self.assertNotEqual(after['digest'], before['digest'])
            self.assertIn((0, 'Ω'), [(p['value'], p['unit']) for p in before['parameters']])
            table = {(p['value'], p['unit']) for p in after['parameters'] if '温度表' in p['source']}
            self.assertEqual(table, {(1.5, 'V'), (0.25, 'Ω')})
            saved = Path(result['path'])
            self.assertEqual(saved.parent.resolve(), entry.parent.resolve())
            q = next(c for c in read(saved)['components'] if c['id'] == 'Q1')
            self.assertEqual((q['modelLevel'], q['temperatureC']), ('engineering', 75))
            self.assertEqual(q['temperatureCurve'], [
                {'temperatureC': 25, 'saturationVoltage': 1, 'onResistance': 0.125},
                {'temperatureC': 125, 'saturationVoltage': 2, 'onResistance': 0.375},
            ])
            frames = list(recorded_frames(Path(result['outDir'])))
            self.assertEqual(len(frames), 401)
            self.assertEqual(frames[0]['planDigest'], after['digest'])
            gate, current = channel('G', 'Q1'), channel('I', 'Q1')
            self.assertEqual({f['values'][gate] for f in frames}, {0, 1})
            for frame in frames:
                expected = (12 - 1.5) / (12 + 0.25) if frame['values'][gate] else 0
                self.assertAlmostEqual(frame['values'][current], expected, delta=1e-10)

    def test_divider(self):
        with tempfile.TemporaryDirectory() as work:
            entry = Path(work) / 'divider.ddec'
            shutil.copyfile(ROOT / 'tests/app/fixtures/wired/divider.ddec', entry)
            result = drive(entry, editor='divider')
            saved = Path(result['path'])
            self.assertEqual(saved.parent.resolve(), entry.parent.resolve())
            doc = read(saved)
            self.assertFalse(doc['view'].get('openNets'))
            parts = {c['id']: c for c in doc['components']}
            self.assertEqual(parts['R1']['n'], parts['R2']['p'])
            self.assertEqual(parts['E1']['controlP'], parts['Vin']['p'])
            self.assertEqual(parts['E1']['controlN'], '0')
            self.assertNotEqual(parts['E1']['controlP'], parts['R2']['p'])
            reopened = drive(saved, editor='reopened')
            for run, expected in [(result['original'], 6), (reopened, 12)]:
                channels = [channel('V', 'b', '0'), channel('V', 'out', '0')]
                self.assertCountEqual(run['channels'], channels)
                frames = list(recorded_frames(Path(run['outDir'])))
                self.assertEqual(len(frames), 101)
                self.assertEqual(run['samples'], len(frames))
                for frame in frames:
                    self.assertAlmostEqual(frame['values'][channels[0]], 6)
                    self.assertAlmostEqual(frame['values'][channels[1]], expected)

    def test_new_circuit(self):
        with tempfile.TemporaryDirectory() as work:
            seed = Path(work) / 'divider.ddec'
            shutil.copyfile(ROOT / 'tests/app/fixtures/wired/divider.ddec', seed)
            original = read(seed)
            with patch.dict(os.environ, {'DDEA_SMOKE_SAVE_CIRCUIT': 'manual.ddec'}):
                result = drive(seed, editor='blank')
            self.assertEqual(read(seed), original)
            self.assertEqual(Path(result['path']), seed.with_name('manual.ddec'))
            saved = read(Path(result['path']))
            self.assertEqual(saved['experiment']['wiringVersion'], 2)
            parts = {part['id']: part for part in saved['components']}
            q, pwm, supply, load = (parts[result[k]] for k in ('switchId', 'pwm', 'source', 'load'))
            self.assertEqual(q['type'], 'Switch')
            self.assertNotIn('drive', q)
            self.assertEqual(pwm['type'], 'Voltage')
            self.assertEqual(pwm['pwmDrive'], result['pwm'])
            self.assertEqual(q['gate'], pwm['p'])
            self.assertEqual(q['n'], pwm['n'])
            self.assertEqual(q['n'], load['p'])
            self.assertEqual(q['p'], supply['p'])
            self.assertEqual(supply['n'], '0')
            self.assertEqual(load['n'], '0')
            gate = channel('V', q['gate'], q['n'])
            output = channel('V', load['p'], '0')
            self.assertEqual(saved['experiment']['measurementPlan']['channels'], [gate, output])
            self.assertCountEqual(result['channels'], [gate, output])
            levels = {(round(f['values'][gate], 5), round(f['values'][output], 5))
                      for f in recorded_frames(Path(result['outDir']))}
            self.assertEqual(levels, {(0, 0), (15, 24)})

    def test_closed_loop(self):
        source = ROOT / 'tests/app/fixtures/wired/closed_loop_buck.ddec'
        with tempfile.TemporaryDirectory() as work:
            entry = Path(work) / source.name
            shutil.copyfile(source, entry)
            result = drive(entry)
            self.assertEqual(Path(result['path']).parent.resolve(), entry.parent.resolve())
            saved = read(Path(result['path']))
            self.assertEqual(saved['experiment']['wiringVersion'], 2)
            parts = {c['id']: c for c in saved['components']}
            meter = parts[result['meter']]
            self.assertEqual(meter['type'], 'Ammeter')
            self.assertNotEqual(meter['p'], meter['n'])
            self.assertEqual(meter['p'], parts['L1']['n'])
            self.assertEqual(meter['n'], parts['C1']['p'])
            self.assertEqual(meter['n'], parts['Load']['p'])
            self.assertEqual(parts['Q1']['gate'], parts['PWM1']['p'])
            self.assertEqual(parts['Q1']['n'], parts['PWM1']['n'])
            self.assertEqual(parts['Load']['signalControl'], 'LoadStep')
            controls = {c['id']: c for c in saved['experiment']['controls']}
            self.assertEqual(controls['Error']['inputs'], ['Ref', channel('V', meter['n'], '0')])
            self.assertEqual(controls['PI1']['inputs'], ['Error'])
            self.assertEqual(saved['experiment']['drives'][0]['control'], 'PI1')
            connections = saved['experiment']['wiring']['connections']
            for probe in ['Vout', 'VGE', result['probe']]:
                self.assertCountEqual([w['to']['portId'] for w in connections
                                       if w['to'].get('instanceId') == probe], ['p', 'n'])
            current, coil = channel('I', meter['id']), channel('I', 'L1')
            vout, gate = channel('V', meter['n'], '0'), channel('V', 'g', 'sw')
            self.assertEqual(result['scope1'], [vout, coil, gate, current])
            self.assertEqual(result['scope2'], [channel('Y', 'PWM1'), channel('D', 'PWM1'), gate, channel('G', 'Q1')])
            self.assertCountEqual(result['channels'], set(result['scope1'] + result['scope2']))
            self.assertGreater(result['paused'], 0)
            self.assertLess(result['paused'], result['completed'])
            count, levels, output, duty = 0, set(), [], []
            for frame in recorded_frames(Path(result['outDir'])):
                values = frame['values']
                self.assertAlmostEqual(values[current], values[coil], delta=1e-6)
                self.assertEqual(values[channel('G', 'Q1')], int(values[gate] >= parts['Q1']['thresholdVoltage']))
                levels.add(round(values[gate], 5))
                output.append(values[vout])
                duty.append(values[channel('Y', 'PWM1')])
                count += 1
            self.assertEqual(count, result['completed'])
            self.assertEqual(count, 5001)
            self.assertEqual(levels, {0, 15})
            # 负载在 0.5 ms 从 240 Ω 降到 10 Ω，输出电压短时下跌，负反馈增加占空比。
            self.assertLess(min(output[2500:]), min(output[:2500]) - 0.01)
            self.assertGreater(max(duty[2500:]), max(duty[:2500]) + 0.001)
            self.assertGreaterEqual(min(duty), controls['PI1']['min'])
            self.assertLessEqual(max(duty), controls['PI1']['max'])


if __name__ == '__main__':
    unittest.main()

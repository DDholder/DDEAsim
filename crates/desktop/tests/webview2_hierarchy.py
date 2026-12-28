"""通过真实工作台将独立 RC 导出为双端模板，再由父工程两次引用、改参、保存与重放。"""
import json
import math
import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from webview2_g2 import HOST, UI, cli, exercise, read, recorded_frames


def drive(entry, action):
    result, _ = exercise(entry, editor=action, driver=Path(__file__).with_suffix('.js'),
                         ui_dir=Path(os.getenv('DDEA_TOPOLOGY_UI', UI)))
    return result


def circuit(name, components):
    side, point = ('C', 'tap') if name == 'independent' else ('E', 'bus')
    def wire(key, a, pa, b, pb):
        return {'id': key, 'from': dict(instanceId=a, portId=pa), 'to': dict(instanceId=b, portId=pb)}
    wiring = dict(components=[dict(id='Sense', type='MeasurementProbe'), dict(id='Scope1', type='Scope', inputCount=1)],
                  connections=[wire('wp', side, 'p', 'Sense', 'p'), wire('wn', side, 'n', 'Sense', 'n'),
                               wire('ws', 'Sense', 'out', 'Scope1', 'in1')])
    return dict(schemaVersion='1.0', interfaceVersion='1.0', kind='circuit', projectId=name, ports=[],
                components=components, experiment=dict(wiringVersion=2, workload=dict(kind='circuit-l1'),
                                                       wiring=wiring, controls=[], drives=[],
                                                       observations=dict(version=1, pairs=[dict(p=point, n='0')]),
                                                       measurementPlan=dict(version=1, analysis=False, channels=[f'V["{point}","0"]']),
                                                       samplePeriod=.0001, maxStep=.000002, endTime=.002))


class WebView2Hierarchy(unittest.TestCase):
    def test_continuous_template_export_bind_and_replay(self):
        with tempfile.TemporaryDirectory() as work:
            folder = Path(work)
            source = folder / 'independent.ddec'
            template = folder / 'filter.ddec'
            parent = folder / 'parent.ddec'
            source.write_text(json.dumps(circuit('independent', [
                dict(id='R', type='R', p='src', n='tap', value=1000),
                dict(id='C', type='C', p='tap', n='0', value=.000001, initialVoltage=0),
            ])), encoding='utf8')
            parent.write_text(json.dumps(circuit('parent', [
                dict(id='E', type='Voltage', p='bus', n='0', value=1),
            ])), encoding='utf8')
            original = source.read_bytes()
            with patch.dict(os.environ, {'DDEA_SMOKE_SAVE_TEMPLATE': template.name}):
                created = drive(source, 'template')
            self.assertEqual(list(map(Path, created['loads'])), [source])
            self.assertEqual(Path(created['exports'][0]['path']), template)
            self.assertTrue(created['exports'][1]['error'])
            self.assertEqual(source.read_bytes(), original)
            frozen_template = template.read_bytes()
            child = read(template)
            self.assertFalse(set(child) & {'instances', 'resources'})
            self.assertEqual(child['experiment'], read(source)['experiment'])
            self.assertEqual([p['portId'] for p in child['ports']], ['line', 'ref'])
            self.assertTrue(all(p['kind'] == 'physical' and p['clockId'] == 'continuous'
                                and p['direction'] == 'inout' for p in child['ports']))
            self.assertEqual(child['components'][0]['parameter'], 'ohms')
            bound = drive(parent, 'bind')
            self.assertEqual(Path(bound['saved']['sourcePath']), parent)
            doc = read(parent)
            self.assertEqual([part['overrides']['ohms'] for part in doc['instances']], [1000, 2000])
            self.assertEqual(doc['netBindings'], [
                dict(instanceId=name, portId=port, node=node)
                for name in ['left', 'right'] for port, node in [('line', 'bus'), ('ref', '0')]])
            opened = drive(parent, 'reopen')
            self.assertEqual(opened['planDigest'], bound['planDigest'])
            self.assertGreater(opened['tracks'], 0)
            self.assertTrue(opened['waveform']['simulated'])
            self.assertEqual(opened['waveform']['engine'], 'circuit-l1/1')
            run = Path(opened['terminal']['outDir'])
            plan = cli('compile', parent, '--target', 'L1', '--explain')
            self.assertEqual(plan['planDigest'], opened['planDigest'])
            replay = cli('replay', run, '--out', folder / 'replay')
            self.assertTrue(replay['match'] and replay['simulated'])
            frames = list(recorded_frames(run))
            self.assertEqual(len(frames), 21)
            errors = {}
            for name, tau in [('left', .001), ('right', .002)]:
                key = f'V["{name}/tap","0"]'
                self.assertIn([key, 21], opened['waveform']['channels'])
                errors[key] = max(abs(f['values'][key] - (1 - math.exp(-f['time'] / tau))) for f in frames)
                self.assertLess(errors[key], 1e-6)
            self.assertEqual(template.read_bytes(), frozen_template)
            self.assertEqual(source.read_bytes(), original)
            if target := os.getenv('DDEA_TOPOLOGY_EVIDENCE'):
                path = Path(target)
                path.mkdir(parents=True, exist_ok=True)
                report = dict(host=str(HOST), template=child, parent=doc, created=created, bound=bound,
                              opened=opened, plan=plan, replay=replay, maxAbsoluteError=errors, ok=True)
                (path / 'hierarchy.json').write_text(json.dumps(report, ensure_ascii=False, indent=2), encoding='utf8')


if __name__ == '__main__':
    unittest.main()

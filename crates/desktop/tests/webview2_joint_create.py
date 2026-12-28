"""开发回归。从两张空白画布建立连续 PI 与 RC，另存后在新进程重开、运行并重放。"""
import hashlib
import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from webview2_g2 import HOST, ROOT, UI, cli, exercise, read, recorded_frames
from webview2_topology import evidence


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


class WebView2JointCreate(unittest.TestCase):
    def drive(self, entry, driver, phase):
        data, _ = exercise(entry, editor=phase, driver=driver, ui_dir=Path(os.getenv('DDEA_TOPOLOGY_UI', UI)))
        evidence('joint-create-' + phase, dict(host=str(HOST), smoke=read(entry.parent / 'smoke.json'), result=data))
        self.assertFalse(data.get('failure'), (data.get('failure'), data.get('stack'), data.get('reason'),
                                             data.get('screen', '')[:950], data.get('actions', [])[-4:]))
        self.assertEqual(Path(data['loads'][0]), entry)
        self.assertTrue(data['report']['ok'])
        return data

    def test_joint_create(self):
        with tempfile.TemporaryDirectory() as tmp, patch.dict(os.environ, {
            'DDEA_SMOKE_SAVE_CONTROL': 'pi.ddea', 'DDEA_SMOKE_SAVE_CIRCUIT': 'linked.ddec',
        }):
            folder = Path(tmp)
            # 空白启动页仅与测试目录绑定，无元件、实例、模板、运行记录或示例参数。
            entry = folder / 'start.ddec'
            entry.write_text('{"schemaVersion":"1.0","interfaceVersion":"1.0","kind":"circuit",'
                             '"projectId":"start","ports":[],"components":[]}', encoding='utf8')
            original = digest(entry)
            driver = folder / 'driver.js'
            base = (ROOT / 'tests/topology/blind/driver.js').read_text(encoding='utf8')
            actions = Path(__file__).with_suffix('.js').read_text(encoding='utf8')
            self.assertEqual(base.count('/* 执行盲测动作 */'), 1)
            driver.write_text(base.replace('/* 执行盲测动作 */', actions), encoding='utf8')
            built = self.drive(entry, driver, 'build')
            root = folder / 'linked.ddec'
            source = folder / 'pi.ddea'
            self.assertEqual(Path(built['templates'][0]['path']), source)
            self.assertEqual(Path(built['loads'][-1]), root)
            self.assertFalse((folder / '.ddea_runs').exists())
            template = read(source)
            model = read(root)
            self.assertEqual(template['projectId'], 'regulator')
            self.assertEqual([b['type'] for b in template['components']], ['PI'])
            self.assertEqual(template['components'][0]['clockId'], 'continuous')
            self.assertEqual([p['portId'] for p in template['ports']], ['e', 'u'])
            self.assertEqual(len(template['controlLinks']), 2)
            self.assertEqual(model['experiment']['workload'], dict(kind='circuit-l1', mode='unified'))
            self.assertEqual(len(model['instances']), 1)
            self.assertEqual(model['instances'][0]['relativePath'], source.name)
            self.assertNotIn('ports', model['instances'][0])
            self.assertEqual([(link['from']['instanceId'], link['from']['portId'],
                               link['to']['instanceId'], link['to']['portId']) for link in model['connections']],
                             [('self', 'e', 'reg', 'e'), ('reg', 'u', 'self', 'u')])
            nodes = built['nodes']
            self.assertEqual(model['experiment']['coupling']['continuous'], [
                dict(id='stage', sensePort='e', commandPort='u', controlP=nodes['reference'],
                     controlN=nodes['output'], p=nodes['drive'], n='0')])
            fingerprints = [digest(root), digest(source)]
            opened = self.drive(root, driver, 'reopen')
            plan = opened['report']['planDigest']
            self.assertEqual(plan, built['report']['planDigest'])
            self.assertEqual(cli('compile', root, '--target', 'L1', '--explain')['planDigest'], plan)
            run = Path(opened['outDir'])
            manifest = read(run / 'manifest.json')
            self.assertEqual(manifest['worker']['planDigest'], plan)
            self.assertEqual((manifest['status'], manifest['D'], manifest['S']), ('completed', 101, 101))
            self.assertTrue(manifest['simulated'] and manifest['recordComplete'])
            again = folder / 'replay'
            result = cli('replay', run, '--out', again)
            self.assertTrue(result['match'] and result['simulated'])
            frames = list(recorded_frames(run))
            self.assertEqual(len(frames), 101)
            self.assertEqual(frames, list(recorded_frames(again)))
            self.assertEqual(digest(run / 'events.jsonl'), digest(again / 'events.jsonl'))
            signal = 'V["' + nodes['output'] + '","0"]'
            self.assertGreater(frames[-1]['values'][signal], frames[0]['values'][signal])
            self.assertEqual(digest(entry), original)
            self.assertEqual([digest(root), digest(source)], fingerprints)
            evidence('joint-create-replay', dict(plan=plan, frames=len(frames), firstDifference=None,
                                                 events=digest(run / 'events.jsonl'), files=fingerprints,
                                                 output=signal, final=frames[-1]['values'][signal]))


if __name__ == '__main__':
    unittest.main()

"""UC30 双入口副本、运行中编辑与旧程序回退。旧程序与身份报告须分别指定环境变量。"""
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

from webview2_g2 import CASE, CLI, HOST, UI, exercise, read, recorded_frames
from webview2_topology import evidence


FILES = ('buck_circuit_entry.ddec', 'buck_control_entry.ddea', 'buck_coupled.ddec', 'buck_pi.ddea', 'buck-model.json')


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def inventory(directory):
    return {p.relative_to(directory).as_posix(): digest(p) for p in directory.rglob('*') if p.is_file()}


def invoke(exe, action, source, dest, code=0):
    result = subprocess.run([exe, action, source, '--out', dest], cwd=dest.parent,
                            capture_output=True, timeout=45)
    if result.returncode != code:
        raise AssertionError((action, result.returncode, result.stdout[:600], result.stderr[:600]))
    reply = json.loads(result.stdout)
    if reply['ok'] != (code == 0):
        raise AssertionError(reply)
    return reply


class WebView2Upgrade(unittest.TestCase):
    def compare(self, original, replay):
        manifest = read(original / 'manifest.json')
        again = read(replay / 'manifest.json')
        for key in ['D', 'S', 'engine', 'recordComplete', 'status']:
            self.assertEqual(manifest[key], again[key])
        self.assertTrue(manifest['recordComplete'])
        self.assertEqual((manifest['D'], manifest['S']), (2001, 2001))
        self.assertEqual(manifest['worker'].get('planDigest'), again['worker'].get('planDigest'))
        self.assertEqual(digest(original / 'events.jsonl'), digest(replay / 'events.jsonl'))
        count = 0
        for left, right in zip(recorded_frames(original), recorded_frames(replay), strict=True):
            count += 1
            self.assertEqual(left, right, f'第 {count} 帧不一致')
        self.assertEqual(count, manifest['D'])
        return dict(engine=manifest['engine'], frames=count, events=digest(original / 'events.jsonl'),
                    plan=manifest['worker'].get('planDigest'), firstDifference=None)

    def replay(self, exe, record, work):
        work.mkdir()
        trace = work / 'replayed'
        reply = invoke(exe, 'replay', record, trace)
        self.assertTrue(reply['match'])
        result = self.compare(record, trace)
        broken = work / 'truncated'
        shutil.copytree(record, broken)
        last = max((p for p in (broken / 'waves').glob('*.json') if p.stem.isdigit()), key=lambda p: int(p.stem))
        index = read(last.with_suffix('.index.json'))
        with last.open('r+b') as stream:
            stream.truncate(index['waveBytes'] - 1)
        # 只在另一个临时副本跳过第二个数据块。索引与后续完整块均保留。
        missing = work / 'missing'
        shutil.copytree(record, missing, ignore=lambda path, names: ['2.json'] if Path(path).name == 'waves' else [])
        self.assertFalse((missing / 'waves/2.json').exists())
        self.assertTrue((missing / 'waves/3.json').is_file())
        second = read(missing / 'waves/2.index.json')
        for target, info in ((broken, index), (missing, second)):
            # S 取未损坏记录的实际提交水位。D 由旧程序或本候选重新扫描数据块得出。
            committed = read(target / 'manifest.json')['S']
            recovered = subprocess.run([exe, 'recover', target], cwd=target.parent,
                                       capture_output=True, check=True, timeout=45)
            prefix = json.loads(recovered.stdout)
            self.assertTrue(prefix['ok'])
            self.assertFalse(prefix['resumable'])
            self.assertEqual(prefix['D'], info['first'] - 1)
            self.assertLess(prefix['D'], committed)
            dest = work / ('rejected-' + target.name)
            rejected = invoke(exe, 'replay', target, dest, 3)
            self.assertFalse(rejected.get('match', False))
            self.assertFalse(dest.exists())
            diagnostic = rejected['diagnostics'][0]
            self.assertEqual((diagnostic['code'], diagnostic['pointer']), ('record.incomplete', '/D'))
            result[target.name] = dict(code=diagnostic['code'], firstAffectedFrame=info['first'],
                                       D=prefix['D'], S=committed, resumable=prefix['resumable'],
                                       expectedPrefix=info['first'] - 1, removedBytes=1 if target == broken else info['waveBytes'])
        return result

    def drive(self, old, folder, name):
        source = folder / 'source'
        source.mkdir()
        for filename in FILES:
            shutil.copyfile(CASE / filename, source / filename)
        originals = inventory(source)
        entry = source / name
        before = folder / 'before'
        invoke(old, 'run', entry, before)
        records = inventory(before)
        data, _ = exercise(entry, driver=Path(__file__).with_suffix('.js'), ui_dir=Path(os.getenv('DDEA_TOPOLOGY_UI', UI)))
        self.assertEqual(Path(data['original']), entry)
        self.assertEqual(data['restored'], data['original'])
        self.assertEqual(data['restoredWorkload'], dict(kind='buck-g1', mode='pi'))
        self.assertEqual(len(data['requests']), 5)
        self.assertEqual(len(list(source.glob('DDEA-unified-*'))), 1)
        copy = Path(data['upgraded']['entry'])
        saved = Path(data['saved']['entry'])
        self.assertEqual(copy.parent.parent, source)
        self.assertEqual(saved.parent.parent, copy.parent)
        # 从可见预览核对本例的七类变化，独立检查实际落盘的依赖和时序。
        for item in ('Buck G1', '通用 L1', '0.00001 s', '100 ns', 'vout → PI1 → duty',
                     '12 V', '误差求和', '先积分', 'Kp=0.01', 'Ki=10', '偏置=0.5',
                     '初始积分为 0', '0.05 至 0.95', '同步 PWM', '初始占空比为 0.5',
                     '下周期装载', 'p_duty', '终点仅记录状态', '旧记录仍用旧版重放'):
            self.assertIn(item, data['upgraded']['diff'])
        self.assertIn('另存当前统一实验', data['saved']['diff'])
        for filename in (name, *FILES[2:]):
            self.assertIn(filename, data['upgraded']['diff'])
            self.assertIn(filename, data['saved']['diff'])
            self.assertEqual(digest(copy.parent / filename), digest(saved.parent / filename))
        for project in [copy, saved]:
            self.assertEqual(project.name, name)
            self.assertEqual(digest(project), originals[name])
            self.assertEqual(digest(project.parent / FILES[-1]), originals[FILES[-1]])
            model = read(project.parent / FILES[2])
            self.assertEqual(model['experiment']['workload'], dict(kind='circuit-l1', mode='unified'))
            self.assertEqual(model['experiment']['samplePeriod'], 1e-5)
            self.assertEqual(model['experiment']['maxStep'], 1e-7)
            driver, = model['experiment']['coupling']['drivers']
            self.assertEqual((driver['mode'], driver['initialDuty'], driver['frequency']),
                             ('synchronous', 0.5, 100000))
            self.assertEqual(model['instances'][0]['overrides']['kp'], 0.01)
            control = read(project.parent / FILES[3])
            self.assertEqual(control['clocks'][0]['period'], 1e-5)
            ref, error, pi = control['components']
            self.assertEqual((ref['value'], error['weights'], pi['id']), (12, {'in1': 1, 'in2': -1}, 'PI1'))
            self.assertEqual([pi[k] for k in ('kp', 'ki', 'bias', 'initialIntegral', 'min', 'max')],
                             [0.01, 10, 0.5, 0, 0.05, 0.95])
            self.assertEqual(control['probes'], [])
        initial, edited = data['frozen']
        self.assertEqual(initial['source'], data['saved']['root'])
        self.assertEqual(initial['breakpoints'], [2])
        self.assertEqual((initial['kp'], edited['kp']), (0.01, 0.012))
        self.assertNotEqual(initial['plan'], edited['plan'])
        self.assertEqual(data['paused']['runId'], data['completed']['runId'])
        self.assertEqual(data['stepped']['runId'], data['completed']['runId'])
        self.assertEqual((data['paused']['S'], data['stepped']['S']), (2, 3))
        self.assertEqual(data['second']['runId'], data['stopped']['runId'])
        self.assertNotEqual(data['second']['runId'], data['completed']['runId'])
        completed = Path(data['completed']['outDir'])
        current = self.replay(CLI, completed, folder / 'current')
        self.assertEqual(current['plan'], initial['plan'])
        stopped = read(Path(data['stopped']['outDir']) / 'manifest.json')
        self.assertEqual(stopped['status'], 'cancelled')
        # 取消时可以完整落盘已提交的前缀，但不能将其作为完整仿真。
        self.assertFalse(stopped['simulated'])
        self.assertEqual((stopped['D'], stopped['S']), (2, 2))
        data['cancelledPrefix'] = {k: stopped[k] for k in ('D', 'S', 'recordComplete', 'simulated', 'status')}
        self.assertEqual(stopped['worker']['planDigest'], edited['plan'])
        after = folder / 'after'
        invoke(old, 'run', entry, after)
        rerun = self.compare(before, after)
        prior = self.replay(old, before, folder / 'old')
        self.assertEqual(records, inventory(before))
        self.assertEqual(originals, {f: digest(source / f) for f in FILES})
        return dict(host=str(HOST), smoke=read(source / 'smoke.json'), files=originals, record=records,
                    oldRun=rerun, oldReplay=prior, copyReplay=current, result=data)

    def test_uc30_upgrade(self):
        old = Path(os.environ['DDEA_UPGRADE_OLD_CLI']).resolve(strict=True)
        report = read(Path(os.environ['DDEA_UPGRADE_OLD_REPORT']))
        self.assertEqual((report['stage'], report['ok']), ('U0', True))
        self.assertNotEqual(old, CLI.resolve())
        ids = {name: digest(old.with_name(name)) for name in ['ddea.exe', 'ddea_worker.exe']}
        for name, sha in ids.items():
            self.assertEqual(report['binaries'][name], sha)
        for name in FILES[:2]:
            with self.subTest(entry=name), tempfile.TemporaryDirectory() as tmp:
                data = self.drive(old, Path(tmp), name)
                evidence('upgrade-uc30-' + Path(name).stem, dict(oldHead=report['head'], oldBinaries=ids,
                                                                 current=digest(CLI), **data))


if __name__ == '__main__':
    unittest.main()

"""原理图统一路由专项：只运行本文件，使用工程副本和真实 WebView2。"""
import hashlib
import json
import math
import os
from pathlib import Path
import shutil
import tempfile
import unittest
from unittest.mock import patch

from webview2_g2 import CLI, HOST, ROOT, UI, WIRED, cli, exercise, read


ORIGINAL = ROOT / 'examples/Buck闭环负载阶跃'
DRIVER = Path(__file__).with_suffix('.js')


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def plan_digest(path):
    return cli('compile', path, '--target', 'L1', '--explain')['planDigest']


def timings(samples):
    ordered = sorted(samples)
    return {'count': len(samples), 'p50Ms': ordered[math.ceil(.5 * len(samples)) - 1],
            'p95Ms': ordered[math.ceil(.95 * len(samples)) - 1], 'maxMs': ordered[-1]}


def build_info(ui):
    return {'host': str(HOST.resolve()), 'hostSha256': sha(HOST), 'cli': str(CLI.resolve()), 'cliSha256': sha(CLI),
            'frontend': str(ui.resolve()), 'assets': {p.name: sha(p) for p in sorted((ui / 'assets').glob('*.js'))},
            'input': '合成指针事件'}


class WebView2Routes(unittest.TestCase):
    def setUp(self):
        root = Path(os.environ.get('DDEA_ROUTE_REPORT', ROOT / 'target/reports/routes-current')).resolve()
        root.mkdir(parents=True, exist_ok=True)
        self.report = Path(tempfile.mkdtemp(dir=root, prefix=self._testMethodName + '-'))
        self.driver_env = patch.dict(os.environ, {'DDEA_DIAGRAM_DIR': str(self.report)})
        self.driver_env.start()
        self.addCleanup(self.driver_env.stop)
        print(f'路由专项输出目录：{self.report}', flush=True)

    def save_result(self, data):
        (self.report / '专项结果.json').write_text(json.dumps(data, ensure_ascii=False, indent=2), encoding='utf-8')

    def original_copy(self, name):
        folder = self.report / name
        folder.mkdir()
        originals = {}
        for file in ('buck_coupled.ddec', 'buck-model.json'):
            path = ORIGINAL / file
            originals[file] = sha(path)
            self.addCleanup(lambda p=path, digest=originals[file]: self.assertEqual(digest, sha(p), f'原件被改写：{p}'))
            shutil.copyfile(path, folder / file)
            self.assertEqual(originals[file], sha(folder / file))
        return folder / 'buck_coupled.ddec', originals

    def test_routing_transactions(self):
        fixtures = HOST.parent / 'fixtures/wired' if HOST.name.lower() == 'ddeasim.exe' else WIRED
        source = fixtures / 'closed_loop_buck.ddec'
        original = sha(source)
        model = read(source)
        layout = model['view']['components']
        positions = {
            'Vin': (80, 260, 0), 'Q1': (300, 100, 0), 'D1': (400, 260, 270),
            'L1': (500, 100, 0), 'C1': (700, 260, 0), 'Load': (900, 260, 90), 'GND': (400, 420, 0),
            'LoadStep': (1120, 330, 0), 'PWM1': (250, 620, 270), 'Vout': (1040, 20, 0),
            'VGE': (780, 520, 0), 'Ref': (80, 620, 0), 'Error': (450, 620, 0),
            'PI1': (620, 620, 0), 'Scope1': (1250, 140, 0), 'Scope2': (1120, 600, 0),
        }
        for key, (x, y, rotation) in positions.items():
            layout[key] = {**layout.get(key, {}), 'x': x, 'y': y, 'rotation': rotation}
        model['view']['snapToGrid'] = False
        # 宿主仅允许在系统临时目录的独立工程副本内执行冒烟另存。
        with tempfile.TemporaryDirectory(prefix='ddea-route-') as tmp, patch.dict(
                os.environ, {'DDEA_SMOKE_SAVE_CIRCUIT': 'layout-copy.ddec'}):
            entry = Path(tmp) / '路由专项工程.ddec'
            entry.write_text(json.dumps(model, ensure_ascii=False, indent=2), encoding='utf-8')
            before = plan_digest(entry)
            edited, _ = exercise(entry, editor='edit', driver=DRIVER)
            copy = Path(tmp) / 'layout-copy.ddec'
            self.assertEqual(entry.resolve(), Path(edited['path']).resolve())
            self.assertEqual(copy.resolve(), Path(edited['copyPath']).resolve())
            self.assertEqual(read(entry), read(copy), '另存副本没有保留模型与布局')
            self.assertEqual(before, plan_digest(entry))
            for key, path in [('path', entry), ('copyPath', copy)]:
                edited[key] = str(shutil.copyfile(path, self.report / path.name))
            shutil.copyfile(entry.parent / 'smoke.json', self.report / 'edit-smoke.json')
        reopened, _ = exercise(Path(edited['copyPath']), editor='reopen', driver=DRIVER)
        self.assertEqual(edited['graph'], reopened['graph'])
        self.assertTrue(edited['previewMatches'] and edited['cancelled'] and edited['undoRedo'])
        self.assertCountEqual([(review['action'], review['scope']) for review in edited['reviews']],
                              [(action, scope) for action in ['tidy', 'reroute'] for scope in ['sheet', 'network']])
        for review in edited['reviews']:
            self.assertTrue(review['cancelled'])
            self.assertEqual(review['applied'], review['undone'])
        saved = read(Path(edited['path']))
        self.assertIn('electrical:out', saved['view']['routeGraphs'])
        after = plan_digest(Path(edited['copyPath']))
        self.assertEqual(before, after, '几何编辑改变了求解计划')
        self.assertEqual(original, sha(source), '专项改写了原始样例')
        result = {**edited, 'reopened': True, 'planDigestUnchanged': before == after, 'planDigest': after,
                  'sourceUnchanged': True, 'sourceSha256': original}
        self.save_result({**result, 'build': build_info(UI), 'saveAs': '宿主另存接口'})

    def test_buck_original_layout(self):
        """P01、P02 使用原样工程，不替换位置、吸附选项或参考模型。"""
        entry, originals = self.original_copy('原样工程')
        initial, before = read(entry), plan_digest(entry)
        feedback = initial['view']['wires']['feedback']
        self.assertEqual([p['y'] for p in feedback['waypoints']], [110, 110, 517.04, 517.04])
        connection = next(c for c in initial['experiment']['wiring']['connections'] if c['id'] == 'feedback')
        self.assertEqual(connection['from'], dict(instanceId='Uout', portId='out'))
        self.assertEqual(connection['to'], dict(instanceId='Error', portId='in2'))
        evidence = {}
        for phase in ('buck-edit', 'buck-reedit', 'buck-verify'):
            result, _ = exercise(entry, editor=phase, driver=DRIVER)
            evidence[phase] = result
            shutil.copyfile(entry.parent / 'smoke.json', self.report / (phase + '-smoke.json'))
            shutil.copyfile(entry, self.report / (phase + '.ddec'))
            saved = read(entry)
            self.assertEqual(saved['view']['wires']['feedback'], feedback, '小数折点或反馈线路径发生改变')
            self.assertEqual(saved['view']['gridSize'], initial['view']['gridSize'])
            self.assertEqual(saved['view']['snapToGrid'], initial['view']['snapToGrid'])
            self.assertEqual({k: v for k, v in saved.items() if k != 'view'},
                             {k: v for k, v in initial.items() if k != 'view'}, '纯布局操作修改了模型')
            self.assertEqual(before, plan_digest(entry), '纯布局操作修改了求解计划')
            self.assertEqual(result['graph'], saved['view']['routeGraphs']['electrical:in'])
            if phase != 'buck-verify':
                self.assertEqual(entry.resolve(), Path(result['path']).resolve())
                self.assertTrue(result['navigationProtected'] and result['previewMatches'])
                self.assertEqual(result['viewOnly'], phase == 'buck-edit')
        self.assertEqual(evidence['buck-edit']['graph'], evidence['buck-reedit']['initial'])
        self.assertEqual(evidence['buck-reedit']['graph'], evidence['buck-verify']['graph'])
        self.assertTrue(evidence['buck-reedit']['draftRestored'])
        self.assertEqual(sha(entry.with_name('buck-model.json')), originals['buck-model.json'])
        self.assertEqual(originals, {name: sha(ORIGINAL / name) for name in originals})
        self.save_result({'build': build_info(UI), 'sourceSha256': originals, 'sourceUnchanged': True,
                          'planDigest': before, 'planDigestUnchanged': True, 'evidence': evidence,
                          'draft': '使用正式导出内容与文件输入控件，冒烟模式未调用原生文件对话框'})

    @unittest.skipUnless(os.getenv('DDEA_ROUTE_TIMING') == '1', '设置 DDEA_ROUTE_TIMING=1 后单独测量')
    def test_buck_drag_timing(self):
        """W8 统计合成输入到下一次画布绘制回调完成的耗时，保留每轮样本。"""
        builds = {}
        if old := os.getenv('DDEA_ROUTE_BASELINE_UI'):
            builds['baseline'] = Path(old)
        builds['current'] = UI
        evidence = {}
        for name, ui in builds.items():
            entry, originals = self.original_copy(name)
            result, _ = exercise(entry, editor='buck-timing', driver=DRIVER, ui_dir=ui)
            self.assertEqual(originals['buck_coupled.ddec'], sha(entry))
            self.assertEqual(len(result['rounds']), 5)
            samples = []
            for row in result['rounds']:
                self.assertEqual(len(row['elapsedMs']), 200)
                row.update(timings(row['elapsedMs']))
                samples.extend(row['elapsedMs'])
            result.update(timings(samples), rejected=sum(row['rejected'] for row in result['rounds']),
                          sourceSha256=originals, build=build_info(ui))
            evidence[name] = result
            print(f"{name} 共 {len(samples)} 次，P50 {result['p50Ms']:.2f} ms，P95 {result['p95Ms']:.2f} ms，"
                  f"最慢 {result['maxMs']:.2f} ms，拒绝 {result['rejected']} 次。", flush=True)
            self.save_result(evidence)
        if 'baseline' in evidence:
            for key in ('sourceSha256', 'userAgent', 'size', 'pixelRatio', 'zoom', 'grab', 'offsets', 'warmup'):
                self.assertEqual(evidence['baseline'][key], evidence['current'][key], f'对比环境或轨迹不一致：{key}')


if __name__ == '__main__':
    unittest.main()

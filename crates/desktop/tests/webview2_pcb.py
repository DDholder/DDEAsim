"""PCB 工作台定向桌面验收。使用真实 WebView2、临时文件与独立 CLI 记录。"""
import base64
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest
from unittest.mock import patch

from webview2_g2 import CASE, CLI, HOST, ROOT, UI, cli, exercise, read, recorded_frames

if HOST.name.lower() == 'ddeasim.exe':
    # 解压包复核必须使用本包的前端、工程、原板和运行时。
    CASE = HOST.parent / 'fixtures/a3/v06_buck_coupled'
    PCB = HOST.parent / 'fixtures/pcb'
    UI = HOST.parent / 'ui'
else:
    PCB = ROOT / 'tests/pcb'
DRIVER = ROOT / 'ui/packages/workbench/tests/pcb_webview.js'


def prepare(base, name):
    study = read(PCB / 'studies' / (name + '.json'))
    source = PCB / 'studies' / study['boardPath']
    study['boardPath'] = source.name
    shutil.copyfile(source, base / source.name)
    entry = base / (name + '.json')
    entry.write_text(json.dumps(study, ensure_ascii=False), encoding='utf8')
    return entry


def drive(folder, mode, entry='buck_coupled.ddec', **options):
    with patch.dict(os.environ, {'DDEA_SMOKE_PCB_' + k.upper(): str(v) for k, v in options.items()}):
        result, _ = exercise(folder / entry, editor='pcb-' + mode,
                             driver=DRIVER, ui_dir=Path(os.getenv('DDEA_PCB_UI', UI)))
    shots = result.pop('shots')
    if target := os.getenv('DDEA_PCB_EVIDENCE'):
        destination = Path(target)
        destination.mkdir(exist_ok=True, parents=True)
        (destination / (mode + '.json')).write_text(
            json.dumps(result, ensure_ascii=False, indent=2), encoding='utf8')
        for key, raw in shots.items():
            if key not in {'v09-current', 't01-pair', 'v07-pair', 'eka-top', 'eka-schematic', 'eka-thermal', 'eka-feedback',
                           'eka-3d', 'eka-3d-back', 'eka-3d-part', 'eka-thermal-3d', 'eka-frame-3d', 'eka-stack-3d',
                           'eka-overlay-volume', 'eka-overlay-cloud', 'eka-overlay-slice',
                           'eka-overlay-heat', 'eka-overlay-both'}:
                raise AssertionError('不支持的画布证据标识')
            (destination / (key + '.png')).write_bytes(base64.b64decode(raw, validate=True))
    return result


class WebView2Pcb(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.folder = Path(temp.name) / '工作台'
        shutil.copytree(CASE, self.folder, ignore=shutil.ignore_patterns('.ddea_runs'))

    def test_schematic(self):
        source = PCB / 'studies/eka-buck.ddec'
        entry = self.folder / source.name
        shutil.copyfile(source, entry)
        self.assertTrue(cli('compile', entry, '--target', 'L1', '--explain')['ok'])
        out = self.folder / '双相波形'
        cli('run', entry, '--out', out)
        frames = list(recorded_frames(out))
        self.assertEqual(len(frames), 801)
        self.assertAlmostEqual(frames[-1]['time'], 80e-6, places=12)
        # 20 个完整周期，右端点 80 µs 属于下一周期。
        samples = [f['values'] for f in frames[:-1]]
        for phase in (1, 2):
            high = [v[f'G["hi{phase}"]'] for v in samples]
            low = [v[f'G["lo{phase}"]'] for v in samples]
            self.assertEqual(high, ([2-phase]*20 + [phase-1]*20)*20)
            self.assertEqual(low, [1-x for x in high])
            current = [v[f'I["L{phase}01"]'] for v in samples]
            self.assertAlmostEqual(sum(current) / len(current), 1, delta=0.02)
            self.assertAlmostEqual(max(current[-40:])-min(current[-40:]), 12/11, delta=0.01)
        self.assertAlmostEqual(sum(v['V["OUT","0"]'] for v in samples) / len(samples), 12, delta=0.02)

        data = drive(self.folder, 'schematic', entry=entry.name)['data']
        ids = [c['id'] for c in read(source)['components']]
        self.assertCountEqual([row['source'] for row in data['checks']], ids)
        self.assertCountEqual([row['target'] for row in data['checks']], ids)
        self.assertEqual(source.read_bytes(), entry.read_bytes())

    def test_board3d(self):
        data = drive(self.folder, 'board3d')['data']
        self.assertEqual(data['demo']['demoCase'], 't04-gnd-a')
        self.assertEqual(data['count'], 105)
        self.assertEqual(data['selected'], 'Q101')
        for name in ('top', 'hidden', 'back', 'iso', 'detail'):
            self.assertGreater(data[name]['colors'], 24)
            self.assertGreater(data[name]['opaque'], 0)

    def test_board_overlay(self):
        # 同一工作台重开反馈，随后由桌面宿主实算传导。两份原始记录独立核对。
        folder = self.folder / '整板反馈'
        source = os.getenv('DDEA_PCB_RECORD_FEEDBACK')
        if source:
            shutil.copytree(Path(source), folder)
        else:
            subprocess.run([CLI, 'pcb', 'analyze', 'eka', '--preset', 'feedback', '--out', folder],
                           timeout=600, check=True, capture_output=True)
        result = drive(self.folder, 'overlay', experimentHistory=folder.name)
        data = result['data']
        thermal = read(folder / 'manifest.json')['record']
        emi_dir = Path(data['emi']['dir'])
        emi = read(emi_dir / 'manifest.json')['record']
        self.assertEqual(thermal['runId'], data['thermal']['runId'])
        self.assertEqual(emi['runId'], data['emi']['runId'])
        self.assertEqual(emi['kind'], 'emi')
        self.assertEqual(emi['boardSha256'], thermal['boardSha256'])
        self.assertEqual(emi['studyDigest'], thermal['studyDigest'])
        self.assertEqual(emi['boardSha256'], read(PCB / 'studies/t04-gnd-a.json')['boardSha256'])
        excitation = read(emi_dir / 'experiment.json')['settings']['excitation']
        self.assertEqual(excitation['frequencyHz'], 250000)
        self.assertEqual(len(read(emi_dir / 'result.json')['source']), excitation['samples'])
        for field, height in [('magnetic', 3), ('electric', 6)]:
            self.assertEqual(data[field]['height'], height)
            self.assertEqual(data[field]['samples'], 20)
            peak = data[field]['peak']
            self.assertGreater(peak, 0)
            self.assertAlmostEqual(data[field]['point'], peak, delta=peak*1e-6)
        self.assertGreaterEqual(data['pair']['field'], 0)

        output = read(folder / 'result.json')
        cells = output['cells']
        top = [c for c in cells if c['layer'] == 0]
        self.assertAlmostEqual(data['steady'], max(c['temperatureC'] for c in top), delta=1e-6)
        self.assertAlmostEqual(data['rise'], max(c['riseK'] for c in top), delta=1e-6)
        self.assertAlmostEqual(data['area'], 1e6*sum(c['areaM2'] for c in top if c['temperatureC'] > 55), delta=1e-5)
        frame = output['transient']['frames'][1]['temperatureC']
        self.assertAlmostEqual(data['transient'], max(frame[i] for i, c in enumerate(cells) if c['layer'] == 1),
                               delta=1e-6)
        dx, dy = output['levels'][-1]['cellSizeM']
        center = [c['temperatureC'] for c in top if abs(c['centerM'][0] - 0.142) <= dx/2 + 1e-10
                  and abs(c['centerM'][1] - 0.087125) <= dy/2 + 1e-10]
        for value in (data['center'], data['pair']['heat']):
            self.assertTrue(any(abs(t-value) < 1e-6 for t in center), (value, center))
        for name in ('volumeSlice', 'volumeCloud', 'sliceCloud', 'cloud', 'slice', 'heat', 'both'):
            self.assertGreater(data['changes'][name], 8)

    def test_thermal3d(self):
        # 复用同一份真实双向反馈归档，比较稳态和第 2 个瞬态帧。
        folder = self.folder / '分层热场'
        source = os.getenv('DDEA_PCB_RECORD_FEEDBACK')
        if source:
            shutil.copytree(Path(source), folder)
        else:
            subprocess.run([CLI, 'pcb', 'analyze', 'eka', '--preset', 'feedback', '--out', folder],
                           timeout=600, check=True, capture_output=True)
        output = read(folder / 'result.json')
        cells = output['cells']
        frame = output['transient']['frames'][1]['temperatureC']
        data = drive(self.folder, 'thermal3d', experimentHistory=folder.name)['data']
        self.assertEqual(data['opened']['runId'], read(folder / 'manifest.json')['record']['runId'])
        for key, layer in [('steady', 0), ('transient', 1)]:
            row = data[key]
            self.assertEqual(row['layer'], layer)
            values = [(c, c['temperatureC'] if key == 'steady' else frame[i])
                      for i, c in enumerate(cells) if c['layer'] == layer]
            lo = min(t for _, t in values)
            hi = max(t for _, t in values)
            self.assertAlmostEqual(row['range']['min'], lo, delta=1e-5)
            self.assertAlmostEqual(row['range']['max'], hi, delta=1e-5)
            self.assertAlmostEqual(row['peak'], hi, delta=1e-5)
            area = sum(c['areaM2'] for c, t in values if t > row['limit'])
            self.assertAlmostEqual(row['area'], area * 1e6, delta=1e-5)
            # EKA 板中心 (142, 87.125) mm 位于相邻列的公共边上，点选读原始单元，颜色取中间值。
            dx, dy = output['levels'][-1]['cellSizeM']
            center = [t for c, t in values if abs(c['centerM'][0] - 0.142) <= dx/2 + 1e-10
                      and abs(c['centerM'][1] - 0.087125) <= dy/2 + 1e-10]
            self.assertTrue(any(abs(t - row['point']) < 1e-5 for t in center), (row['point'], center))
            palette = ['112a66', '205fa6', '18a3aa', '77cd8f', 'f8e266', 'ff8e38', 'be2436']
            pos = 6 * (sum(center)/len(center) - lo) / (hi - lo)
            index = min(5, int(pos))
            a, b = (bytes.fromhex(palette[i]) for i in (index, index + 1))
            for j in range(3):
                expected = a[j] + (b[j] - a[j]) * (pos - index)
                self.assertAlmostEqual(row['shot']['center'][j], expected, delta=12)
        self.assertAlmostEqual(data['range']['min'], min(frame), delta=1e-5)
        self.assertAlmostEqual(data['range']['max'], max(frame), delta=1e-5)
        self.assertAlmostEqual(data['bottom'], max(frame[i] for i, c in enumerate(cells) if c['layer'] == 3),
                               delta=1e-5)

    def test_workbench(self):
        source = prepare(self.folder, 'v09')
        board = self.folder / read(source)['boardPath']
        before = hashlib.sha256(board.read_bytes()).hexdigest()
        output = self.folder / '另存分析.json'
        result = drive(self.folder, 'v09', open=source.name, save=output.name)
        data = result['data']
        self.assertEqual(data['open']['boardSha256'], before)
        self.assertEqual(hashlib.sha256(board.read_bytes()).hexdigest(), before)
        self.assertEqual(data['id'], '00000000-0000-4000-8000-000000000009')
        self.assertGreater(data['hotspot'], 0)
        self.assertAlmostEqual(data['mean'], 10 / (0.5 * 0.035), delta=2)
        self.assertEqual([p['sequence'] for p in result['progress']], list(range(1, 11)))
        self.assertEqual(len([r for r in result['results'] if r['action'] == 'run']), 1)
        rerun = cli('pcb', 'run', output, '--out', self.folder / 'cli')['record']
        verified = cli('pcb', 'verify', data['run']['dir'])['record']
        self.assertEqual(rerun['inputDigest'], verified['inputDigest'])
        self.assertEqual(verified['inputDigest'], data['run']['digest'])
        for left, right in zip(verified['paths'][0]['levels'], rerun['paths'][0]['levels'], strict=True):
            for key in ('voltageDropV', 'resistanceOhm', 'copperLossW'):
                reference = right['solution'][key]
                self.assertAlmostEqual(left['solution'][key], reference, delta=abs(reference) * 1e-6 + 1e-9)
            for a, b in zip(left['solution']['vias'], right['solution']['vias'], strict=True):
                self.assertEqual(a['id'], b['id'])
                self.assertEqual(a['layers'], b['layers'])
                self.assertAlmostEqual(a['currentA'], b['currentA'], delta=abs(b['currentA']) * 1e-6 + 1e-6)
        voltage = verified['paths'][0]['levels'][-1]['solution']['voltageDropV']
        self.assertAlmostEqual(data['voltage'] * 1e-3, voltage, delta=1e-9)

    def test_compare(self):
        source = prepare(self.folder, 'v07')
        original = self.folder / '均匀铜条'
        record = cli('pcb', 'run', prepare(self.folder, 't01'), '--out', original)['record']
        report = self.folder / '两版对照.md'
        result = drive(self.folder, 'compare', open=source.name, history=original.name, export=report.name)
        data = result['data']
        self.assertEqual(data['first']['runId'], record['runId'])
        self.assertAlmostEqual(data['t01'], 49.142857, delta=1e-5)
        comparison = cli('pcb', 'compare', original, data['second']['dir'])['comparison']
        self.assertTrue(comparison['comparable'])
        self.assertGreater(comparison['copperLossW']['change'], 0)
        self.assertTrue(comparison['copperLossW']['resolved'])
        self.assertEqual(data['loss'], '增大')
        self.assertIn(data['first']['runId'], report.read_text(encoding='utf8'))
        self.assertIn(data['second']['runId'], report.read_text(encoding='utf8'))

    def test_eka(self):
        result = drive(self.folder, 'eka')
        data = result['data']
        self.assertEqual(data['first']['demoCase'], 't04-gnd-a')
        self.assertEqual(data['second']['demoCase'], 't04-gnd-b')
        self.assertEqual(data['first']['boardSha256'], data['second']['boardSha256'])
        self.assertEqual(data['first']['boardSha256'], read(PCB / 'studies/t04-gnd-a.json')['boardSha256'])
        self.assertNotEqual(data['instance'], '未提供')
        self.assertEqual(data['variable'], read(PCB / 'studies/t04-gnd-b.json')['researchVariable'])
        self.assertLessEqual(data['cancelMs'], 5000)
        self.assertFalse(list((self.folder / 'pcb-runs').glob('*/manifest.json')))

    def exercise_lab(self, name):
        # 三档提取、完整热循环耗时可能超过桌面脚本的 70 s，先独立归档，再核验桌面重开与交互。
        options = {}
        if name in {'parasitics', 'pdn', 'dpt', 'feedback'}:
            target = self.folder / ('历史-' + name)
            source = os.getenv('DDEA_PCB_RECORD_' + name.upper())
            if source:
                shutil.copytree(Path(source), target)
            else:
                subprocess.run([CLI, 'pcb', 'analyze', 'eka', '--preset', name,
                                '--out', target], timeout=600, check=True, capture_output=True)
            options['experimentHistory'] = target.name
        if name == 'replay':
            source = self.folder / 'L1运行'
            cli('run', PCB / 'parasitics/eka-l1.ddec', '--out', source)
            options['experimentWindow'] = source.name
        if name == 'emi':
            options['experimentExport'] = '传导两版对照.md'
        result = drive(self.folder, 'lab-' + name, **options)
        data = result['data']
        folder = Path(data['run']['dir'])
        manifest = read(folder / 'manifest.json')
        record = manifest['record']
        self.assertEqual(manifest['status'], 'completed')
        self.assertEqual(record['runId'], data['run']['runId'])
        self.assertEqual(record['boardSha256'], read(PCB / 'studies/t04-gnd-a.json')['boardSha256'])
        self.assertEqual(record['inputDigest'], data['run']['digest'])
        self.assertEqual(len(data['metrics']), len(record['metrics']))
        for metric in record['metrics']:
            value = metric['value']
            if abs(value) < 1e-4 or abs(value) >= 1e7:
                self.assertEqual(data['metrics'][metric['key']], float(f'{value:.4e}'))
            else:
                self.assertAlmostEqual(data['metrics'][metric['key']], value, delta=5e-8)
        self.assertTrue(all(v > 1 for v in data['counts'].values()))
        self.assertFalse([item for item in result['results'] if not item['ok']])
        return data, folder

    def test_thermal(self):
        data, folder = self.exercise_lab('thermal')
        maximum = max(cell['temperatureC'] for cell in read(folder / 'result.json')['cells'] if cell['layer'] == 1)
        self.assertAlmostEqual(maximum, data['selected'], delta=1e-4)

    def test_thermal_history(self):
        folder = self.folder / '历史热场'
        cli('pcb', 'analyze', 'eka', '--preset', 'thermal', '--out', folder)
        record = read(folder / 'manifest.json')['record']
        result = drive(self.folder, 'history', experimentHistory=folder.name)
        self.assertEqual(result['data']['opened']['runId'], record['runId'])
        self.assertAlmostEqual(result['data']['peak'], read(folder / 'result.json')['levels'][-1]['maxC'], delta=1e-4)

    def test_feedback(self):
        data, folder = self.exercise_lab('feedback')
        transient = read(folder / 'result.json')['transient']
        self.assertTrue(transient['feedback'])
        self.assertEqual(len(transient['history']), data['counts']['time'])

    def test_parasitics(self):
        data, folder = self.exercise_lab('parasitics')
        sweep = read(folder / 'result.json')['sweep']
        self.assertEqual(sum(row['frequencyHz'] > 0 for row in sweep), data['counts']['magnitude'])
        self.assertGreater(data['metrics']['loopH'], 0)

    def test_pdn(self):
        data, folder = self.exercise_lab('pdn')
        response = read(folder / 'result.json')['response']
        self.assertEqual(len(response['points']), data['counts']['magnitude'])
        self.assertEqual(len(response['step']['timeS']), data['counts']['step'])

    def test_emi(self):
        data, folder = self.exercise_lab('emi')
        output = read(folder / 'result.json')
        self.assertEqual(len(output['source']), data['counts']['source'])
        self.assertEqual(sum(v['channel'] == 'differential' and v['dbuv'] is not None
                             for v in output['readings']), data['counts']['receiver'])
        after = read(Path(data['second']['dir']) / 'result.json')
        self.assertGreater(after['dcDropV'], 0)
        report = (self.folder / '传导两版对照.md').read_text(encoding='utf8')
        self.assertIn(data['run']['runId'], report)
        self.assertIn(data['second']['runId'], report)

    def test_buck(self):
        data, folder = self.exercise_lab('buck')
        result = read(folder / 'result.json')
        self.assertAlmostEqual(data['metrics']['outputV'], 12, delta=0.12)
        self.assertEqual(len(result['buckSamples']), data['counts']['all'])
        self.assertEqual(data['counts']['cycle'], 400)
        self.assertEqual(data['counts']['adc'], data['counts']['means'])

    def test_closed_loop(self):
        data, folder = self.exercise_lab('closed-loop')
        result = read(folder / 'result.json')
        self.assertGreater(data['metrics']['groundV'], 0)
        self.assertLessEqual(result['line']['maxError'], 0.03)
        self.assertEqual(data['counts']['cycle'], 400)

    def test_load(self):
        data, _ = self.exercise_lab('load')
        self.assertEqual(data['counts'], {'voltage': 21, 'efficiency': 20, 'held': 3})
        self.assertEqual(data['selected'], [12, 21, 23])

    def test_replay(self):
        data, result = self.exercise_lab('replay')
        original = read(self.folder / 'L1运行/manifest.json')
        self.assertEqual(data['selected'], original['runId'])
        self.assertEqual(read(result / 'result.json')['label'], '开环重放（不向 L1 反馈）')
        self.assertGreater(data['counts']['wave'], 10)

    def test_resume(self):
        data, folder = self.exercise_lab('resume')
        start = read(folder / 'result.json')['transient']
        end = read(Path(data['second']['dir']) / 'result.json')['transient']
        self.assertFalse(start['finished'])
        self.assertAlmostEqual(start['checkpoint']['timeS'], 60)
        self.assertTrue(end['finished'])
        self.assertAlmostEqual(end['checkpoint']['timeS'], 300)
        self.assertEqual(len(end['history']), data['counts']['time'])

    def test_extract_quick(self):
        data, _ = self.exercise_lab('parasitics-quick')
        self.assertAlmostEqual(data['metrics']['loopH'], 3.86793e-9, delta=1e-13)

    def test_driven(self):
        data = drive(self.folder, 'driven')['data']
        settings = read(Path(data['run']['dir']) / 'experiment.json')['settings']
        self.assertIn(data['upstream']['runId'], settings['source'])
        self.assertEqual(settings['excitation']['type'], 'currents')
        self.assertTrue(settings['excitation']['synchronous'])
        self.assertEqual(len(settings['excitation']['plusA']), data['samples'])
        self.assertEqual(data['samples'], 400 * 128)
        self.assertLess(settings['excitation']['antiAliasHz'], settings['sampleHz'] / 2)

    def test_hot(self):
        data = drive(self.folder, 'hot')['data']
        thermal = read(Path(data['source']['dir']) / 'result.json')
        area = sum(c['copperAreaM2'] for c in thermal['cells'])
        mean = sum(c['copperAreaM2'] * c['temperatureC'] for c in thermal['cells']) / area
        warm = read(Path(data['warm']['dir']) / 'result.json')
        cold = read(Path(data['cold']['dir']) / 'result.json')
        self.assertEqual(warm['temperature']['runId'], data['source']['runId'])
        self.assertAlmostEqual(mean, data['mean'], delta=1e-7)
        self.assertAlmostEqual(warm['temperature']['meanC'], mean, delta=1e-9)
        self.assertNotEqual(warm['response']['points'][0]['zOhm'], cold['response']['points'][0]['zOhm'])

    def test_pdn_quick(self):
        data, _ = self.exercise_lab('pdn-quick')
        self.assertGreater(data['metrics']['peakV'], 0)

    def test_dpt_quick(self):
        data, _ = self.exercise_lab('dpt-quick')
        self.assertGreater(data['metrics']['extractedPeak'], 0)

    def test_dpt(self):
        data, _ = self.exercise_lab('dpt')
        self.assertGreater(data['metrics']['extractedEon'], 0)
        self.assertGreater(data['metrics']['extractedEoff'], 0)


if __name__ == '__main__':
    unittest.main()

"""Windows: build Release CLI, worker, desktop and UI, then run this file with -v.

Serve the actual Workbench bundle with a DOM driver; exercise both entry points,
same-window navigation, committed records and independent CLI replay on temporary copies.
"""
import base64
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import threading
import unittest
from urllib.parse import urlsplit

ROOT = Path(__file__).resolve().parents[3]
HOST = Path(os.getenv('DDEA_DESKTOP_HOST', ROOT / 'target/release/desktop_host.exe'))
CLI = HOST.parent / 'runtime/ddea.exe' if HOST.name.lower() == 'ddeasim.exe' else HOST.with_name('ddea.exe')
UI = ROOT / 'ui/packages/workbench/dist'
CASE = ROOT / 'tests/app/fixtures/a3/v06_buck_coupled'


def read(path):
    return json.loads(path.read_bytes())


def cli(*args):
    proc = subprocess.run([CLI, *args], capture_output=True, timeout=45)
    if proc.returncode:
        raise AssertionError((proc.returncode, proc.stdout, proc.stderr))
    return json.loads(proc.stdout)


def recorded_frames(record):
    blocks = (record / 'waves').glob('*.json')
    for block in sorted((p for p in blocks if p.stem.isdigit()), key=lambda p: int(p.stem)):
        yield from read(block)['frames']


def probes(record):
    for frame in recorded_frames(record):
        values = frame['values']
        yield frame['s'], frame['time'], values['V["out","0"]'], values['Y["duty"]']


def circuit_reference(root, output):
    """直接用通用编译器求解同一份原电路，保持临时源文件不变。"""
    model = read(root)
    model['experiment'].update(workload=dict(kind='circuit-l1', mode='pi'),
                               feedback=dict(p='out', n='0'), maxStep=1e-6, samplePeriod=1e-5)
    entry = root.with_name('reference.ddec')
    entry.write_text(json.dumps(model), encoding='utf8')
    cli('run', entry, '--out', output)


def execution_plan(editor):
    """Remove the editor's display metadata, not execution slots or bindings."""
    instances = []
    for source in editor['instances']:
        instance = {key: source[key] for key in ('slot', 'source', 'path', 'ports', 'effective')}
        instance['probes'] = []
        for p in source['probes']:
            probe = {key: p[key] for key in ('slot', 'key', 'name', 'dtype', 'unit', 'policy', 'side')}
            probe['id'] = p['probeId']
            instance['probes'].append(probe)
        instances.append(instance)
    return {'connections': editor['connections'], 'instances': instances}


def exercise(entry, *, demo=False, drive=False, load=False, pwm_step='', igbt_voltage=0, branch=False, series='',
             meter=False, editor='', ui_dir=UI, driver=None, measurement=None):
    # Restrict the loopback origin to the bundle and test driver only.
    assets = {'/assets/' + p.name: p for p in (ui_dir / 'assets').iterdir() if p.is_file()}
    html = (ui_dir / 'index.html').read_text(encoding='utf8').replace(
        '<head>', f'<head><script src="/driver.js" data-drive="{int(drive)}" data-load="{int(load)}" '
                  f'data-pwm-step="{pwm_step}" data-igbt-voltage="{igbt_voltage}" data-branch="{int(branch)}" '
                  f'data-series="{series}" data-editor="{editor}" data-meter="{int(meter)}"></script>')
    assets['/driver.js'] = driver or Path(__file__).with_suffix('.js')
    evidence = {}

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_GET(self):
            path = urlsplit(self.path).path
            if path == '/':
                data, kind = html.encode(), 'text/html'
            elif path in assets:
                data = assets[path].read_bytes()
                kind = 'text/css' if path.endswith('.css') else 'text/javascript'
            else:
                return self.send_error(404)
            self.send_response(200)
            self.send_header('Content-Type', kind + '; charset=utf-8')
            self.send_header('Content-Length', str(len(data)))
            self.end_headers()
            self.wfile.write(data)

        def do_POST(self):
            if measurement and self.path == '/measure/' + measurement[0]:
                # 性能驱动只能请求下一个预先约定的工况，不从页面取得文件名或命令。
                if int(self.headers.get('Content-Length', 0)) or self.headers.get('Sec-Fetch-Site') != 'same-origin':
                    return self.send_error(403)
                try:
                    answer = measurement[1]()
                except Exception as exc:
                    answer = dict(error=str(exc))
                data = json.dumps(answer).encode('utf8')
                self.send_response(200)
                self.send_header('Content-Type', 'application/json')
                self.send_header('Content-Length', str(len(data)))
                self.end_headers()
                self.wfile.write(data)
                return
            if self.path not in ('/peer', '/result', '/diagram'):
                return self.send_error(404)
            body = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
            if self.path == '/diagram':
                if body['name'] not in ('circuit', 'control', 'demo', 'segment-selected', 'segment-open', 'scope-drawer', 'scope',
                                        'scope-zoom', 'scope-solo', 'scope-expanded', 'series-rewired'):
                    return self.send_error(400)
                if target := os.getenv('DDEA_DIAGRAM_DIR'):
                    folder = Path(target)
                    folder.mkdir(parents=True, exist_ok=True)
                    (folder / (body['name'] + '.png')).write_bytes(base64.b64decode(body['png'], validate=True))
                    print(body['info'], flush=True)
            else:
                evidence[self.path] = body
            self.send_response(204)
            self.end_headers()

    report = entry.parent / 'smoke.json'
    with ThreadingHTTPServer(('127.0.0.1', 0), Handler) as server:
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            args = [
                HOST, '--smoke', '--smoke-timeout-ms', '70000', '--smoke-report', report,
                '--dev-url', f'http://127.0.0.1:{server.server_port}/',
                *(['--mode', 'control'] if demo else ['--project', entry]),
            ]
            if measurement is None:
                proc = subprocess.run(args, timeout=80)
            else:
                with subprocess.Popen(args) as proc:
                    try:
                        proc.wait(timeout=80)
                    except subprocess.TimeoutExpired:
                        proc.kill()
                        proc.wait()
                        raise
                    evidence['/hostPeak'] = measurement[2](proc)
        finally:
            server.shutdown()
            thread.join()
    result = evidence.get('/result', {})
    if measurement and result:
        result['hostPeakWorkingSetBytes'] = evidence['/hostPeak']
    if proc.returncode or not result or 'error' in result:
        raise AssertionError((read(report), result.get('error'), result.get('stack')))
    return result, evidence.get('/peer')


class WebView2G2(unittest.TestCase):
    def test_scope_redock(self):
        with tempfile.TemporaryDirectory() as work:
            folder = Path(work) / 'example'
            shutil.copytree(CASE, folder, ignore=shutil.ignore_patterns('.ddea_runs'))
            result, _ = exercise(folder / 'buck_circuit_entry.ddec', editor='redock')
            self.assertEqual(result['cycles'], 6)

    def test_editor_draft(self):
        with tempfile.TemporaryDirectory() as work:
            folder = Path(work) / 'example'
            shutil.copytree(CASE, folder, ignore=shutil.ignore_patterns('.ddea_runs'))
            root = folder / 'buck_coupled.ddec'
            before = root.read_bytes()
            result, _ = exercise(root, editor='draft')
            self.assertTrue(result['restored'])
            self.assertEqual(before, root.read_bytes())

    def test_differential_voltage_replay(self):
        with tempfile.TemporaryDirectory() as work:
            base = Path(work)
            folder = base / 'example'
            shutil.copytree(CASE, folder, ignore=shutil.ignore_patterns('.ddea_runs'))
            root = folder / 'buck_coupled.ddec'
            attached, _ = exercise(root, meter=True, editor='differential')
            root = Path(attached['path'])
            measured, _ = exercise(root, meter=True, editor='differential')
            self.assertTrue(measured['reopened'])
            self.assertNotEqual(measured['readings'], measured['reference'])
            saved, frames = self.check_circuit(measured)
            self.assertIn(dict(p='sw', n='out'), saved['experiment']['observations']['pairs'])
            for frame in frames:
                values = frame['values']
                self.assertAlmostEqual(values['V["sw","out"]'], values['V["sw","0"]'] - values['V["out","0"]'])

    def test_voltage_probe(self):
        with tempfile.TemporaryDirectory() as work:
            folder = Path(work) / 'example'
            shutil.copytree(CASE, folder, ignore=shutil.ignore_patterns('.ddea_runs'))
            root = folder / 'buck_coupled.ddec'
            original = read(root)
            reference = Path(work) / 'reference'
            circuit_reference(root, reference)
            attached, _ = exercise(root, meter=True)
            self.assertEqual(read(root), original)
            root = Path(attached['path'])
            saved = read(root)
            self.assertEqual(saved['components'], original['components'])
            self.assertEqual(saved['connections'], original['connections'])
            instrument = saved['view']['instruments']
            self.assertEqual(sum(c['type'] == 'MeasurementProbe' for c in instrument['components']), 2)
            self.assertFalse(attached['reopened'])
            measured, _ = exercise(root, meter=True)
            self.assertTrue(measured['reopened'])
            self.assertEqual(measured['meter'], attached['meter'])
            self.assertEqual(measured['readings'], measured['reference'])
            self.assertTrue(all('V' in cell for cell in measured['readings']))
            frames = 0
            for before, after in zip(recorded_frames(reference), recorded_frames(Path(measured['outDir'])), strict=True):
                self.assertEqual(before['values'], after['values'], f'只读探针影响了第 {frames + 1} 帧')
                frames += 1
            self.assertGreater(frames, 0)

    def test_series_rewire(self):
        with tempfile.TemporaryDirectory() as work:
            folder = Path(work) / 'example'
            shutil.copytree(CASE, folder, ignore=shutil.ignore_patterns('.ddea_runs'))
            root = folder / 'buck_coupled.ddec'
            model = read(root)
            del model['experiment']['step']
            model['experiment'].update(fixedDuty=0.4, gateVoltage=15, endTime=0.001)
            q1 = next(c for c in model['components'] if c['id'] == 'Q1')
            q1.update(type='IGBT', thresholdVoltage=5)
            root.write_text(json.dumps(model), encoding='utf8')

            # 同一电路、初值和门极驱动，先用未串入电阻的原生仿真作对照。
            reference = Path(work) / 'reference'
            circuit_reference(root, reference)
            before = list(probes(reference))
            result, _ = exercise(root, series='create')
            root = Path(result['path'])
            saved = read(root)
            parts = {c['id']: c for c in saved['components']}
            vin, q1, resistor = parts['Vin'], parts['Q1'], parts[result['id']]
            self.assertEqual(q1['type'], 'IGBT')
            self.assertNotEqual(vin['p'], q1['p'])
            self.assertEqual(resistor, dict(id=result['id'], type='R', value=10, p=vin['p'], n=q1['p']))
            self.assertEqual(saved['experiment']['fixedDuty'], 0.4)

            after = list(probes(Path(result['outDir'])))
            self.assertEqual(len(after), 101)
            self.assertEqual([(s, t, d) for s, t, _, d in after], [(s, t, d) for s, t, _, d in before])
            self.assertTrue(all(d == 0.4 and 0 < v < vin['value'] for _, _, v, d in after))
            self.assertLess(after[1][2], before[1][2], '串入电阻后首个 PWM 周期的输出电压应降低')
            self.assertNotAlmostEqual(after[-1][2], before[-1][2], msg='串联电阻未改变仿真输出')
            if os.getenv('DDEA_DIAGRAM_DIR'):
                print(f'1 ms 输出电压：直连 {before[-1][2]:.6f} V，串入 10 Ω {after[-1][2]:.6f} V')
            reopened, _ = exercise(root, series='reopen')
            self.assertEqual(reopened['id'], result['id'])

    def test_electrical_branches(self):
        with tempfile.TemporaryDirectory() as work:
            folder = Path(work) / 'example'
            shutil.copytree(CASE, folder, ignore=shutil.ignore_patterns('.ddea_runs'))
            root = folder / 'buck_coupled.ddec'
            model = read(root)
            del model['experiment']['step']
            model['experiment']['fixedDuty'] = 0.4
            root.write_text(json.dumps(model), encoding='utf8')
            result, _ = exercise(root, branch=True)
            root = Path(result['path'])
            self.assertIn(dict(id=result['id'], type='R', value=10, p='out', n='0'), read(root)['components'])
            reopened, _ = exercise(root, branch=True)
            self.assertEqual(reopened['id'], result['id'])

    def test_resistance(self):
        with tempfile.TemporaryDirectory() as work:
            folder = Path(work) / 'example'
            shutil.copytree(CASE, folder, ignore=shutil.ignore_patterns('.ddea_runs'))
            root = folder / 'buck_coupled.ddec'
            model = read(root)
            del model['experiment']['step']
            root.write_text(json.dumps(model), encoding='utf8')
            result, _ = exercise(root, load=True)
            root = Path(result['path'])
            saved, frames = self.check_circuit(result)
            self.assertNotIn('step', saved['experiment'])
            self.assertEqual(saved['experiment']['signals'], [dict(id='Step_load', type='Step', stepTime=0.0004,
                                                                   initialValue=12, finalValue=9)])
            self.assertEqual(saved['components'][-1], dict(id='load', type='VariableResistor', p='out', n='0',
                                                           resistanceSource='Step_load'))
            for frame in frames:
                values = frame['values']
                expected = 12 if frame['time'] < 0.0004 - 1e-12 else 9
                self.assertAlmostEqual(values['V["out","0"]'], expected * values['I["load"]'], places=7)
            reopened, _ = exercise(root, load=True)
            self.assertEqual(reopened['saved'], '0.0004')

    def check_circuit(self, result):
        """核对工作台冻结、保存后的独立编译和重放确实使用同一个通用计划。"""
        entry = Path(result['path'])
        run = Path(result['outDir'])
        manifest = read(run / 'manifest.json')
        self.assertEqual(manifest['engine'], 'circuit-l1/1')
        self.assertTrue(manifest['simulated'])
        self.assertEqual(manifest['worker']['planDigest'], result['planDigest'])
        self.assertEqual(cli('compile', entry, '--target', 'L1', '--explain')['planDigest'], result['planDigest'])
        replay = cli('replay', run, '--out', entry.parent / ('replay-' + run.name))
        self.assertTrue(replay['match'] and replay['simulated'])
        return read(entry), list(recorded_frames(run))

    def check_drive(self, frames, duty, enabled=True):
        # 通用记录按实际事件时间核对每个门极脉冲，不假定固定的轨迹列数或每周期采样点数。
        self.assertEqual([f['values']['Y["duty"]'] for f in frames], [*duty, duty[-1]])
        self.assertEqual([f['values']['G["duty"]'] for f in frames], [int(enabled)] * len(duty) + [0])
        events = [event for frame in frames for event in frame['events']]
        self.assertNotIn('isr.write', [event['source'] for event in events])
        edges = [event for event in events if event['source'] == 'gate.duty']
        self.assertEqual(len(edges), len(duty) * 2 if enabled else 0)
        if enabled:
            for i, width in enumerate(duty):
                high, low = edges[2 * i:2 * i + 2]
                self.assertEqual([high['left'], high['right'], low['left'], low['right']], [0, 1, 1, 0])
                self.assertAlmostEqual(high['eventTime'], i / 100000, places=12)
                self.assertAlmostEqual(low['eventTime'], (i + width) / 100000, places=12)

    def test_fixed_duty(self):
        with tempfile.TemporaryDirectory() as work:
            folder = Path(work) / 'example'
            shutil.copytree(CASE, folder, ignore=shutil.ignore_patterns('.ddea_runs'))
            root = folder / 'buck_coupled.ddec'
            original = root.read_bytes()
            result, _ = exercise(root, drive=True)
            self.assertEqual(root.read_bytes(), original)
            saved, frames = self.check_circuit(result)
            self.assertEqual(saved['experiment']['fixedDuty'], 0.35)
            self.assertEqual(saved['connections'], read(root)['connections'])
            self.assertIn(result['pwm'], saved['view']['components'])
            self.check_drive(frames, [0.35] * 100)
            output = [f['values']['V["out","0"]'] for f in frames]
            self.assertGreater(abs(output[-1] - output[0]), 0.1)
            reopened, _ = exercise(Path(result['path']), drive=True)
            self.assertEqual(reopened['saved'], '0.35')
            self.assertAlmostEqual(reopened['position'], result['position'], places=6)

    def test_igbt(self):
        with tempfile.TemporaryDirectory() as work:
            folder = Path(work) / 'example'
            shutil.copytree(CASE, folder, ignore=shutil.ignore_patterns('.ddea_runs'))
            root = folder / 'buck_coupled.ddec'
            model = read(root)
            del model['experiment']['step']
            model['experiment']['fixedDuty'] = 0.4
            root.write_text(json.dumps(model), encoding='utf8')

            # 首次将旧开关改为 IGBT，第二次重开同一工程，只提高 PWM 电压。
            for voltage in (4, 12):
                result, _ = exercise(root, igbt_voltage=voltage)
                root = Path(result['path'])
                saved, frames = self.check_circuit(result)
                q1 = next(c for c in saved['components'] if c['id'] == 'Q1')
                self.assertEqual(q1['type'], 'IGBT')
                self.assertEqual(q1['thresholdVoltage'], 6)
                self.assertEqual(saved['experiment']['gateVoltage'], voltage)
                self.assertEqual(saved['experiment']['fixedDuty'], 0.4)
                self.assertEqual(saved['experiment']['endTime'], 0.001)
                self.check_drive(frames, [0.4] * 100, enabled=voltage > 6)

    def test_pwm_step(self):
        with tempfile.TemporaryDirectory() as work:
            folder = Path(work) / 'example'
            shutil.copytree(CASE, folder, ignore=shutil.ignore_patterns('.ddea_runs'))
            root = folder / 'buck_coupled.ddec'
            model = read(root)
            del model['experiment']['step']
            root.write_text(json.dumps(model), encoding='utf8')
            original = root.read_bytes()
            result, _ = exercise(root, pwm_step='create')
            self.assertEqual(root.read_bytes(), original)
            params = dict(id=result['id'], stepTime=0.0004, initialValue=0.2, finalValue=0.7)
            saved, frames = self.check_circuit(result)
            experiment = saved['experiment']
            self.assertEqual(experiment['dutySource'], dict(type='Step', **params))
            self.assertNotIn('fixedDuty', experiment)
            self.assertEqual(experiment['endTime'], 0.001)
            self.check_drive(frames, [0.2] * 40 + [0.7] * 60)
            reopened, _ = exercise(Path(result['path']), pwm_step='reopen')
            self.assertEqual(reopened['saved'], params)
            self.assertEqual(reopened['endTime'], 0.001)

    def test_component_drafts(self):
        with tempfile.TemporaryDirectory() as work:
            result, _ = exercise(Path(work) / 'demo', demo=True)
            self.assertEqual(result['control'], '0.023')
            self.assertEqual(result['circuit'], '30')
            ports = json.loads(result['drawing']['ports'])
            self.assertTrue(ports and all(p['instanceId'].startswith('Voltage_') for p in ports))

    def test_legacy_g1_record_replay(self):
        """仅为旧记录兼容性保留 G1 CLI、旧轨迹与回放断言。工作台新任务不走此入口。"""
        with tempfile.TemporaryDirectory() as work:
            run = Path(work) / 'g1'
            baseline = cli('run', CASE / 'buck_circuit_entry.ddec', '--out', run)
            frames = list(recorded_frames(run))
            self.assertEqual(len(frames), 2001)
            self.assertTrue((run / 'events.jsonl').stat().st_size)
            self.assertTrue(all(len(row) == 4 for frame in frames for row in frame['trace']))
            self.assertTrue(all({'vout', 'duty'} <= frame['values'].keys() for frame in frames))
            replay = cli('replay', run, '--out', Path(work) / 'replayed')
            self.assertTrue(replay['match'] and replay['simulated'])
            self.assertEqual(replay['digest'], baseline['digest'])

    def test_dual_entry_edit_tune_run_and_replay(self):
        """双入口只负责读入旧文件。工作台另存为通用电路，波形按通用通道验收。"""
        with tempfile.TemporaryDirectory() as work:
            base = Path(work)
            plan = None
            expected = None
            for mode, ext in [('circuit', 'ddec'), ('control', 'ddea')]:
                folder = base / mode
                # 每次从旧工程重新生成副本，隔离工作区里上一次另存的结果。
                shutil.copytree(CASE, folder, ignore=shutil.ignore_patterns(
                    '.ddea_runs', 'buck_coupled.circuit-l1.ddec'))
                entry = folder / f'buck_{mode}_entry.{ext}'
                root = folder / 'buck_coupled.ddec'
                ev, peer = exercise(entry, ui_dir=Path(os.getenv('DDEA_TOPOLOGY_UI', UI)))
                self.assertEqual(root.read_bytes(), (CASE / root.name).read_bytes())
                root = Path(ev['path'])
                self.assertEqual(ev['receipt']['surfaceMode'], mode)
                self.assertEqual(ev['receipt']['instanceCount'], 1)
                self.assertEqual(ev['receipt']['probeCount'], 2)
                self.assertEqual(execution_plan(ev['plan']), cli('validate', CASE / entry.name)['plan'])
                if mode == 'circuit':
                    plan = ev['plan']
                    saved_model = read(root)
                    instruments = saved_model['view']['instruments']
                    self.assertTrue({'MeasurementProbe', 'PWM', 'Scope', 'Constant'} <=
                                    {c['type'] for c in instruments['components']})
                    self.assertTrue({'in1', 'in2'} <= {w['to']['portId'] for w in instruments['connections']})
                    self.assertEqual(saved_model['experiment']['switchFrequency'], 50000)
                    self.assertEqual(saved_model['connections'], read(CASE / 'buck_coupled.ddec')['connections'])
                    self.assertEqual(saved_model['components'], read(CASE / 'buck_coupled.ddec')['components'])
                    for key in ('circuit', 'control'):
                        self.assertGreater(ev[key]['width'], 350)
                        self.assertGreater(ev[key]['height'], 240)
                        self.assertEqual(ev[key]['diagnostics'], '诊断 (0)')
                    for key, expected_count in {'driveCount': 1, 'refCount': 1,
                                                'sampleCount': 1, 'wireErrors': 0}.items():
                        self.assertEqual(ev['circuit'][key], str(expected_count))
                    self.assertEqual(Path(ev['peer']['targetPath']), folder / 'buck_pi.ddea')
                    self.assertEqual(peer['sourcePath'], ev['peer']['targetPath'])
                    self.assertEqual(peer['receipt']['projectId'], 'buck-pi')
                    self.assertEqual(peer['receipt']['surfaceMode'], 'control')
                else:
                    self.assertEqual(ev['plan'], plan)
                self.assertEqual((ev['pause']['S'], ev['pause']['D']), (50, 50))
                self.assertIn('已暂停 · S=50 · D=50', ev['pausedAfterEdit'])
                self.assertTrue(ev['selected'])
                self.assertEqual(read(root)['probes'][0]['name'], 'Measured voltage')
                self.assertEqual(entry.read_bytes(), (CASE / entry.name).read_bytes())
                self.assertEqual((folder / 'buck_pi.ddea').read_bytes(), (CASE / 'buck_pi.ddea').read_bytes())
                run = Path(ev['baseline']['outDir'])
                self.assertEqual(ev['pause']['runId'], ev['baseline']['runId'])
                self.assertEqual(read(run / 'manifest.json')['engine'], 'circuit-l1/1')
                if expected is None:
                    expected = list(probes(run))
                else:
                    self.assertEqual(list(probes(run)), expected)
                for phase, count in [('preview', 50), ('channels', 2001)]:
                    channels = dict(ev[phase]['signals'])
                    for key in ('V["out","0"]', 'Y["duty"]', 'G["duty"]'):
                        self.assertEqual(channels[key], count)
                replay = cli('replay', run, '--out', base / f'replay-{mode}')
                self.assertTrue(replay['match'] and replay['simulated'])
                self.assertEqual((replay['S'], replay['D']), (2001, 2001))

            self.assertEqual(ev['c3'], cli('tune', ROOT / 'tests/control/c3/buck.json'))
            design = base / 'pi.json'
            design.write_text(json.dumps(ev['analysis']['design']), encoding='utf8')
            self.assertEqual(ev['analysis'], cli('tune', design))
            rates = {rate['id']: rate['ticksPs'] for rate in ev['rates']}
            self.assertEqual(rates['pwm'], list(range(0, 1_000_000_000, 10_000_000)))
            self.assertEqual(rates['outer'], list(range(0, 1_000_000_000, 200_000_000)))
            pi = ev['pi']
            self.assertAlmostEqual(pi['kp'], 0.0199)
            self.assertEqual((pi['ki'], pi['bias']), (10, 0.5))
            self.assertTrue(ev['validated']['valid'], ev['validated']['diagnostics'])
            self.assertEqual(execution_plan(ev['validated']['normalizedPlan']), cli('validate', root)['plan'])
            self.assertEqual(read(root)['instances'][0]['overrides'], pi)
            tuned = Path(ev['tuned']['outDir'])
            self.assertEqual(read(tuned / 'manifest.json')['engine'], 'circuit-l1/1')
            self.assertEqual(read(tuned / 'snapshot/input.json')['model']['instances'][0]['overrides'], pi)
            changed = list(probes(tuned))
            self.assertEqual(len(changed), len(expected))
            for index in (2, 3):
                self.assertTrue(any(a[index] != b[index] for a, b in zip(expected, changed)))
            replay = cli('replay', tuned, '--out', base / 'replay-tuned')
            self.assertTrue(replay['match'] and replay['simulated'])
            self.assertEqual(read(tuned / 'manifest.json')['worker']['planDigest'],
                             cli('compile', root, '--target', 'L1', '--explain')['planDigest'])


if __name__ == '__main__':
    unittest.main()

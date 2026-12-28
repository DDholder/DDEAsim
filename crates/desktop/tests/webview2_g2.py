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
UI = HOST.parent / 'ui' if HOST.name.lower() == 'ddeasim.exe' else ROOT / 'ui/packages/workbench/dist'
WIRED = ROOT / 'tests/app/fixtures/wired'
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
        yield frame['s'], frame['time'], values['V["out","0"]'], values['Y["PWM1"]']


def circuit_reference(root, output):
    model = read(root)
    exp = model['experiment']
    exp['measurementPlan']['channels'] = ['V["out","0"]']
    exp['observations']['pairs'] = [dict(p='out', n='0')]
    wiring = exp['wiring']
    def wire(a, p, b, n):
        wiring['connections'].append({'id':'ref' + str(len(wiring['connections'])),
                                      'from':dict(instanceId=a, portId=p), 'to':dict(instanceId=b, portId=n)})
    wiring['components'].append(dict(id='Reference', type='Scope', inputCount=2))
    if not any(c['id'] == 'Vout' for c in wiring['components']):
        wiring['components'].append(dict(id='Vout', type='MeasurementProbe'))
        wire('C1','p','Vout','p')
        wire('C1','n','Vout','n')
        wire('PWM1','commandDuty','Reference','in2')
        exp['measurementPlan']['channels'].append('Y["PWM1"]')
    wire('Vout','out','Reference','in1')
    source = root.with_name('reference.ddec')
    source.write_text(json.dumps(model), encoding='utf8')
    cli('run', source, '--out', output)


def wired_buck(folder, *, duty=None, load='load', resistor=False):
    """从接线版闭环电路移除显示器，保留真实控制信号，供各用例在工作台接表。"""
    folder.mkdir()
    root = folder / 'buck.ddec'
    model = read(WIRED / 'closed_loop_buck.ddec')
    exp = model['experiment']
    wiring = exp['wiring']
    layout = model['view']['components']
    removed = {'Scope1', 'Scope2', 'VGE'}
    if not resistor:
        removed.update({'Load', 'LoadStep'})
    exp.update(samplePeriod=1e-5, endTime=0.002, measurementPlan=dict(version=1, analysis=False, channels=[]))
    exp['observations']['pairs'] = [dict(p='out', n='0')]
    for part in model['components']:
        if part['id'] == 'Load':
            part['id'] = load
            if not resistor:
                part.pop('signalControl')
                part.update(type='R', value=12)
    layout[load] = layout.pop('Load')
    layout['D1']['rotation'] = 270
    model['view']['terminalLinks'] = [
        {'id':'gate', 'from':dict(instanceId='PWM1', portId='out'), 'to':dict(instanceId='Q1', portId='drive')},
        {'id':'return', 'from':dict(instanceId='PWM1', portId='ref'), 'to':dict(instanceId='Q1', portId='n')},
    ]
    if not resistor:
        exp['controls'] = [c for c in exp['controls'] if c['id'] != 'LoadStep']
    if duty is not None:
        removed.update({'Ref', 'Error', 'PI1', 'Vout'})
        exp['controls'] = [dict(id='Duty', type='Constant', inputs=[], period=1e-5, phase=0,
                                value=duty, unit='1')]
        exp['drives'][0]['control'] = 'Duty'
        exp['observations']['pairs'] = []
        wiring['components'].append(dict(id='Duty', type='Constant', value=duty, unit='1'))
        layout['Duty'] = layout['PI1']
        wiring['connections'].append({'id': 'duty', 'from': dict(instanceId='Duty', portId='out'),
                                       'to': dict(instanceId='PWM1', portId='in')})
    for key in removed:
        layout.pop(key, None)
    wiring['components'] = [c for c in wiring['components'] if c['id'] not in removed]
    wiring['connections'] = [w for w in wiring['connections']
                             if all(w[k]['instanceId'] not in removed for k in ('from', 'to'))]
    for c in wiring['components']:
        if c['id'] == 'Load':
            c['id'] = load
    for w in wiring['connections']:
        if w['to']['instanceId'] == 'Load':
            w['to']['instanceId'] = load
    root.write_text(json.dumps(model), encoding='utf8')
    return root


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
    def test_output_ammeter(self):
        """PI 反馈电压表已经接线时，在电感与电容、可变负载之间串入电流表。"""
        with tempfile.TemporaryDirectory() as work:
            folder = Path(work) / 'example'
            load = 'VariableResistor_10'
            root = wired_buck(folder, load=load, resistor=True)
            model = read(root)
            # 反馈表笔接在负载上，电容仍通过节点名并联。
            for wire in model['experiment']['wiring']['connections']:
                if wire['to']['instanceId'] == 'Vout':
                    wire['from']['instanceId'] = load
            root.write_text(json.dumps(model), encoding='utf8')
            result, _ = exercise(root, editor='output-ammeter')
            saved = read(Path(result['path']))
            parts = {c['id']: c for c in saved['components']}
            meter = parts[result['meter']]
            self.assertEqual(meter['type'], 'Ammeter')
            self.assertNotEqual(meter['p'], meter['n'])
            self.assertEqual(meter['p'], parts['L1']['n'])
            self.assertEqual(meter['n'], parts['C1']['p'])
            self.assertEqual(meter['n'], parts[load]['p'])
            error = next(c for c in saved['experiment']['controls'] if c['id'] == 'Error')
            self.assertEqual(error['inputs'], ['Ref', 'V' + json.dumps([meter['n'], '0'], separators=(',', ':'))])
            wires = saved['experiment']['wiring']['connections']
            self.assertCountEqual([w['to']['portId'] for w in wires
                                   if w['to'].get('instanceId') == 'Vout'], ['p', 'n'])
            current = 'I' + json.dumps([meter['id']])
            voltage = 'V' + json.dumps([meter['n'], '0'], separators=(',', ':'))
            self.assertEqual(dict(result['channels']), {'V["in","0"]': 201, voltage: 201, current: 201})
            samples = [f['values'][current] for f in recorded_frames(Path(result['outDir']))]
            self.assertEqual(len(samples), 201)
            self.assertAlmostEqual(samples[0], parts['L1']['initialCurrent'])
            self.assertGreater(max(samples) - min(samples), 0.01)

    def test_two_scopes(self):
        """两台共用门极，第二台另接输出电压，暂停和恢复时各自保持时间范围。"""
        with tempfile.TemporaryDirectory() as work:
            folder = Path(work) / 'example'
            result, _ = exercise(wired_buck(folder), editor='two-scopes')
            self.assertEqual((result['start'], result['end']), (500, 2001))
            self.assertEqual(len(result['channels']), 2)
            self.assertEqual(dict(result['channels']), {'G["Q1"]': 2001, 'V["out","0"]': 2001})

    def test_scope_redock(self):
        with tempfile.TemporaryDirectory() as work:
            folder = Path(work) / 'example'
            result, _ = exercise(wired_buck(folder), editor='redock')
            self.assertEqual(result['cycles'], 6)

    def test_editor_draft(self):
        with tempfile.TemporaryDirectory() as work:
            folder = Path(work) / 'example'
            root = wired_buck(folder)
            before = root.read_bytes()
            result, _ = exercise(root, editor='draft')
            self.assertTrue(result['restored'])
            self.assertEqual(before, root.read_bytes())

    def test_differential_voltage_replay(self):
        with tempfile.TemporaryDirectory() as work:
            base = Path(work)
            folder = base / 'example'
            root = wired_buck(folder)
            attached, _ = exercise(root, meter=True, editor='differential')
            root = Path(attached['path'])
            measured, _ = exercise(root, meter=True, editor='differential')
            self.assertTrue(measured['reopened'])
            self.assertNotEqual(measured['readings'], measured['reference'])
            saved, frames = self.check_circuit(measured)
            self.assertIn(dict(p='sw', n='out'), saved['experiment']['observations']['pairs'])
            self.assertEqual(set(saved['experiment']['measurementPlan']['channels']),
                             {'V["sw","out"]', 'V["sw","0"]', 'V["out","0"]'})
            for frame in frames:
                values = frame['values']
                self.assertAlmostEqual(values['V["sw","out"]'], values['V["sw","0"]'] - values['V["out","0"]'])

    def test_voltage_probe(self):
        with tempfile.TemporaryDirectory() as work:
            folder = Path(work) / 'example'
            root = wired_buck(folder)
            original = read(root)
            reference = Path(work) / 'reference'
            circuit_reference(root, reference)
            working = folder / 'meter.ddec'
            shutil.copyfile(root, working)
            attached, _ = exercise(working, meter=True)
            self.assertEqual(read(root), original)
            root = Path(attached['path'])
            saved = read(root)
            self.assertEqual(saved['components'], original['components'])
            self.assertEqual(saved['connections'], original['connections'])
            instrument = saved['experiment']['wiring']
            self.assertEqual(sum(c['type'] == 'MeasurementProbe' for c in instrument['components']), 3)
            self.assertEqual(saved['experiment']['measurementPlan'],
                             dict(version=1, channels=['V["out","0"]'], analysis=False))
            self.assertFalse(attached['reopened'])
            measured, _ = exercise(root, meter=True)
            self.assertTrue(measured['reopened'])
            self.assertEqual(measured['meter'], attached['meter'])
            self.assertEqual(measured['readings'], measured['reference'])
            self.assertTrue(all('V' in cell for cell in measured['readings']))
            frames = 0
            _, measured_frames = self.check_circuit(measured)
            for before, after in zip(recorded_frames(reference), measured_frames, strict=True):
                self.assertEqual(after['values'], {'V["out","0"]': before['values']['V["out","0"]']},
                                 f'只读测量影响了第 {frames + 1} 帧')
                self.assertEqual(before['events'], after['events'])
                frames += 1
            self.assertGreater(frames, 0)

    def test_series_rewire(self):
        with tempfile.TemporaryDirectory() as work:
            folder = Path(work) / 'example'
            root = wired_buck(folder, duty=0.4)
            model = read(root)
            model['experiment']['endTime'] = 0.001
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
            self.assertEqual(next(c for c in saved['experiment']['controls'] if c['id'] == saved['experiment']['drives'][0]['control'])['value'], 0.4)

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
            root = wired_buck(folder, duty=0.4)
            model = read(root)
            model['view']['components']['load']['rotation'] = 90
            root.write_text(json.dumps(model), encoding='utf8')
            result, _ = exercise(root, branch=True)
            root = Path(result['path'])
            self.assertIn(dict(id=result['id'], type='R', value=10, p='out', n='0'), read(root)['components'])
            reopened, _ = exercise(root, branch=True)
            self.assertEqual(reopened['id'], result['id'])

    def test_resistance(self):
        with tempfile.TemporaryDirectory() as work:
            folder = Path(work) / 'example'
            root = wired_buck(folder, resistor=True)
            result, _ = exercise(root, load=True)
            root = Path(result['path'])
            saved, frames = self.check_circuit(result)
            self.assertNotIn('step', saved['experiment'])
            source = next(c['source'] for c in saved['experiment']['controls'] if c['id'] == 'LoadStep')
            self.assertEqual(source, dict(id='LoadStep', type='Step', stepTime=0.0004,
                                          initialValue=12, finalValue=9))
            ammeter = next(c for c in saved['components'] if c['type'] == 'Ammeter')
            self.assertEqual(ammeter['n'], '0')
            self.assertNotEqual(ammeter['p'], '0')
            load = next(c for c in saved['components'] if c['id'] == 'load')
            self.assertEqual(load, dict(id='load', type='VariableResistor', p='out', n=ammeter['p'],
                                        signalControl='LoadStep'))
            current = 'I' + json.dumps([ammeter['id']])
            for frame in frames:
                values = frame['values']
                expected = 12 if frame['time'] < 0.0004 - 1e-12 else 9
                self.assertAlmostEqual(values['V["out","0"]'], expected * values[current], places=7)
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
        self.assertEqual([f['values']['Y["PWM1"]'] for f in frames], [*duty, duty[-1]])
        self.assertEqual([f['values']['G["Q1"]'] for f in frames], [int(enabled)] * len(duty) + [0])
        events = [event for frame in frames for event in frame['events']]
        self.assertNotIn('isr.write', [event['source'] for event in events])
        gate = [event for event in events if event['source'] == 'gate.Q1']
        edges = [event for event in events if event['source'] == 'gate.PWM1']
        self.assertEqual(len(gate), len(duty) * 2 if enabled else 0)
        self.assertEqual(len(edges), len(duty) * 2)
        if enabled:
            for key in ('left', 'right', 'eventTime'):
                self.assertEqual([e[key] for e in edges], [e[key] for e in gate])
        if edges:
            for i, width in enumerate(duty):
                high, low = edges[2 * i:2 * i + 2]
                self.assertEqual([high['left'], high['right'], low['left'], low['right']], [0, 1, 1, 0])
                self.assertAlmostEqual(high['eventTime'], i / 100000, places=12)
                self.assertAlmostEqual(low['eventTime'], (i + width) / 100000, places=12)

    def test_fixed_duty(self):
        with tempfile.TemporaryDirectory() as work:
            folder = Path(work) / 'example'
            root = wired_buck(folder)
            original = root.read_bytes()
            editable = folder / 'edit.ddec'
            shutil.copyfile(root, editable)
            result, _ = exercise(editable, drive=True)
            self.assertEqual(root.read_bytes(), original)
            saved, frames = self.check_circuit(result)
            self.assertEqual(next(c for c in saved['experiment']['controls'] if c['id'] == saved['experiment']['drives'][0]['control'])['value'], 0.35)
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
            root = wired_buck(folder, duty=0.4)

            # 首次将旧开关改为 IGBT，第二次重开同一工程，只提高 PWM 电压。
            for voltage in (4, 12):
                result, _ = exercise(root, igbt_voltage=voltage)
                root = Path(result['path'])
                saved, frames = self.check_circuit(result)
                q1 = next(c for c in saved['components'] if c['id'] == 'Q1')
                self.assertEqual(q1['type'], 'IGBT')
                self.assertEqual(q1['thresholdVoltage'], 6)
                self.assertEqual(next(c for c in saved['components'] if c['id'] == 'PWM1')['value'], voltage)
                self.assertEqual(next(c for c in saved['experiment']['controls'] if c['id'] == saved['experiment']['drives'][0]['control'])['value'], 0.4)
                self.assertEqual(saved['experiment']['endTime'], 0.001)
                self.check_drive(frames, [0.4] * 100, enabled=voltage > 6)

    def test_pwm_step(self):
        with tempfile.TemporaryDirectory() as work:
            folder = Path(work) / 'example'
            root = wired_buck(folder)
            original = root.read_bytes()
            editable = folder / 'edit.ddec'
            shutil.copyfile(root, editable)
            result, _ = exercise(editable, pwm_step='create')
            self.assertEqual(root.read_bytes(), original)
            params = dict(id=result['id'], stepTime=0.0004, initialValue=0.2, finalValue=0.7)
            saved, frames = self.check_circuit(result)
            experiment = saved['experiment']
            self.assertEqual(next(c for c in experiment['controls'] if c['id'] == experiment['drives'][0]['control'])['source'], dict(type='Step', **params))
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
        """旧工程明确拒绝，等效接线版工作负载生成完整轨迹并独立重放。"""
        with tempfile.TemporaryDirectory() as work:
            base = Path(work)
            run = base / 'g1'
            for name in ('buck_control_entry.ddea', 'buck_circuit_entry.ddec'):
                proc = subprocess.run([CLI, 'run', CASE / name, '--out', run], capture_output=True, timeout=45)
                self.assertNotEqual(proc.returncode, 0)
                self.assertEqual(json.loads(proc.stdout or proc.stderr)['diagnostics'][0]['code'], 'circuit.wiring_version')
                self.assertFalse(run.exists())
            model = read(WIRED / 'closed_loop_buck.ddec')
            model['experiment'].update(endTime=0.02, samplePeriod=1e-5)
            path = base / 'buck.ddec'
            path.write_text(json.dumps(model), encoding='utf8')
            baseline = cli('run', path, '--out', run)
            frames = list(recorded_frames(run))
            self.assertEqual(len(frames), 2001)
            self.assertTrue((run / 'events.jsonl').stat().st_size)
            self.assertTrue(all({'V["out","0"]', 'Y["PWM1"]', 'V["g","sw"]', 'G["Q1"]'} <= frame['values'].keys()
                                for frame in frames))
            replay = cli('replay', run, '--out', base / 'replayed')
            self.assertTrue(replay['match'] and replay['simulated'])
            self.assertEqual(replay['digest'], baseline['digest'])

    def test_dual_entry_edit_tune_run_and_replay(self):
        """两种入口对同一接线图编译及运行，界面直接整定 PI 元件。"""
        with tempfile.TemporaryDirectory() as work:
            base = Path(work)
            expected = None
            for mode, ext in [('circuit', 'ddec'), ('control', 'ddea')]:
                folder = base / mode
                root = wired_buck(folder)
                model = read(root)
                model['experiment']['endTime'] = 0.02
                root.write_text(json.dumps(model), encoding='utf8')
                entry = folder / f'buck_{mode}_entry.{ext}'
                alias = read(CASE / entry.name)
                alias['experimentRoot'].update(relativePath=root.name, targetProjectId=model['projectId'])
                entry.write_text(json.dumps(alias), encoding='utf8')
                original = entry.read_bytes()
                direct = cli('compile', root, '--target', 'L1', '--explain')
                redirect = cli('compile', entry, '--target', 'L1', '--explain')
                self.assertEqual(direct['planDigest'], redirect['planDigest'])
                ev, _ = exercise(root, editor=mode)
                self.assertEqual(Path(ev['path']), root)
                self.assertEqual(ev['receipt']['surfaceMode'], 'circuit')
                self.assertEqual(ev['receipt']['instanceCount'], 0)
                validated = cli('validate', root)
                self.assertTrue(validated['ok'])
                self.assertEqual(validated['projectId'], model['projectId'])
                self.assertEqual(execution_plan(ev['plan']), {'instances': [dict(slot=0, path='', source='',
                    effective=dict(fidelity='L1', parameters={}), ports=[], probes=[])], 'connections': []})
                self.assertGreater(ev['circuit']['width'], 350)
                self.assertGreater(ev['circuit']['height'], 240)
                self.assertEqual(ev['circuit']['diagnostics'], '诊断 (0)')
                self.assertEqual(ev['circuit']['wireErrors'], '0')
                self.assertEqual(entry.read_bytes(), original)
                if mode == 'circuit':
                    saved_model = read(root)
                    instruments = saved_model['experiment']['wiring']
                    self.assertTrue({'MeasurementProbe', 'PWM', 'Scope', 'Constant'} <=
                                    {c['type'] for c in instruments['components']})
                    self.assertTrue({'in1', 'in2'} <= {w['to']['portId'] for w in instruments['connections']})
                    self.assertEqual(saved_model['experiment']['drives'][0]['frequency'], 50000)
                    self.assertEqual(saved_model['connections'], model['connections'])
                    self.assertEqual(saved_model['components'], model['components'])
                self.assertEqual((ev['pause']['S'], ev['pause']['D']), (50, 50))
                self.assertIn('已暂停 · S=50 · D=50', ev['pausedAfterEdit'])
                self.assertEqual(ev['frozenInputs'], 4)
                saved_scope = next(c for c in read(root)['experiment']['wiring']['components']
                                   if c['id'] == ev['editedScope'])
                self.assertEqual(saved_scope['inputCount'], 2 if mode == 'circuit' else 5)
                self.assertEqual(set(read(root)['experiment']['measurementPlan']['channels']),
                                 {'V["out","0"]', 'Y' + json.dumps([next(c['id'] for c in instruments['components']
                                                                       if c['id'].startswith('Constant_'))])} if mode == 'circuit' else
                                 {'V["out","0"]', 'Y["PWM1"]', 'G["Q1"]'})
                run = Path(ev['baseline']['outDir'])
                self.assertEqual(ev['pause']['runId'], ev['baseline']['runId'])
                self.assertEqual(read(run / 'manifest.json')['engine'], 'circuit-l1/1')
                if expected is None:
                    expected = list(probes(run))
                else:
                    self.assertEqual(list(probes(run)), expected)
                for phase, count in [('preview', 50), ('channels', 2001)]:
                    channels = dict(ev[phase]['signals'])
                    self.assertEqual(len(channels), 3)
                    for key in ('V["out","0"]', 'Y["PWM1"]', 'G["Q1"]'):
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
            tuned = Path(ev['tuned']['outDir'])
            self.assertEqual(read(tuned / 'manifest.json')['engine'], 'circuit-l1/1')
            for model in (read(root), read(tuned / 'snapshot/input.json')['model']):
                controller = next(c for c in model['experiment']['controls'] if c['id'] == 'PI1')
                self.assertEqual({key:controller[key] for key in ('kp','ki','bias')}, pi)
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

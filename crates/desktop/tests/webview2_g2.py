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
UI = ROOT / 'ui/packages/workbench/dist'
CASE = ROOT / 'tests/app/fixtures/a3/v06_buck_coupled'


def read(path):
    return json.loads(path.read_bytes())


def cli(*args):
    proc = subprocess.run([HOST.with_name('ddea.exe'), *args], capture_output=True, timeout=45)
    if proc.returncode:
        raise AssertionError((proc.returncode, proc.stdout, proc.stderr))
    return json.loads(proc.stdout)


def probes(record):
    blocks = (record / 'waves').glob('*.json')
    for block in sorted((p for p in blocks if p.stem.isdigit()), key=lambda p: int(p.stem)):
        for frame in read(block)['frames']:
            yield frame['s'], frame['time'], frame['values']['vout'], frame['values']['duty']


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


def exercise(entry, *, demo=False, drive=False):
    # Restrict the loopback origin to the bundle and test driver only.
    assets = {'/assets/' + p.name: p for p in (UI / 'assets').iterdir() if p.is_file()}
    html = (UI / 'index.html').read_text(encoding='utf8').replace(
        '<head>', f'<head><script src="/driver.js" data-drive="{int(drive)}"></script>')
    assets['/driver.js'] = Path(__file__).with_suffix('.js')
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
            if self.path not in ('/peer', '/result', '/diagram'):
                return self.send_error(404)
            body = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
            if self.path == '/diagram':
                if body['name'] not in ('circuit', 'control', 'demo', 'scope-drawer', 'scope',
                                        'scope-zoom', 'scope-solo', 'scope-expanded'):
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
            proc = subprocess.run([
                HOST, '--smoke', '--smoke-timeout-ms', '70000', '--smoke-report', report,
                '--dev-url', f'http://127.0.0.1:{server.server_port}/',
                *(['--mode', 'control'] if demo else ['--project', entry]),
            ], timeout=80)
        finally:
            server.shutdown()
            thread.join()
    result = evidence.get('/result', {})
    if proc.returncode or not result or 'error' in result:
        raise AssertionError((read(report), result.get('error'), result.get('stack')))
    return result, evidence.get('/peer')


class WebView2G2(unittest.TestCase):
    def test_fixed_duty(self):
        with tempfile.TemporaryDirectory() as work:
            base = Path(work)
            folder = base / 'example'
            shutil.copytree(CASE, folder, ignore=shutil.ignore_patterns('.ddea_runs'))
            root = folder / 'buck_coupled.ddec'
            result, _ = exercise(root, drive=True)
            saved = read(root)
            self.assertEqual(saved['experiment']['fixedDuty'], 0.35)
            self.assertEqual(saved['view']['components']['BuckPWM']['x'], 300)
            self.assertEqual(saved['connections'], read(CASE / root.name)['connections'])
            run = Path(result['outDir'])
            worker = read(run / 'manifest.json')['worker']
            self.assertEqual(worker['fixedDuty'], 0.35)
            self.assertNotIn('pi', worker)
            frames = [frame for block in (run / 'waves').glob('*.json') if block.stem.isdigit()
                      for frame in read(block)['frames']]
            frames.sort(key=lambda frame: frame['s'])
            self.assertTrue(all(f['values']['duty'] == 0.35 and f['values']['calls'] == 0 for f in frames))
            trace = [row for frame in frames for row in frame['trace']]
            self.assertEqual([row[3] for row in trace[:100]], [1] * 35 + [0] * 65)
            self.assertGreater(abs(trace[-1][1] - trace[0][1]), 0.1)
            self.assertTrue(cli('replay', run, '--out', base / 'replay')['match'])
            reopened, _ = exercise(root, drive=True)
            self.assertEqual(reopened['saved'], '0.35')

    def test_component_drafts(self):
        with tempfile.TemporaryDirectory() as work:
            result, _ = exercise(Path(work) / 'demo', demo=True)
            self.assertEqual(result['control'], '0.023')
            self.assertEqual(result['circuit'], '30')
            self.assertEqual(result['drawing']['netCount'], '4')
            self.assertEqual(result['drawing']['wireErrors'], '0')

    def test_dual_entry_edit_tune_run_and_replay(self):
        with tempfile.TemporaryDirectory() as work:
            base = Path(work)
            reference = base / 'cli'
            baseline = cli('run', CASE / 'buck_circuit_entry.ddec', '--out', reference)
            expected = list(probes(reference))
            self.assertEqual(len(expected), 2001)
            plan = None
            self.assertTrue((reference / 'events.jsonl').stat().st_size)
            for mode, ext in [('circuit', 'ddec'), ('control', 'ddea')]:
                folder = base / mode
                shutil.copytree(CASE, folder, ignore=shutil.ignore_patterns('.ddea_runs'))
                entry = folder / f'buck_{mode}_entry.{ext}'
                root = folder / 'buck_coupled.ddec'
                ev, peer = exercise(entry)
                self.assertEqual(ev['receipt']['surfaceMode'], mode)
                self.assertEqual(ev['receipt']['instanceCount'], 1)
                self.assertEqual(ev['receipt']['probeCount'], 2)
                self.assertEqual(execution_plan(ev['plan']), cli('validate', CASE / entry.name)['plan'])
                if mode == 'circuit':
                    plan = ev['plan']
                    saved_model = read(root)
                    instruments = saved_model['view']['instruments']
                    self.assertEqual([c['type'] for c in instruments['components']], ['Scope', 'Constant'])
                    self.assertEqual([w['to']['portId'] for w in instruments['connections']], ['in1', 'in2'])
                    self.assertEqual(saved_model['experiment']['switchFrequency'], 50000)
                    self.assertEqual(saved_model['connections'], read(CASE / root.name)['connections'])
                    self.assertEqual(saved_model['components'], read(CASE / root.name)['components'])
                    for key in ('circuit', 'control'):
                        self.assertGreater(ev[key]['width'], 350)
                        self.assertGreater(ev[key]['height'], 240)
                        self.assertEqual(ev[key]['diagnostics'], '诊断 (0)')
                    for key, expected_count in {'netCount': 4, 'junctionCount': 4, 'driveCount': 1,
                                                'sampleCount': 1, 'wireErrors': 0}.items():
                        self.assertEqual(ev['circuit'][key], str(expected_count))
                    self.assertEqual(Path(ev['peer']['targetPath']), folder / 'buck_pi.ddea')
                    self.assertEqual(peer['sourcePath'], ev['peer']['targetPath'])
                    self.assertEqual(peer['receipt']['projectId'], 'buck-pi')
                    self.assertEqual(peer['receipt']['surfaceMode'], 'control')
                else:
                    self.assertEqual(ev['plan'], plan)
                self.assertEqual((ev['pause']['S'], ev['pause']['D']), (50, 50))
                self.assertIn('已暂停 · S=50 · D=50', ev['pausedAfterSave'])
                self.assertTrue(ev['selected'])
                self.assertEqual(Path(ev['saved']['sourcePath']), root)
                self.assertEqual(read(root)['probes'][0]['name'], 'Measured voltage')
                self.assertEqual(entry.read_bytes(), (CASE / entry.name).read_bytes())
                self.assertEqual((folder / 'buck_pi.ddea').read_bytes(), (CASE / 'buck_pi.ddea').read_bytes())
                run = Path(ev['baseline']['outDir'])
                self.assertEqual(ev['pause']['runId'], ev['baseline']['runId'])
                self.assertEqual(read(run / 'snapshot/input.json')['digest'], baseline['digest'])
                self.assertEqual((run / 'events.jsonl').read_bytes(), (reference / 'events.jsonl').read_bytes())
                self.assertEqual(list(probes(run)), expected)
                for phase, count in [('preview', 50), ('channels', 2001)]:
                    channels = dict(ev[phase]['signals'])
                    for key in ('p_vout', 'ctrl_pi/p_duty'):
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
            self.assertEqual(read(tuned / 'manifest.json')['worker']['pi'], pi)
            self.assertEqual(read(tuned / 'snapshot/input.json')['model']['instances'][0]['overrides'], pi)
            changed = list(probes(tuned))
            self.assertEqual(len(changed), len(expected))
            for index in (2, 3):
                self.assertTrue(any(a[index] != b[index] for a, b in zip(expected, changed)))
            replay = cli('replay', tuned, '--out', base / 'replay-tuned')
            self.assertTrue(replay['match'] and replay['simulated'])
            self.assertEqual(replay['pi'], pi)
            self.assertEqual(replay['digest'], cli('validate', root)['digest'])


if __name__ == '__main__':
    unittest.main()

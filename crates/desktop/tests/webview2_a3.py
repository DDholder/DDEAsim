"""Run after pnpm -r build and cargo build --release --workspace on Windows.

    python -B crates/desktop/tests/webview2_a3.py -v

Exercises real desktop_host.exe + WebView2 + ddea_worker.exe end-to-end for Stage A3:
1. --project in circuit (.ddec) and control (.ddea) modes with the compiled React UI.
2. V06 dual-entry equivalence (buck_circuit_entry.ddec vs buck_control_entry.ddea).
3. --peer-unavailable CLI flag and editor.openPeer graceful fallback.
4. Host-pinned TrustGate read-only block vs trust.grant vs view-edit preservation vs model-edit revocation.
5. Full run -> breakpoint pause (S frozen & live paused prefix via CreateSharedBuffer without manifest.json)
   -> save-during-run -> resume -> completed lifecycle.
"""
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import threading
import unittest

ROOT = Path(__file__).resolve().parents[3]
HOST = Path(os.getenv('DDEA_DESKTOP_HOST', ROOT / 'target/release/desktop_host.exe'))
UI = ROOT / 'ui/packages/workbench/dist'
A3_FIXTURES = ROOT / 'tests/app/fixtures/a3'
WIRED = ROOT / 'tests/app/fixtures/wired'


def prepare_buck(folder):
    folder.mkdir()
    for item in ('buck_pi.ddea', 'buck_circuit_entry.ddec', 'buck_control_entry.ddea'):
        shutil.copy2(A3_FIXTURES / 'v06_buck_coupled' / item, folder / item)
    doc = json.loads((WIRED / 'closed_loop_buck.ddec').read_bytes())
    doc['projectId'] = 'buck-coupled'
    doc['experiment']['samplePeriod'] = 5e-7
    (folder / 'buck_coupled.ddec').write_text(json.dumps(doc), encoding='utf-8')


E2E_HTML = r"""<!doctype html>
<html>
<head><meta charset="utf-8"><title>A3 WebView2 E2E</title></head>
<body>
<script>
(function () {
  const wv = window.chrome && window.chrome.webview;
  if (!wv) return;

  const log = [];
  const waiters = [];
  const sharedBuffers = [];
  let seq = 1;

  function send(type, payload) {
    wv.postMessage({
      protocolVersion: '1.0',
      id: 'e2e-' + (seq++),
      type,
      payload,
    });
  }

  function decodeEnvMagic(buf) {
    const bytes = new Uint8Array(buf, 0, Math.min(8, buf.byteLength));
    return String.fromCharCode(...bytes);
  }

  wv.addEventListener('sharedbufferreceived', (ev) => {
    const buf = ev.getBuffer();
    const magic = decodeEnvMagic(buf);
    const entry = {
      magic,
      byteLength: buf.byteLength,
      meta: ev.additionalData || null,
    };
    sharedBuffers.push(entry);
    try {
      if (wv.releaseBuffer) wv.releaseBuffer(buf);
    } catch (_) {}
    checkWaiters();
  });

  wv.addEventListener('message', (ev) => {
    const msg = ev.data;
    log.push(msg);
    checkWaiters();
  });

  function checkWaiters() {
    for (let i = waiters.length - 1; i >= 0; i--) {
      const w = waiters[i];
      if (w.predicate()) {
        waiters.splice(i, 1);
        w.resolve();
      }
    }
  }

  function waitFor(predicate, timeoutMs, label) {
    if (predicate()) return Promise.resolve();
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        const idx = waiters.findIndex((x) => x.resolve === done);
        if (idx >= 0) waiters.splice(idx, 1);
        reject(new Error('等待超时 ' + label + '，收到 ' + log.map((m) => m.type + (m.payload?.diagnostics?.[0]?.message ?? '')).join(',')));
      }, timeoutMs);
      function done() {
        clearTimeout(timer);
        resolve();
      }
      waiters.push({ predicate, resolve: done });
    });
  }

  async function nextMessage(type, startIdx, predicate, timeoutMs = 15000) {
    let found = null;
    await waitFor(() => {
      for (let i = startIdx; i < log.length; i++) {
        const m = log[i];
        if (m.type === type && (!predicate || predicate(m.payload, m))) {
          found = { index: i, msg: m };
          return true;
        }
      }
      return false;
    }, timeoutMs, type);
    return found;
  }

  async function runScenario() {
    const cfg = await (await fetch('/config.json')).json();
    const evidence = {};

    // 1. Initial project.loaded (buck_circuit_entry.ddec)
    const initLoaded = await nextMessage('project.loaded', 0);
    const initTrust = await nextMessage('trust.status', 0);
    evidence.circuitPlan = initLoaded.msg.payload.normalizedPlan;
    evidence.circuitTrust = initLoaded.msg.payload.trustGranted;
    evidence.initTrustGranted = initTrust.msg.payload.trustGranted;

    // 2. Open buck_control_entry.ddea -> V06 dual-entry InstancePlan equivalence
    let cursor = log.length;
    send('project.openPath', { path: cfg.controlEntry });
    const ctrlLoaded = await nextMessage('project.loaded', cursor);
    evidence.controlPlan = ctrlLoaded.msg.payload.normalizedPlan;
    evidence.controlTrust = ctrlLoaded.msg.payload.trustGranted;
    evidence.controlRedirected = ctrlLoaded.msg.payload.tree && ctrlLoaded.msg.payload.tree.redirectedFromEntry;

    // 3. Verify --peer-unavailable graceful fallback via editor.openPeer
    cursor = log.length;
    send('editor.openPeer', { targetPath: 'buck_pi.ddea', targetKind: 'control' });
    const peerResp = await nextMessage('editor.peerUnavailable', cursor);
    evidence.peerUnavailable = peerResp.msg.payload;

    // 4. TrustGate host-pinned read-only block vs grant vs view-edit vs model-edit revocation
    cursor = log.length;
    send('project.openPath', { path: cfg.nativeProject });
    const natLoaded = await nextMessage('project.loaded', cursor);
    const natDoc = natLoaded.msg.payload.document;

    cursor = log.length;
    send('job.run', {
      frozenDocument: natDoc,
      frozenRevision: 1,
      sourcePath: cfg.nativeProject,
    });
    const deniedJob = await nextMessage('job.status', cursor, (p) => p.status === 'failed');
    evidence.nativeDeniedJob = deniedJob.msg.payload;

    cursor = log.length;
    send('trust.grant', { scope: 'native' });
    const grantedTrust = await nextMessage('trust.status', cursor, (p) => p.trustGranted === true);
    evidence.nativeGranted = grantedTrust.msg.payload;

    // View-only save preserves trust
    cursor = log.length;
    const viewOnlyDoc = JSON.parse(JSON.stringify(natDoc));
    viewOnlyDoc.view = { pan: [10, 20], zoom: 1.5 };
    send('project.save', { path: cfg.nativeProject, document: viewOnlyDoc, viewOnly: true });
    const savedView = await nextMessage('project.saved', cursor);
    evidence.nativeViewSaved = savedView.msg.payload;

    // Validate with model change invalidates trust
    cursor = log.length;
    const modelEditedDoc = JSON.parse(JSON.stringify(viewOnlyDoc));
    modelEditedDoc.experiment.workload.samples[0] = 24;
    send('project.validateTree', { path: cfg.nativeProject, document: modelEditedDoc });
    const invalidatedTrust = await nextMessage('trust.status', cursor, (p) => p.trustGranted === false);
    evidence.nativeInvalidated = invalidatedTrust.msg.payload;

    // 5. V06 run -> breakpoint pause -> live paused prefix -> save-during-run -> resume -> completed
    cursor = log.length;
    send('project.openPath', { path: cfg.controlEntry });
    const v06Loaded = await nextMessage('project.loaded', cursor);
    const v06Doc = v06Loaded.msg.payload.document;
    const v06RootPath = v06Loaded.msg.payload.tree.rootPath;

    cursor = log.length;
    const sbStart = sharedBuffers.length;
    const request = { frozenDocument: cfg.coupledDoc, frozenRevision: 1, sourcePath: v06RootPath };
    send('circuit.compile.v1', { ...request, requestId: 'a3-preflight' });
    const compiled = (await nextMessage('circuit.compiled.v1', cursor)).msg.payload;
    if (!compiled.ok) throw new Error(JSON.stringify(compiled.diagnostics));
    evidence.planDigest = compiled.planDigest;
    send('job.run', {
      ...request,
      circuitPlanDigest: compiled.planDigest,
      breakpoints: [50],
    });

    const pausedJob = await nextMessage('job.status', cursor, (p) => p.status === 'paused', 20000);
    const pausedRunLoaded = await nextMessage('run.loaded', cursor, (p) => p.isComplete === false, 20000);
    await waitFor(() => sharedBuffers.length > sbStart, 20000, 'paused sharedbufferreceived');
    const pausedShared = sharedBuffers[sharedBuffers.length - 1];

    evidence.pausedJob = pausedJob.msg.payload;
    evidence.pausedRunLoaded = pausedRunLoaded.msg.payload;
    evidence.pausedSharedBuffer = pausedShared;

    // Confirm S remains frozen while paused (300ms dwell)
    const countBeforeDwell = log.length;
    await new Promise((r) => setTimeout(r, 300));
    const advancesWhilePaused = log
      .slice(countBeforeDwell)
      .filter((m) => m.type === 'job.status' && m.payload.S > pausedJob.msg.payload.S);
    evidence.advancesWhilePaused = advancesWhilePaused.length;

    // Ask Python backend to inspect disk state while paused (no manifest.json yet)
    const pauseDiskCheck = await (
      await fetch('/check_paused', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ outDir: pausedJob.msg.payload.outDir }),
      })
    ).json();
    evidence.pauseDiskCheck = pauseDiskCheck;

    // Save-during-run to root file with modified load resistor (must NOT unfreeze active run)
    cursor = log.length;
    const editedV06 = JSON.parse(JSON.stringify(cfg.coupledDoc));
    editedV06.components.find(c => c.id === 'Vin').value = 36;
    editedV06.view = { pan: [50, 60], zoom: 2.0 };
    send('project.save', { path: v06RootPath, document: editedV06, viewOnly: false });
    const savedDuringRun = await nextMessage('project.saved', cursor);
    evidence.savedDuringRun = savedDuringRun.msg.payload;

    // Resume to completion
    cursor = log.length;
    const sbResumeStart = sharedBuffers.length;
    send('job.resume', { runId: pausedJob.msg.payload.runId });
    const completedJob = await nextMessage('job.status', cursor, (p) => p.status === 'completed', 25000);
    const completedRunLoaded = await nextMessage('run.loaded', cursor, (p) => p.isComplete === true, 25000);
    await waitFor(() => sharedBuffers.length > sbResumeStart, 25000, 'completed sharedbufferreceived');

    evidence.completedJob = completedJob.msg.payload;
    evidence.completedRunLoaded = completedRunLoaded.msg.payload;
    evidence.completedSharedBuffer = sharedBuffers[sharedBuffers.length - 1];

    // 6. tuning.analyze camelCase IPC regression (buckAverage + pid + tustin prewarpRadS)
    cursor = log.length;
    const omegaGrid = [];
    for (let i = 0; i < 120; i++) {
      omegaGrid.push(Math.pow(10, 1 + (4.5 * i) / 119));
    }
    send('tuning.analyze', {
      request: {
        plant: {
          kind: 'buckAverage',
          vin: 24.0,
          l: 100e-6,
          c: 220e-6,
          rLoad: 12.0,
          switchingHz: 100000.0,
          duty: 0.5,
        },
        controller: {
          kind: 'pid',
          kp: 0.01,
          ki: 10.0,
          kd: 1e-6,
          filterRadS: 20000.0,
        },
        ts: 1e-5,
        method: {
          kind: 'tustin',
          prewarpRadS: 1000.0,
        },
        omegaRadS: omegaGrid,
      },
    });
    const tuningResp = await nextMessage('tuning.result', cursor);
    evidence.tuningResult = tuningResp.msg.payload;

    await fetch('/result', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ ok: true, evidence }),
    });

    send('a3.rendered', {
      mode: 'circuit',
      projectId: 'buck-coupled',
      surfaceMode: 'circuit',
      panels: ['e2e'],
      instanceCount: 1,
      probeCount: 2,
      trustGranted: false,
    });
  }

  // Trigger ui.ready once DOM/listener setup is complete
  send('ui.ready', { mode: 'circuit' });

  runScenario().catch(async (err) => {
    try {
      await fetch('/result', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ ok: false, error: String(err && err.stack || err) }),
      });
    } catch (_) {}
    send('a3.rendered', {
      mode: 'circuit',
      projectId: 'e2e-error',
      surfaceMode: 'circuit',
      panels: ['error'],
      instanceCount: 0,
      probeCount: 0,
      trustGranted: false,
    });
  });
})();
</script>
</body>
</html>
"""


class WebView2A3(unittest.TestCase):
    def setUp(self):
        self.buck = Path(self.enterContext(tempfile.TemporaryDirectory())) / 'buck'
        prepare_buck(self.buck)

    def smoke(self, *args, code=0, timeout=40):
        with tempfile.TemporaryDirectory() as temp:
            output = Path(temp) / 'a3_report.json'
            process = subprocess.run(
                [HOST, '--smoke', '--ui-dir', UI, '--smoke-report', output, *args],
                timeout=timeout,
            )
            report = json.loads(output.read_text(encoding='utf-8'))
            self.assertEqual(process.returncode, code, report)
            self.assertEqual(report['exitCode'], code, report)
            self.assertEqual(report['ok'], code == 0, report)
            self.assertFalse(Path(report['userDataDir']).exists(), report)
            return report

    def test_project_circuit_mode_renders_a3_workbench(self):
        report = self.smoke(
            '--project',
            self.buck / 'buck_coupled.ddec',
        )
        self.assertEqual(report['stage'], 'a3.rendered')
        self.assertTrue(report['a3Rendered'])
        self.assertEqual(report['mode'], 'circuit')
        self.assertEqual(report['surfaceMode'], 'circuit')
        self.assertEqual(report['projectId'], 'buck-coupled')
        self.assertEqual(report['instanceCount'], 0)
        self.assertEqual(report['probeCount'], 0)
        self.assertFalse(report['trustGranted'])

    def test_project_control_mode_renders_a3_workbench(self):
        report = self.smoke(
            '--project',
            A3_FIXTURES / 'pi_samples_composite/pi_samples_root.ddea',
        )
        self.assertEqual(report['stage'], 'a3.rendered')
        self.assertTrue(report['a3Rendered'])
        self.assertEqual(report['mode'], 'control')
        self.assertEqual(report['surfaceMode'], 'control')
        self.assertEqual(report['projectId'], 'pi-samples-root')
        self.assertEqual(report['instanceCount'], 1)
        self.assertEqual(report['probeCount'], 0)
        self.assertFalse(report['trustGranted'])

    def test_v06_dual_entry_smoke_reports_equivalent_project(self):
        circ = self.smoke(
            '--project',
            self.buck / 'buck_circuit_entry.ddec',
        )
        ctrl = self.smoke(
            '--project',
            self.buck / 'buck_control_entry.ddea',
        )
        self.assertTrue(circ['a3Rendered'] and ctrl['a3Rendered'])
        self.assertEqual(circ['mode'], 'circuit')
        self.assertEqual(circ['surfaceMode'], 'circuit')
        self.assertEqual(circ['projectId'], 'buck-circuit-entry')
        self.assertEqual(ctrl['mode'], 'control')
        self.assertEqual(ctrl['surfaceMode'], 'control')
        self.assertEqual(ctrl['projectId'], 'buck-control-entry')
        self.assertEqual(circ['probeCount'], 0)
        self.assertEqual(ctrl['probeCount'], 0)
        self.assertFalse(circ['trustGranted'])
        self.assertFalse(ctrl['trustGranted'])

    def test_peer_unavailable_flag_recorded_in_smoke_report(self):
        report = self.smoke(
            '--project',
            self.buck / 'buck_coupled.ddec',
            '--peer-unavailable',
        )
        self.assertTrue(report['a3Rendered'])
        self.assertTrue(report.get('peerUnavailable'))
        self.assertEqual(report['projectId'], 'buck-coupled')

    def test_missing_project_exits_with_project_error(self):
        with tempfile.TemporaryDirectory() as temp:
            missing = Path(temp) / 'does_not_exist.ddec'
            report = self.smoke('--project', missing, code=2)
        self.assertEqual(report['stage'], 'project_error')
        self.assertFalse(report['a3Rendered'])
        self.assertTrue(report['diagnostics'])

    def test_e2e_v06_equivalence_trust_gate_pause_save_resume_and_peer(self):
        with tempfile.TemporaryDirectory() as work_str:
            work = Path(work_str)
            v06_dir = work / 'v06_buck_coupled'
            prepare_buck(v06_dir)

            native_dir = work / 'native_proj'
            native_dir.mkdir()
            native_path = native_dir / 'native.ddea'
            native_doc = json.loads((A3_FIXTURES / 'cblock_sample/cblock_project.ddea').read_bytes())
            native_doc['experiment']['workload']['mode'] = 'native'
            native_path.write_text(json.dumps(native_doc), encoding='utf-8')

            circuit_entry = v06_dir / 'buck_circuit_entry.ddec'
            control_entry = v06_dir / 'buck_control_entry.ddea'
            report_path = work / 'e2e_smoke_report.json'

            state = {'result': None, 'pause_check': None}

            class Handler(BaseHTTPRequestHandler):
                def log_message(self, format, *args):
                    pass

                def do_GET(self):
                    if self.path.startswith('/config.json'):
                        coupled_doc = json.loads((v06_dir / 'buck_coupled.ddec').read_text(encoding='utf-8'))
                        body = json.dumps({
                            'controlEntry': str(control_entry),
                            'nativeProject': str(native_path),
                            'coupledDoc': coupled_doc,
                        }).encode('utf-8')
                        self.send_response(200)
                        self.send_header('Content-Type', 'application/json')
                        self.send_header('Content-Length', str(len(body)))
                        self.end_headers()
                        self.wfile.write(body)
                        return

                    body = E2E_HTML.encode('utf-8')
                    self.send_response(200)
                    self.send_header('Content-Type', 'text/html; charset=utf-8')
                    self.send_header('Content-Length', str(len(body)))
                    self.end_headers()
                    self.wfile.write(body)

                def do_POST(self):
                    length = int(self.headers.get('Content-Length', '0'))
                    raw = self.rfile.read(length)
                    payload = json.loads(raw.decode('utf-8'))
                    if self.path == '/check_paused':
                        out_dir = Path(payload['outDir'])
                        has_manifest = (out_dir / 'manifest.json').exists()
                        has_waves = (out_dir / 'waves').is_dir()
                        state['pause_check'] = {
                            'hasManifest': has_manifest,
                            'hasWaves': has_waves,
                        }
                        resp = json.dumps(state['pause_check']).encode('utf-8')
                        self.send_response(200)
                        self.send_header('Content-Type', 'application/json')
                        self.send_header('Content-Length', str(len(resp)))
                        self.end_headers()
                        self.wfile.write(resp)
                        return

                    if self.path == '/result':
                        state['result'] = payload
                        self.send_response(204)
                        self.end_headers()
                        return

                    self.send_response(404)
                    self.end_headers()

            server = ThreadingHTTPServer(('127.0.0.1', 0), Handler)
            port = server.server_address[1]
            thread = threading.Thread(target=server.serve_forever, daemon=True)
            thread.start()
            try:
                proc = subprocess.run(
                    [
                        HOST,
                        '--smoke',
                        '--smoke-timeout-ms',
                        '45000',
                        '--dev-url',
                        f'http://127.0.0.1:{port}/',
                        '--project',
                        circuit_entry,
                        '--peer-unavailable',
                        '--smoke-report',
                        report_path,
                    ],
                    timeout=60,
                )
            finally:
                server.shutdown()
                server.server_close()

            report = json.loads(report_path.read_text(encoding='utf-8'))
            self.assertEqual(proc.returncode, 0, report)
            self.assertTrue(report['ok'], report)
            self.assertFalse(Path(report['userDataDir']).exists(), report)

            res = state['result']
            self.assertIsNotNone(res, 'E2E WebView2 script did not post result')
            self.assertTrue(res.get('ok'), res)
            ev = res['evidence']

            # 1 & 2. V06 dual-entry InstancePlan equivalence + initial read-only untrusted state
            self.assertFalse(ev['circuitTrust'])
            self.assertFalse(ev['controlTrust'])
            self.assertFalse(ev['initTrustGranted'])
            self.assertTrue(ev['controlRedirected'])
            self.assertEqual(ev['circuitPlan'], ev['controlPlan'])

            # 3. --peer-unavailable graceful fallback
            peer = ev['peerUnavailable']
            self.assertEqual(peer['targetKind'], 'control')
            self.assertIn('--peer-unavailable', peer['reason'])
            self.assertEqual(peer['targetSummary'], 'buck_pi.ddea')
            self.assertEqual(Path(peer['targetPath']).name, 'buck_pi.ddea')

            # 4. TrustGate host-pinned read-only block vs grant vs view-edit vs model-edit revocation
            self.assertEqual(ev['nativeDeniedJob']['status'], 'failed')
            self.assertEqual(ev['nativeDeniedJob']['diagnostics'][0]['code'], 'trust.denied')
            self.assertFalse((native_dir / '.ddea_runs').exists())
            self.assertTrue(ev['nativeGranted']['trustGranted'])
            self.assertTrue(ev['nativeGranted']['pinnedDigest'])
            self.assertTrue(ev['nativeViewSaved']['viewOnly'])
            self.assertFalse(ev['nativeInvalidated']['trustGranted'])

            # 5. Breakpoint pause -> frozen S=50 & live paused prefix via CreateSharedBuffer without manifest.json
            paused_job = ev['pausedJob']
            self.assertEqual(paused_job['status'], 'paused')
            self.assertEqual(paused_job['S'], 50)
            self.assertEqual(paused_job['D'], 50)
            self.assertEqual(paused_job['pausedAtCommit'], 50)
            self.assertFalse(paused_job['isComplete'])
            self.assertEqual(ev['advancesWhilePaused'], 0)

            self.assertFalse(ev['pauseDiskCheck']['hasManifest'])
            self.assertTrue(ev['pauseDiskCheck']['hasWaves'])

            paused_rl = ev['pausedRunLoaded']
            self.assertFalse(paused_rl['isComplete'])
            self.assertEqual(paused_rl['verifiedPrefixD'], 50)
            self.assertEqual(paused_rl['lastCommitS'], 50)
            self.assertEqual(paused_rl['envelopeMode'], 'shared_buffer')

            paused_sb = ev['pausedSharedBuffer']
            self.assertEqual(paused_sb['magic'], 'DDEAENV1')
            self.assertGreater(paused_sb['byteLength'], 0)
            self.assertEqual(paused_sb['meta']['verifiedPrefixD'], 50)

            # Save-during-run persists editor revision 2 without unfreezing snapshot/input.json
            self.assertEqual(ev['savedDuringRun']['savedRevision'], 2)
            out_dir = Path(paused_job['outDir'])
            frozen_snap = json.loads((out_dir / 'snapshot/input.json').read_text(encoding='utf-8'))
            self.assertEqual(next(c for c in frozen_snap['model']['components'] if c['id'] == 'Vin')['value'], 24)
            saved_disk = json.loads((v06_dir / 'buck_coupled.ddec').read_text(encoding='utf-8'))
            self.assertEqual(next(c for c in saved_disk['components'] if c['id'] == 'Vin')['value'], 36)

            # Resume -> completed with manifest.json
            comp = ev['completedJob']
            self.assertEqual(comp['status'], 'completed')
            self.assertTrue(comp['isComplete'])
            self.assertEqual(comp['S'], 2001)
            self.assertEqual(comp['D'], 2001)
            self.assertTrue((out_dir / 'manifest.json').is_file())
            self.assertEqual(json.loads((out_dir / 'manifest.json').read_bytes())['worker']['planDigest'], ev['planDigest'])
            self.assertTrue(ev['completedRunLoaded']['isComplete'])
            self.assertEqual(ev['completedRunLoaded']['verifiedPrefixD'], 2001)
            self.assertEqual(ev['completedSharedBuffer']['magic'], 'DDEAENV1')

            # 6. tuning.analyze camelCase IPC regression (buckAverage + pid + tustin prewarpRadS)
            tr = ev['tuningResult']
            self.assertTrue(tr.get('ok'), tr)
            self.assertEqual(tr.get('diagnostics'), [])
            op = tr.get('buckOperatingPoint')
            self.assertIsNotNone(op)
            self.assertTrue(op['ccm'])
            self.assertAlmostEqual(op['voltageV'], 12.0, places=9)
            self.assertIsNotNone(tr.get('continuous'))
            self.assertIsNotNone(tr.get('discrete'))
            self.assertGreater(len(tr['continuous']['points']), 0)
            self.assertGreater(len(tr['discrete']['points']), 0)
            self.assertIsNotNone(tr['margins'].get('continuous'))
            self.assertIsNotNone(tr['margins'].get('discrete'))
            self.assertIsNotNone(tr['margins']['continuous'].get('phaseMarginDeg'))
            self.assertIsNotNone(tr['margins']['discrete'].get('phaseMarginDeg'))


if __name__ == '__main__':
    unittest.main()

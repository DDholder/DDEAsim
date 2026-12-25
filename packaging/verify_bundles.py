#!/usr/bin/env python3
"""Standalone verification suite for independent DDEACircuit & DDEAControl
Windows x64 bundles.

Run from repository root:
    python -B packaging/verify_bundles.py -v
"""

from __future__ import annotations

from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import subprocess
import tempfile
import threading
import unittest
from urllib.parse import urlsplit
import xml.etree.ElementTree as ET
import zipfile

ROOT = Path(__file__).resolve().parent.parent
PACKAGES_DIR = ROOT / 'target/packages'
BUILD_SCRIPT = ROOT / 'packaging/build_bundles.ps1'

REQUIRED_BINARIES = (
    'desktop_host.exe',
    'ddea.exe',
    'ddea_worker.exe',
    'ddea_diff.exe',
    'ddea_llc.exe',
    'ddea_cblock_runner.exe',
    'ddea_g1_firmware.dll',
)

REQUIRED_FIXTURES = (
    'b0_buck_reference.json',
    'v01_rc_analytical.json',
    'v01_rl_analytical.json',
    'a3/v06_buck_coupled/buck_coupled.ddec',
    'a3/cblock_sample/cblock_project.ddea',
    'a4/v09_model_diff/buck_l2_valid.ddec',
    'a4/v10_pfc_batch/pfc_batch_suite.json',
    'a4/v11_sweep/l0_analytical.json',
)


CIRCUIT_WEBVIEW2_DRIVER = r"""
(() => {
  const wv = window.chrome.webview;
  const post = wv.postMessage.bind(wv);
  const replies = [];
  let rendered = null;
  let uncaught = null;

  wv.postMessage = (msg) => {
    if (msg && msg.type === 'a3.rendered') rendered = msg;
    else if (!msg || msg.type !== 'scope.rendered') post(msg);
  };
  wv.addEventListener('message', ({ data }) => {
    if (data) replies.push(data);
  });
  window.addEventListener('error', (e) => {
    uncaught = e.message || String(e);
  });

  let seq = 1;
  const sendIpc = (type, payload) =>
    post({ protocolVersion: '1.0', id: 'pkg-v-' + (seq++), type, payload });

  const until = async (get, label, timeoutMs = 20000) => {
    const deadline = performance.now() + timeoutMs;
    while (true) {
      if (uncaught) throw new Error(`${label}: ${uncaught}`);
      const val = get();
      if (val) return val;
      if (performance.now() > deadline) {
        throw new Error(`Timeout waiting for ${label}; seen=${replies.map((m) => m.type).join(',')}`);
      }
      await new Promise((r) => setTimeout(r, 25));
    }
  };

  const reply = (type, start = 0, accept = () => true) =>
    until(() => replies.slice(start).find((m) => m.type === type && accept(m.payload))?.payload, type);

  async function main() {
    const loaded = await reply('project.loaded');
    await until(() => rendered?.payload, 'React render');

    const cur = replies.length;
    sendIpc('editor.openPeer', { targetPath: 'buck_pi.ddea', targetKind: 'control' });
    const peerResp = await reply('editor.peerUnavailable', cur);

    await fetch('/result', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        ok: true,
        evidence: {
          projectId: loaded.document?.projectId,
          surfaceMode: rendered.payload.surfaceMode,
          peerResp,
        },
      }),
    });
  }

  main()
    .catch((err) =>
      fetch('/result', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ ok: false, error: String((err && err.stack) || err) }),
      }),
    )
    .finally(() => {
      if (rendered) post(rendered);
    });
})();
"""


CONTROL_WEBVIEW2_DRIVER = r"""
(() => {
  const wv = window.chrome.webview;
  const post = wv.postMessage.bind(wv);
  const replies = [];
  let rendered = null;
  let uncaught = null;

  wv.postMessage = (msg) => {
    if (msg && msg.type === 'a3.rendered') rendered = msg;
    else if (!msg || msg.type !== 'scope.rendered') post(msg);
  };
  wv.addEventListener('message', ({ data }) => {
    if (data) replies.push(data);
  });
  window.addEventListener('error', (e) => {
    uncaught = e.message || String(e);
  });

  let seq = 1;
  const sendIpc = (type, payload) =>
    post({ protocolVersion: '1.0', id: 'pkg-ctrl-' + (seq++), type, payload });

  const until = async (get, label, timeoutMs = 25000) => {
    const deadline = performance.now() + timeoutMs;
    while (true) {
      if (uncaught) throw new Error(`${label}: ${uncaught}`);
      const val = get();
      if (val) return val;
      if (performance.now() > deadline) {
        throw new Error(`Timeout waiting for ${label}; seen=${replies.map((m) => m.type).join(',')}`);
      }
      await new Promise((r) => setTimeout(r, 25));
    }
  };

  const reply = (type, start = 0, accept = () => true) =>
    until(() => replies.slice(start).find((m) => m.type === type && accept(m.payload))?.payload, type);

  async function main() {
    const cfg = await (await fetch('/config.json')).json();
    const loaded = await reply('project.loaded');
    await until(() => rendered?.payload, 'React render');

    // Verify peer editor refusal in standalone DDEAControl bundle
    let cur = replies.length;
    sendIpc('editor.openPeer', { targetPath: 'buck_coupled.ddec', targetKind: 'circuit' });
    const peerResp = await reply('editor.peerUnavailable', cur);

    // Grant trust and compile + execute C-Block via bundled ddea_cblock_runner.exe
    cur = replies.length;
    sendIpc('trust.grant', { scope: 'native' });
    const trustResp = await reply('trust.status', cur, (p) => p.trustGranted === true);

    cur = replies.length;
    sendIpc('cblock.debugRun', {
      sourcePath: loaded.sourcePath,
      document: loaded.document,
      componentId: 'CB1',
      config: cfg.cblockConfig,
      samples: [1.0, 2.0, 3.0],
      pauseForDebugger: false,
      frozenRevision: 1,
    });
    const buildRes = await reply('cblock.buildResult', cur, (p) => p.ok === true && typeof p.workerPid === 'number');
    const jobRes = await reply('job.status', cur, (p) => p.status === 'completed');

    await fetch('/result', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        ok: true,
        evidence: {
          projectId: loaded.document?.projectId,
          surfaceMode: rendered.payload.surfaceMode,
          peerResp,
          trustResp,
          buildRes,
          jobRes,
        },
      }),
    });
  }

  main()
    .catch((err) =>
      fetch('/result', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ ok: false, error: String((err && err.stack) || err) }),
      }),
    )
    .finally(() => {
      if (rendered) post(rendered);
    });
})();
"""


def ensure_bundles_built():
    circuit_zip = PACKAGES_DIR / 'DDEACircuit-win-x64.zip'
    control_zip = PACKAGES_DIR / 'DDEAControl-win-x64.zip'
    circuit_dir = PACKAGES_DIR / 'DDEACircuit-win-x64'
    control_dir = PACKAGES_DIR / 'DDEAControl-win-x64'
    if (
        os.getenv('DDEA_REBUILD_BUNDLES') == '1'
        or not circuit_zip.is_file()
        or not control_zip.is_file()
        or not circuit_dir.is_dir()
        or not control_dir.is_dir()
    ):
        proc = subprocess.run(
            [
                'powershell',
                '-NoProfile',
                '-ExecutionPolicy',
                'Bypass',
                '-File',
                str(BUILD_SCRIPT),
                '-SkipBuild',
            ],
            cwd=ROOT,
            capture_output=True,
            text=True,
            timeout=240,
        )
        if proc.returncode != 0:
            raise AssertionError(
                f'build_bundles.ps1 failed ({proc.returncode}):\n{proc.stdout}\n{proc.stderr}'
            )


def extract_single_bundle(zip_path: Path, dest_dir: Path, expected_folder: str) -> Path:
    with zipfile.ZipFile(zip_path, 'r') as zf:
        zf.extractall(dest_dir)
    bundle_dir = dest_dir / expected_folder
    if not bundle_dir.is_dir():
        raise AssertionError(f'Extracted bundle directory missing: {bundle_dir}')
    return bundle_dir


def run_webview2_from_bundle(
    bundle_dir: Path,
    project_path: Path,
    driver_js: str,
    config_payload: dict | None = None,
    timeout_ms: int = 45000,
) -> tuple[dict, dict]:
    ui_dir = bundle_dir / 'ui'
    assets = {'/assets/' + p.name: p for p in (ui_dir / 'assets').iterdir() if p.is_file()}
    html = (ui_dir / 'index.html').read_text(encoding='utf-8').replace(
        '<head>',
        '<head><script src="/driver.js"></script>',
    )
    result_box: dict = {}

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_GET(self):
            path = urlsplit(self.path).path
            if path == '/':
                data, ctype = html.encode('utf-8'), 'text/html'
            elif path == '/driver.js':
                data, ctype = driver_js.encode('utf-8'), 'text/javascript'
            elif path == '/config.json':
                data, ctype = json.dumps(config_payload or {}).encode('utf-8'), 'application/json'
            elif path in assets:
                data = assets[path].read_bytes()
                ctype = 'text/css' if path.endswith('.css') else 'text/javascript'
            else:
                return self.send_error(404)
            self.send_response(200)
            self.send_header('Content-Type', f'{ctype}; charset=utf-8')
            self.send_header('Content-Length', str(len(data)))
            self.end_headers()
            self.wfile.write(data)

        def do_POST(self):
            if self.path != '/result':
                return self.send_error(404)
            length = int(self.headers.get('Content-Length', '0'))
            result_box['result'] = json.loads(self.rfile.read(length).decode('utf-8'))
            self.send_response(204)
            self.end_headers()

    report_path = bundle_dir.parent / 'webview2_bundle_report.json'
    with ThreadingHTTPServer(('127.0.0.1', 0), Handler) as server:
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            proc = subprocess.run(
                [
                    str(bundle_dir / 'desktop_host.exe'),
                    '--smoke',
                    '--smoke-timeout-ms',
                    str(timeout_ms),
                    '--smoke-report',
                    str(report_path),
                    '--dev-url',
                    f'http://127.0.0.1:{server.server_port}/',
                    '--project',
                    str(project_path),
                ],
                cwd=bundle_dir,
                timeout=(timeout_ms / 1000.0) + 20.0,
            )
        finally:
            server.shutdown()
            thread.join()

    report = json.loads(report_path.read_text(encoding='utf-8'))
    res = result_box.get('result')
    if proc.returncode != 0 or not report.get('ok') or not res or not res.get('ok'):
        raise AssertionError((proc.returncode, report, res))
    if Path(report['userDataDir']).exists():
        raise AssertionError(f"Smoke userDataDir left behind: {report['userDataDir']}")
    return report, res['evidence']


class VerifyStandaloneBundles(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        ensure_bundles_built()

    def assert_common_bundle_layout(self, bundle_dir: Path, expected_mode: str, cmd_name: str):
        for rel in REQUIRED_BINARIES:
            self.assertTrue((bundle_dir / rel).is_file(), f'Missing binary: {rel}')
        self.assertTrue((bundle_dir / cmd_name).is_file(), f'Missing launcher: {cmd_name}')
        self.assertTrue((bundle_dir / 'ui/index.html').is_file(), 'Missing ui/index.html')
        self.assertTrue((bundle_dir / 'ui/assets').is_dir(), 'Missing ui/assets')
        for fix_rel in REQUIRED_FIXTURES:
            self.assertTrue((bundle_dir / 'fixtures' / fix_rel).is_file(), f'Missing fixture: {fix_rel}')

        # Toolchain config
        tc_path = bundle_dir / 'toolchain/toolchain.json'
        self.assertTrue(tc_path.is_file(), 'Missing toolchain/toolchain.json')
        tc = json.loads(tc_path.read_text(encoding='utf-8'))
        self.assertEqual(tc.get('schemaVersion'), '1.0')
        self.assertIn('detectedToolchain', tc)
        self.assertEqual(tc.get('profiles', {}).get('debug'), ['-O0', '-g'])
        self.assertEqual(tc.get('profiles', {}).get('release'), ['-O2'])

        # Single-editor bundle.json
        bundle_json_path = bundle_dir / 'bundle.json'
        self.assertTrue(bundle_json_path.is_file(), 'Missing bundle.json')
        bmeta = json.loads(bundle_json_path.read_text(encoding='utf-8'))
        self.assertEqual(bmeta.get('mode'), expected_mode)
        self.assertIs(bmeta.get('standalone'), True)
        self.assertIs(bmeta.get('peerUnavailable'), True)

        # Third-party license inventory (zero UNKNOWN)
        md_path = bundle_dir / 'THIRD_PARTY_LICENSES.md'
        lic_path = bundle_dir / 'licenses.json'
        self.assertTrue(md_path.is_file() and md_path.stat().st_size > 200)
        self.assertTrue(lic_path.is_file())
        lic = json.loads(lic_path.read_text(encoding='utf-8'))
        self.assertGreater(lic['summary']['rustCount'], 0)
        self.assertGreater(lic['summary']['npmCount'], 0)
        self.assertGreater(lic['summary']['runtimeCount'], 0)
        unknowns = [
            (sec, item.get('name'), item.get('license'))
            for sec in ('rust', 'npm', 'runtime')
            for item in lic.get(sec, [])
            if 'UNKNOWN' in str(item.get('license', '')).upper()
        ]
        self.assertEqual(unknowns, [], f'Found UNKNOWN licenses: {unknowns}')

    def test_ddeacircuit_standalone_bundle_in_clean_temp_dir(self):
        zip_path = PACKAGES_DIR / 'DDEACircuit-win-x64.zip'
        self.assertTrue(zip_path.is_file())

        with tempfile.TemporaryDirectory() as clean_tmp:
            tmp = Path(clean_tmp)
            bundle_dir = extract_single_bundle(zip_path, tmp, 'DDEACircuit-win-x64')
            self.assert_common_bundle_layout(bundle_dir, 'circuit', 'DDEACircuit.cmd')

            # 1. Direct desktop_host.exe launch with NO --mode or --peer-unavailable CLI flags
            direct_report = tmp / 'direct_circuit_report.json'
            proc = subprocess.run(
                [
                    str(bundle_dir / 'desktop_host.exe'),
                    '--smoke',
                    '--smoke-report',
                    str(direct_report),
                ],
                cwd=bundle_dir,
                timeout=45,
            )
            rep = json.loads(direct_report.read_text(encoding='utf-8'))
            self.assertEqual(proc.returncode, 0, rep)
            self.assertTrue(rep['ok'], rep)
            self.assertEqual(rep['mode'], 'circuit')
            self.assertIs(rep.get('peerUnavailable'), True)
            self.assertFalse(Path(rep['userDataDir']).exists())

            # 2. DDEACircuit.cmd --smoke
            cmd_report = tmp / 'cmd_circuit_report.json'
            cmd_proc = subprocess.run(
                [
                    'cmd.exe',
                    '/c',
                    str(bundle_dir / 'DDEACircuit.cmd'),
                    '--smoke',
                    '--smoke-report',
                    str(cmd_report),
                ],
                cwd=bundle_dir,
                timeout=45,
            )
            cmd_rep = json.loads(cmd_report.read_text(encoding='utf-8'))
            self.assertEqual(cmd_proc.returncode, 0, cmd_rep)
            self.assertTrue(cmd_rep['ok'], cmd_rep)
            self.assertEqual(cmd_rep['mode'], 'circuit')
            self.assertIs(cmd_rep.get('peerUnavailable'), True)

            # 3. Standalone CLI ddea.exe (validate + run + CBlock trust.denied)
            val_proc = subprocess.run(
                [
                    str(bundle_dir / 'ddea.exe'),
                    'validate',
                    str(bundle_dir / 'fixtures/a3/v06_buck_coupled/buck_coupled.ddec'),
                ],
                cwd=bundle_dir,
                capture_output=True,
                text=True,
                timeout=30,
            )
            self.assertEqual(val_proc.returncode, 0, val_proc.stderr)
            self.assertTrue(json.loads(val_proc.stdout)['ok'])

            cli_out = tmp / 'cli_run_out'
            run_proc = subprocess.run(
                [
                    str(bundle_dir / 'ddea.exe'),
                    'run',
                    str(bundle_dir / 'fixtures/a3/v06_buck_coupled/buck_coupled.ddec'),
                    '--out',
                    str(cli_out),
                ],
                cwd=bundle_dir,
                capture_output=True,
                text=True,
                timeout=45,
            )
            self.assertEqual(run_proc.returncode, 0, run_proc.stderr)
            run_json = json.loads(run_proc.stdout)
            self.assertTrue(run_json['ok'])
            self.assertEqual(run_json['D'], 2001)

            cb_out = tmp / 'cb_denied_out'
            cb_proc = subprocess.run(
                [
                    str(bundle_dir / 'ddea.exe'),
                    'run',
                    str(bundle_dir / 'fixtures/a3/cblock_sample/cblock_project.ddea'),
                    '--out',
                    str(cb_out),
                ],
                cwd=bundle_dir,
                capture_output=True,
                text=True,
                timeout=30,
            )
            self.assertNotEqual(cb_proc.returncode, 0)
            cb_json = json.loads(cb_proc.stdout)
            self.assertEqual(cb_json['diagnostics'][0]['code'], 'trust.denied')

            # 4. Real WebView2 check: editor.openPeer refused cleanly without spawning peer
            wv_rep, ev = run_webview2_from_bundle(
                bundle_dir,
                bundle_dir / 'fixtures/a3/v06_buck_coupled/buck_coupled.ddec',
                CIRCUIT_WEBVIEW2_DRIVER,
            )
            self.assertIs(wv_rep.get('peerUnavailable'), True)
            self.assertEqual(ev['surfaceMode'], 'circuit')
            self.assertEqual(ev['peerResp']['targetKind'], 'control')
            self.assertIn('--peer-unavailable', ev['peerResp']['reason'])

    def test_ddeacontrol_standalone_bundle_in_clean_temp_dir(self):
        zip_path = PACKAGES_DIR / 'DDEAControl-win-x64.zip'
        self.assertTrue(zip_path.is_file())

        with tempfile.TemporaryDirectory() as clean_tmp:
            tmp = Path(clean_tmp)
            bundle_dir = extract_single_bundle(zip_path, tmp, 'DDEAControl-win-x64')
            self.assert_common_bundle_layout(bundle_dir, 'control', 'DDEAControl.cmd')

            # 1. Direct desktop_host.exe launch with NO --mode or --peer-unavailable CLI flags
            direct_report = tmp / 'direct_control_report.json'
            proc = subprocess.run(
                [
                    str(bundle_dir / 'desktop_host.exe'),
                    '--smoke',
                    '--smoke-report',
                    str(direct_report),
                ],
                cwd=bundle_dir,
                timeout=45,
            )
            rep = json.loads(direct_report.read_text(encoding='utf-8'))
            self.assertEqual(proc.returncode, 0, rep)
            self.assertTrue(rep['ok'], rep)
            self.assertEqual(rep['mode'], 'control')
            self.assertIs(rep.get('peerUnavailable'), True)
            self.assertFalse(Path(rep['userDataDir']).exists())

            # 2. DDEAControl.cmd --smoke
            cmd_report = tmp / 'cmd_control_report.json'
            cmd_proc = subprocess.run(
                [
                    'cmd.exe',
                    '/c',
                    str(bundle_dir / 'DDEAControl.cmd'),
                    '--smoke',
                    '--smoke-report',
                    str(cmd_report),
                ],
                cwd=bundle_dir,
                timeout=45,
            )
            cmd_rep = json.loads(cmd_report.read_text(encoding='utf-8'))
            self.assertEqual(cmd_proc.returncode, 0, cmd_rep)
            self.assertTrue(cmd_rep['ok'], cmd_rep)
            self.assertEqual(cmd_rep['mode'], 'control')
            self.assertIs(cmd_rep.get('peerUnavailable'), True)

            # 3. ddea_cblock_runner.exe standalone sanity (non-worker exits immediately)
            runner_probe = subprocess.run(
                [str(bundle_dir / 'ddea_cblock_runner.exe')],
                cwd=bundle_dir,
                capture_output=True,
                timeout=10,
            )
            self.assertEqual(runner_probe.returncode, 1)

            # 4. Real WebView2 check: standalone peer refusal + C-Block compile & run via bundled ddea_cblock_runner.exe
            cb_dir = tmp / 'cblock_bundle_test'
            cb_dir.mkdir()
            (cb_dir / 'ctrl.h').write_text(
                '#ifndef CTRL_H\n#define CTRL_H\n'
                'typedef struct { double kp; } BlockParams;\n'
                'typedef struct { double u; } BlockInputs;\n'
                'typedef struct { double y; } BlockOutputs;\n'
                'typedef struct { double s; } BlockState;\n'
                'void ddea_init(BlockState *s, const BlockParams *p, BlockOutputs *y);\n'
                'void ddea_step(double t, double dt, const BlockInputs *u, BlockOutputs *y, BlockState *s, const BlockParams *p);\n'
                'void ddea_terminate(BlockState *s, const BlockParams *p);\n'
                '#endif\n',
                encoding='utf-8',
            )
            (cb_dir / 'ctrl.c').write_text(
                '#include "ctrl.h"\n'
                'void ddea_init(BlockState *s, const BlockParams *p, BlockOutputs *y) { (void)p; s->s = 0.0; y->y = 0.0; }\n'
                'void ddea_step(double t, double dt, const BlockInputs *u, BlockOutputs *y, BlockState *s, const BlockParams *p) { (void)t; (void)dt; s->s = u->u; y->y = p->kp * u->u; }\n'
                'void ddea_terminate(BlockState *s, const BlockParams *p) { (void)s; (void)p; }\n',
                encoding='utf-8',
            )
            cb_proj = cb_dir / 'ctrl.ddea'
            cb_proj.write_text(
                json.dumps(
                    {
                        'schemaVersion': '1.0',
                        'interfaceVersion': '1.0',
                        'projectId': 'bundle-cblock-check',
                        'kind': 'control',
                        'clocks': [{'clockId': 'sample', 'period': 0.001}],
                        'ports': [
                            {'portId': 'u', 'name': 'U', 'direction': 'input', 'kind': 'signal', 'dtype': 'double', 'width': 1, 'unit': '1', 'clockId': 'sample'},
                            {'portId': 'y', 'name': 'Y', 'direction': 'output', 'kind': 'signal', 'dtype': 'double', 'width': 1, 'unit': '1', 'clockId': 'sample', 'directInputs': ['u']},
                        ],
                        'components': [
                            {
                                'id': 'CB1',
                                'type': 'CBlock',
                                'kp': 3.0,
                                'cblock': {
                                    'blockName': 'ctrl',
                                    'sources': ['ctrl.c'],
                                    'generatedInterface': 'ctrl.h',
                                    'params': [{'id': 'kp', 'dtype': 'double', 'width': 1}],
                                    'inputs': [{'id': 'u', 'dtype': 'double', 'width': 1}],
                                    'outputs': [{'id': 'y', 'dtype': 'double', 'width': 1}],
                                    'state': [{'id': 's', 'dtype': 'double', 'width': 1}],
                                },
                            }
                        ],
                    },
                    indent=2,
                ),
                encoding='utf-8',
            )

            wv_rep, ev = run_webview2_from_bundle(
                bundle_dir,
                cb_proj,
                CONTROL_WEBVIEW2_DRIVER,
                config_payload={
                    'cblockConfig': {
                        'sources': ['ctrl.c'],
                        'includeDirs': [],
                        'defines': [],
                        'extraOptions': [],
                        'toolchain': 'auto',
                        'profile': 'debug',
                    }
                },
            )
            self.assertIs(wv_rep.get('peerUnavailable'), True)
            self.assertEqual(ev['surfaceMode'], 'control')
            self.assertEqual(ev['peerResp']['targetKind'], 'circuit')
            self.assertIn('--peer-unavailable', ev['peerResp']['reason'])
            self.assertTrue(ev['trustResp']['trustGranted'])
            self.assertTrue(ev['buildRes']['ok'])
            self.assertTrue(ev['buildRes']['hasDebugSymbols'])
            self.assertEqual(ev['jobRes']['status'], 'completed')
            self.assertTrue(ev['jobRes']['isComplete'])
            self.assertEqual(ev['jobRes']['S'], 3)

    def test_installer_definitions_valid_and_complete(self):
        wix_files = [
            ROOT / 'packaging/wix/DDEACircuit.wxs',
            ROOT / 'packaging/wix/DDEAControl.wxs',
        ]
        for wxs in wix_files:
            self.assertTrue(wxs.is_file(), f'Missing WiX file: {wxs}')
            tree = ET.parse(wxs)
            root_el = tree.getroot()
            self.assertTrue(root_el.tag.endswith('Wix'), f'Unexpected root tag in {wxs}: {root_el.tag}')
            raw = wxs.read_text(encoding='utf-8')
            for expected in ('desktop_host.exe', 'ddea_cblock_runner.exe', 'bundle.json', 'licenses.json'):
                self.assertIn(expected, raw, f'{wxs} missing reference to {expected}')

        inno_files = [
            ROOT / 'packaging/inno/DDEACircuit.iss',
            ROOT / 'packaging/inno/DDEAControl.iss',
        ]
        for iss in inno_files:
            self.assertTrue(iss.is_file(), f'Missing Inno file: {iss}')
            text = iss.read_text(encoding='utf-8')
            self.assertGreater(len(text), 400)
            for section in ('[Setup]', '[Files]', '[Icons]', 'desktop_host.exe', 'ddea_cblock_runner.exe', 'bundle.json'):
                self.assertIn(section, text, f'{iss} missing {section}')


if __name__ == '__main__':
    unittest.main()

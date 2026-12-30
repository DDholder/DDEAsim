#!/usr/bin/env python3
"""从单一 DDEAsim 便携包解压验证，不构建、不更新原包。"""
from __future__ import annotations

import argparse
import hashlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path, PureWindowsPath
import shutil
import subprocess
import sys
import tempfile
import threading
import unittest
from urllib.parse import urlsplit
import xml.etree.ElementTree as ET
import zipfile

ROOT = Path(__file__).resolve().parent.parent
PACKAGES_DIR = ROOT / 'Release'
NAME = 'DDEAsim-win-x64'
HOST = 'DDEAsim.exe'
BUCK = Path('fixtures/a3/v06_buck_coupled')
WIRED = Path('fixtures/wired')
TI_MODEL = None
TI_LIB = 'CSD18543Q3A.LIB'
TI_SHA256 = 'fa4ef72177bc7691b956ef047985e6fc0a490ae1e12d41295c787e6e51dba170'
TI_URL = 'https://www.ti.com/lit/zip/slpm286'
NGSPICE_DIR = None
NGSPICE_DLLS = {
    'ngspice.dll': 'e5ef5b70cfd08a63cdfdb40fa2b610735921f624c53848363f33b20d05169576',
    'libomp140.x86_64.dll': '644c49149f8a5d9275a83e9331a0adbd14620f930190e985d30b842107123597',
}
TOOLS = (
    'ddea.exe', 'ddea_worker.exe', 'ddea_spice.exe', 'ddea_diff.exe', 'ddea_llc.exe',
    'ddea_cblock_runner.exe', 'ddea_g1_firmware.dll',
)

# 驱动只拦截冒烟完成消息。页面、脚本、模型和所有进程都来自同一个解压目录。
DRIVER = r"""
(() => {
  const wv = window.chrome.webview;
  const post = wv.postMessage.bind(wv);
  const replies = [];
  let rendered = null, uncaught = null, seq = 0;
  wv.postMessage = (msg) => {
    if (msg?.type === 'a3.rendered') rendered = msg;
    else if (msg?.type !== 'scope.rendered') post(msg);
  };
  wv.addEventListener('message', ({ data }) => {
    if (data) replies.push(data);
    if (data?.type === 'editor.peerUnavailable') uncaught = data.payload.reason;
    if (data?.type === 'cblock.buildResult' && !data.payload.ok) uncaught = JSON.stringify(data.payload);
    if (data?.type === 'job.status' && data.payload.status === 'failed') uncaught = JSON.stringify(data.payload);
  });
  window.addEventListener('error', (e) => { uncaught = e.message || String(e); });
  const send = (type, payload) => post({protocolVersion:'1.0', id:'pkg-' + (++seq), type, payload});
  const el = id => document.querySelector(`[data-testid="${id}"]`);
  const until = async (get, label) => {
    const deadline = performance.now() + 25000;
    while (true) {
      if (uncaught) throw new Error(`${label}: ${uncaught}`);
      const val = get();
      if (val) return val;
      if (performance.now() > deadline) {
        throw new Error(`等待 ${label} 超时，收到 ${replies.map(m => m.type).join(',')}`);
      }
      await new Promise(r => setTimeout(r, 25));
    }
  };
  const reply = (type, start = 0, accept = () => true) =>
    until(() => replies.slice(start).find(m => m.type === type && accept(m.payload))?.payload, type);
  const view = (id, mode) => until(() => rendered?.payload.projectId === id &&
    rendered.payload.surfaceMode === mode && el('schematic-canvas'), `${id} / ${mode}`);
  async function run() {
    const loaded = await reply('project.loaded');
    const id = loaded.document.projectId;
    await until(() => rendered?.payload.projectId === id, '首屏工程');
    if (id === 'buck-coupled') {
      const canvas = await view(id, 'circuit');
      await until(() => canvas.dataset.ports && JSON.parse(canvas.dataset.ports).length, '电路端口');
      const diagram = { ...canvas.dataset };
      let cur = replies.length;
      (await until(() => el('mode-btn-control'), '控制按钮')).click();
      const peer = await reply('editor.peerOpened', cur);
      const control = await reply('project.loaded', cur, p => p.document?.projectId === 'buck-pi');
      await view('buck-pi', 'control');
      cur = replies.length;
      (await until(() => el('project-back-btn'), '返回工程按钮')).click();
      const parent = await reply('project.loaded', cur, p => p.document?.projectId === id);
      await view(id, 'circuit');
      cur = replies.length;
      const run = await until(() => !el('job-run-btn')?.disabled && el('job-run-btn'), '运行按钮');
      run.click();
      const job = await reply('job.status', cur, p => p.status === 'completed');
      const record = await reply('run.loaded', cur, p => p.isComplete && p.runId === job.runId);
      return {peer, childPath:control.sourcePath, parentPath:parent.sourcePath,
        diagram, s:job.S, d:job.D, verified:record.verifiedPrefixD};
    }
    if (id !== 'bundle-cblock-check') throw new Error('非预期的工程，拒绝授信');
    let cur = replies.length;
    send('trust.grant', {scope:'native'});
    await reply('trust.status', cur, p => p.trustGranted === true);
    cur = replies.length;
    send('cblock.debugRun', {
      sourcePath:loaded.sourcePath, document:loaded.document, componentId:'CB1',
      config:{sources:['ctrl.c'], includeDirs:[], defines:[], extraOptions:[], toolchain:'auto', profile:'debug'},
      samples:[1, 2, 3], pauseForDebugger:false, frozenRevision:1,
    });
    const build = await reply('cblock.buildResult', cur, p => p.ok && typeof p.workerPid === 'number');
    const job = await reply('job.status', cur, p => p.status === 'completed');
    return {build, job};
  }
  const result = body => fetch('/result', {method:'POST', body:JSON.stringify(body)});
  run().then(data => result({ok:true, data})).catch(err => result({ok:false, error:String(err.stack || err)}))
    .finally(() => { if (rendered) post(rendered); });
})();
"""


def read_json(path):
    return json.loads(path.read_bytes())


def run_webview2(bundle: Path, project: Path) -> dict:
    ui = bundle / 'ui'
    assets = {'/assets/' + p.name: p for p in (ui / 'assets').iterdir() if p.is_file()}
    html = (ui / 'index.html').read_text(encoding='utf-8').replace(
        '<head>', '<head><script src="/driver.js"></script>',
    )
    result = {}

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_GET(self):
            path = urlsplit(self.path).path
            if path == '/':
                data, ctype = html.encode('utf-8'), 'text/html'
            elif path == '/driver.js':
                data, ctype = DRIVER.encode('utf-8'), 'text/javascript'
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
            result.update(json.loads(self.rfile.read(int(self.headers['Content-Length']))))
            self.send_response(204)
            self.end_headers()

    report_path = bundle.parent / (project.stem + '-webview2.json')
    with ThreadingHTTPServer(('127.0.0.1', 0), Handler) as server:
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            proc = subprocess.run([
                bundle / HOST, '--smoke', '--smoke-timeout-ms', '60000', '--smoke-report', report_path,
                '--dev-url', f'http://127.0.0.1:{server.server_port}/', '--project', project,
            ], cwd=bundle.parent, timeout=80)
        finally:
            server.shutdown()
            thread.join()
    report = read_json(report_path)
    if proc.returncode or not report['ok'] or report.get('peerUnavailable') or not result.get('ok'):
        raise AssertionError((proc.returncode, report, result))
    if Path(report['userDataDir']).exists():
        raise AssertionError(f"未清理 WebView2 临时目录：{report['userDataDir']}")
    return result['data']


class VerifyBundle(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        archive = PACKAGES_DIR / (NAME + '.zip')
        if not archive.is_file():
            raise AssertionError(f'找不到 {archive}，请先运行 packaging/build_bundles.ps1。')
        checksum = PACKAGES_DIR / 'SHA256SUMS.txt'
        if PACKAGES_DIR == ROOT / 'Release' or checksum.exists():
            expected = hashlib.sha256(archive.read_bytes()).hexdigest() + '  ' + archive.name
            if checksum.read_text(encoding='utf-8').strip() != expected:
                raise AssertionError('便携包与 SHA256SUMS.txt 的校验值不一致。')
        temp = tempfile.TemporaryDirectory(prefix='DDEAsim 解压验证 ')
        cls.addClassCleanup(temp.cleanup)
        cls.work = Path(temp.name)
        with zipfile.ZipFile(archive) as zf:
            names = [n.replace('\\', '/') for n in zf.namelist()]
            if len(set(n.casefold() for n in names)) != len(names) or any(
                not n.startswith(NAME + '/') or '..' in n.split('/') or ':' in n for n in names
            ):
                raise AssertionError('归档包含重复、越界或非统一目录的条目。')
            zf.extractall(cls.work)
        cls.bundle = cls.work / NAME
        cls.runtime = cls.bundle / 'runtime'

    def test_layout(self):
        """仅一个桌面入口，包含完整运行环境、双模式示例和第三方声明。"""
        b = self.bundle
        self.assertEqual([p.name for p in b.glob('*.exe')], [HOST])
        self.assertFalse(list(b.glob('*.cmd')))
        manifest = read_json(b / 'bundle.json')
        self.assertEqual(manifest['name'], 'DDEAsim')
        self.assertEqual(manifest['mode'], 'circuit')
        self.assertIs(manifest['peerUnavailable'], False)
        self.assertIs(manifest['standalone'], False)
        for name in TOOLS:
            self.assertGreater((self.runtime / name).stat().st_size, 0)
        self.assertTrue((b / 'ui/assets').is_dir())
        for item in ('使用说明.txt', 'ui/index.html', 'fixtures/pi.ddea', 'fixtures/b0_buck_reference.json',
                     'fixtures/v01_rc_analytical.json', 'fixtures/v01_rl_analytical.json',
                     'fixtures/a3/cblock_sample/cblock_project.ddea', 'fixtures/a4/v09_model_diff/buck_l2_valid.ddec',
                     'fixtures/a4/v10_pfc_batch/pfc_batch_suite.json', 'fixtures/a4/v11_sweep/l0_analytical.json',
                     'fixtures/pfc/warm.json', 'fixtures/pfc/cold.json', 'fixtures/pfc/fault.json',
                     BUCK / 'buck_coupled.ddec', BUCK / 'buck_pi.ddea', BUCK / 'buck-model.json',
                     WIRED / 'high_side_pwm.ddec', WIRED / 'closed_loop_buck.ddec', WIRED / 'energy.ddec',
                     WIRED / 'two_cells.ddec', WIRED / 'cell.ddec'):
            self.assertGreater((b / item).stat().st_size, 0)
        tc = read_json(b / 'toolchain/toolchain.json')
        self.assertEqual(tc['schemaVersion'], '1.0')
        self.assertTrue(tc['detectedToolchain'])
        self.assertEqual(tc['profiles'], {'debug': ['-O0', '-g'], 'release': ['-O2']})
        self.assertEqual(tc['bundled'], bool(tc['clangPath']))
        for name in ('clangPath', 'lldbPath', 'msvcClPath'):
            if tc[name]:
                self.assertFalse(Path(tc[name]).is_absolute())
                self.assertTrue((b / tc[name]).is_file())
        self.assertGreater((b / 'THIRD_PARTY_LICENSES.md').stat().st_size, 200)
        licenses = read_json(b / 'licenses.json')
        for section in ('rust', 'npm', 'runtime', 'designs'):
            self.assertGreater(len(licenses[section]), 0)
            self.assertEqual(len(licenses[section]), licenses['summary'][section + 'Count'])
            for item in licenses[section]:
                self.assertNotIn('UNKNOWN', item['license'].upper(), item['name'])

    def smoke(self, name, mode, *args):
        report_path = self.work / (name + '.json')
        proc = subprocess.run([self.bundle / HOST, '--smoke', '--smoke-report', report_path, *args],
                              cwd=self.work, timeout=45)
        report = read_json(report_path)
        self.assertEqual(proc.returncode, 0, report)
        self.assertTrue(report['ok'] and report['a3Rendered'], report)
        self.assertEqual(report['mode'], mode)
        self.assertEqual(report['surfaceMode'], mode)
        self.assertFalse(report.get('peerUnavailable'))
        self.assertTrue(Path(report['uiDir']).samefile(self.bundle / 'ui'))
        self.assertFalse(Path(report['userDataDir']).exists())
        return report

    def test_default(self):
        """从包外启动，不传工程和模式时进入空白电路。"""
        rep = self.smoke('默认打开', 'circuit')
        self.assertEqual(rep['projectId'], 'untitled-circuit')
        self.assertFalse(rep.get('projectPath'))
        self.assertEqual(rep['instanceCount'], 0)
        self.assertFalse(rep['trustGranted'])

    def test_control(self):
        """同一可执行文件可以直接打开控制模式和指定控制工程。"""
        blank = self.smoke('控制模式', 'control', '--mode', 'control')
        self.assertEqual(blank['projectId'], 'untitled-control')
        self.assertFalse(blank.get('projectPath'))
        rep = self.smoke('控制入口', 'control', '--project', self.bundle / 'fixtures/pi.ddea')
        self.assertEqual(rep['projectId'], 'buck-pi')

    def test_switch(self):
        """从真实解压包插表，运行、暂停并分别打开两台示波器。"""
        scripts = ROOT / 'crates/desktop/tests'
        project = self.work / '闭环接线' / 'closed_loop_buck.ddec'
        project.parent.mkdir()
        shutil.copyfile(self.bundle / WIRED / project.name, project)
        sys.path.insert(0, str(scripts))
        try:
            import webview2_g2
            original = webview2_g2.HOST
            try:
                webview2_g2.HOST = self.bundle / HOST
                result, _ = webview2_g2.exercise(project, ui_dir=self.bundle / 'ui',
                                                 driver=scripts / 'webview2_wired.js')
                self.assertEqual(result['completed'], 5001)
                self.assertTrue(0 < result['paused'] < result['completed'])
                self.assertEqual(len(result['scope1']), 4)
                self.assertEqual(len(result['scope2']), 4)
                self.assertIn('G["Q1"]', result['scope2'])
                self.assertIn('I["' + result['meter'] + '"]', result['scope1'])
            finally:
                webview2_g2.HOST = original
        finally:
            sys.path.pop(0)

    def cli(self, *args, expected=0):
        proc = subprocess.run([self.runtime / 'ddea.exe', *args], cwd=self.work,
                              capture_output=True, timeout=45)
        self.assertEqual(proc.returncode, expected, (proc.stdout[:1024], proc.stderr[:1024]))
        result = json.loads(proc.stdout)
        self.assertIs(result['ok'], expected == 0)
        return result

    def test_unified(self):
        """在临时解压目录核对控制与电路两入口、独立运行和专项重放。"""
        base = self.bundle / 'fixtures/unified'
        original = {p: p.read_bytes() for p in base.rglob('*') if p.is_file()}
        a = self.cli('compile', base / 'joint/m2.ddec', '--target', 'control', '--explain')
        b = self.cli('compile', base / 'joint/m2-control.ddea', '--target', 'control', '--explain')
        self.assertEqual(a['plan']['digest'], b['plan']['digest'])
        for project in ('joint/m2-control.ddea', 'joint/m2.ddec', 'joint/m3.ddec'):
            rejected = self.cli('run', base / project, '--out', self.work / ('旧版-' + Path(project).stem), expected=2)
            self.assertEqual(rejected['diagnostics'][0]['code'], 'circuit.wiring_version')
        for entry in (base / 'independent/second-order.ddea', self.bundle / WIRED / 'adc_isr_pwm.ddec',
                      self.bundle / WIRED / 'overcurrent_protection.ddec', self.bundle / WIRED / 'two_cells.ddec'):
            out = self.work / entry.stem
            self.cli('run', entry, '--out', out)
            replay = out.with_name(out.name + '-重放')
            self.cli('replay', out, '--out', replay)
            if entry.suffix == '.ddec':
                self.assertEqual(self.frames(out), self.frames(replay))
        for name in ('llc-feedback', 'pfc-warm-160'):
            out = self.work / name
            case = self.cli('study', base / f'study/{name}.json', '--out', out)
            again = self.cli('replay', out, '--out', self.work / (name + '-重放'))
            self.assertTrue(again['replay']['identical'])
            self.assertEqual(case['framesSha256'], again['framesSha256'])
        sweep = self.cli('sweep', base / 'joint/injection.json', '--out', self.work / '扫频')
        self.assertEqual([p['gap'] is None for p in sweep['points']], [True, True, False])
        self.assertEqual(original, {p: p.read_bytes() for p in base.rglob('*') if p.is_file()})

    def test_pwm_example(self):
        """核实实际电位、指令和计数值，并保持源文件不变。"""
        project = self.bundle / WIRED / 'high_side_pwm.ddec'
        original = project.read_bytes()
        out = self.work / '浮地高边'
        run = self.cli('run', project, '--out', out)
        self.assertEqual((run['S'], run['D']), (401, 401))
        frames = self.frames(out)
        self.assertEqual({round(f['values']['V["g","0"]'], 7) for f in frames}, {24, 39})
        self.assertEqual({round(f['values']['V["g","e"]'], 7) for f in frames}, {0, 15})
        for f in frames:
            self.assertAlmostEqual(f['values']['Y["PWM1"]'], 0.333)
            self.assertAlmostEqual(f['values']['D["PWM1"]'], 0.33)
        self.assertEqual(project.read_bytes(), original)

    @staticmethod
    def frames(out):
        return sorted((frame for path in (out / 'waves').glob('*.json') if path.stem.isdigit()
                       for frame in read_json(path)['frames']), key=lambda item: item['s'])

    def test_pcb_offline(self):
        """只使用包内样板，检查板级归档重开和两段独立电位。"""
        root = self.bundle / 'fixtures' / 'pcb'
        self.assertFalse(any(root.rglob('*.zip')))
        eka = root / 'EKA-Buck-ab8d1e7'
        self.assertTrue((eka / 'LICENSE').is_file())
        verifier = root / 'offline_demo.py'
        proc = subprocess.run([sys.executable, '-B', '-X', 'utf8', verifier, '--check'],
                              cwd=self.work, timeout=60, capture_output=True, encoding='utf-8')
        self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
        frozen = read_json(root / '资源摘要.json')
        actual = {p.relative_to(root).as_posix() for p in root.rglob('*') if p.is_file()}
        self.assertEqual(set(frozen['files']) | {'资源摘要.json'}, actual)
        for name in ('离线演示.md', 'measurements/verify.py', 'thermal/t11.json', 'thermal/t19.json',
                     'studies/eka-buck.ddec', 'studies/eka-buck.md',
                     'parasitics/eka-l1.ddec', 'parasitics/eka-window.json'):
            self.assertIn(name, actual)
        self.assertIn('EKA-PiF-MCU_PSU',
                      (self.bundle / 'THIRD_PARTY_LICENSES.md').read_text(encoding='utf-8'))
        self.assertTrue((eka / 'KiCad/MCU_PSU/buck_stage.kicad_sch').is_file())
        for section in ('l101', 'l201', 'gnd'):
            for variant in ('a', 'b'):
                cfg = root / 'studies' / f't04-{section}-{variant}.json'
                spec = read_json(cfg)
                self.assertTrue((cfg.parent / spec['schematicPath']).is_file())
                board = cfg.parent / spec['boardPath']
                self.assertEqual(hashlib.sha256(board.read_bytes()).hexdigest(), spec['boardSha256'])
        for case in ('t01', 'v02', 'v05', 'v07', 'v09', 'v10'):
            dest = self.work / ('板级直流-' + case)
            config = root / 'studies' / (case + '.json')
            settings = read_json(config)
            board = config.parent / settings['boardPath']
            result = self.cli('pcb', 'run', config, '--out', dest)['record']
            self.assertTrue(result['converged'])
            self.assertEqual(hashlib.sha256(board.read_bytes()).hexdigest(), settings['boardSha256'])
            restored = self.cli('pcb', 'verify', dest)['record']
            self.assertEqual(result, restored)
            if case == 'v10':
                self.assertEqual(len(result['paths']), 2)
                drop = sum(p['levels'][-1]['solution']['voltageDropV'] for p in result['paths'])
                self.assertAlmostEqual(drop, 0.098285714, delta=0.00098)
            if case == 'v09':
                vias = result['paths'][0]['levels'][-1]['solution']['vias']
                self.assertEqual([v['layers'] for v in vias], [[0, 1], [1, 3]])
                self.assertAlmostEqual(vias[0]['currentA'], 10, delta=1e-5)
                self.assertAlmostEqual(vias[1]['currentA'], 0, delta=1e-6)

    def test_pcb_desktop(self):
        """在解压副本复核原理图、版图和五版工作台，不能回退到本地开发产物。"""
        self.exercise_pcb_desktop(['schematic', 'eka', 'buck', 'thermal', 'extract_quick', 'resume', 'pdn_quick', 'emi'])

    def test_pcb_3d_desktop(self):
        """从解压包运行离线三维装配和分层热场，校验桌面端渲染与归档数据。"""
        self.exercise_pcb_desktop(['board3d', 'thermal3d'])

    def test_pcb_overlay_desktop(self):
        """在解压副本上验证场源归档、空间云图、热点和板温联合显示。"""
        self.exercise_pcb_desktop(['board_overlay'])

    def exercise_pcb_desktop(self, cases):
        path = ROOT / 'crates/desktop/tests/webview2_pcb.py'
        env = {k: v for k, v in os.environ.items() if not k.startswith('DDEA_PCB_')}
        env['DDEA_DESKTOP_HOST'] = str(self.bundle / HOST)
        proc = subprocess.run([sys.executable, '-B', '-X', 'utf8', path, '-v',
                               *['WebView2Pcb.test_' + name for name in cases]],
                              env=env, cwd=self.work, timeout=800, capture_output=True, encoding='utf-8')
        self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
        noun = 'test' if len(cases) == 1 else 'tests'
        self.assertIn(f'Ran {len(cases)} {noun} in ', proc.stderr)
        self.assertTrue(proc.stderr.strip().endswith('OK'), proc.stderr)

    def test_pcb_models3d(self):
        """核对解压后的三维原件、署名、许可、模型网格及 Vite 引用。"""
        root = self.bundle / 'models3d'
        proc = subprocess.run([sys.executable, '-B', '-X', 'utf8', root / 'verify.py'],
                              cwd=self.work, timeout=60, capture_output=True, encoding='utf-8')
        self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
        self.assertFalse((self.bundle / 'fixtures/pcb/models3d').exists())
        self.assertEqual(len(list(root.rglob('*.wrl'))), 22)
        self.assertEqual(len(list(root.rglob('*.step'))), 1)
        self.assertEqual(len(list((root / 'credits').rglob('CREDITS.md'))), 11)
        self.assertIn('three.js', (root / 'three/LICENSE').read_text(encoding='utf-8').lower())
        model = self.bundle / read_json(root / 'delivery.json')['glb']['path']
        self.assertTrue(any(model.name.encode('utf-8') in js.read_bytes()
                            for js in (self.bundle / 'ui').rglob('*.js')), '界面缺少对三维模型资源的引用')
        manual = (self.bundle / '使用说明.txt').read_text(encoding='utf-8')
        for label in ('PCB 仿真', '打开 EKA', '3D 整板', '热与电热', '载入 EKA', '三维热云图', '分层展开'):
            self.assertIn(label, manual)

    def test_pcb_five_stages(self):
        """仅使用解压包内的 CLI 和原件，逐版重算并导出 A/B 和异地重开记录。"""
        demo = self.bundle / 'fixtures/pcb/offline_demo.py'
        destination = self.work / 'EKA 五版离线复算'
        for args in (['--out', destination], ['--open', destination / '复算']):
            proc = subprocess.run([sys.executable, '-B', '-X', 'utf8', demo, *args],
                                  cwd=self.work, timeout=3600, capture_output=True, encoding='utf-8')
            self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
        self.assertTrue((destination / '演示报告.md').is_file())
        for step in ('首次', '复算'):
            root = destination / step
            index = read_json(root / '运行索引.json')
            self.assertEqual(len(index['工况']), 20)
            self.assertTrue(all(r['同板实测'] == '待验证' for r in index['工况'].values()))
            self.assertTrue((root / '比较/emi.md').is_file())
            self.assertTrue((root / '比较/pdn-quick.md').is_file())
            self.assertTrue((root / '比较/rbwHz.md').is_file())
            self.assertTrue((root / '比较/calibrationPlane.md').is_file())

    def test_examples(self):
        """新版闭环、分压、能量与双实例均在解压目录运行及重放。"""
        for name in ('closed_loop_buck', 'buck_step', 'divider', 'energy', 'gate_rc', 'two_cells', 'eka-buck-2phase'):
            entry = self.bundle / WIRED / (name + '.ddec')
            original = entry.read_bytes()
            self.assertEqual(read_json(entry)['experiment']['wiringVersion'], 2)
            self.cli('validate', entry)
            out = self.work / ('运行 ' + name)
            run = self.cli('run', entry, '--out', out)
            self.assertTrue(run['simulated'])
            self.assertEqual(run['D'], run['S'])
            replay = self.work / ('重放 ' + name)
            self.cli('replay', out, '--out', replay)
            frames = self.frames(out)
            self.assertEqual(len(frames), run['S'])
            self.assertTrue(frames == self.frames(replay), name)
            self.assertEqual(original, entry.read_bytes())
            last = frames[-1]['values']
            if name == 'divider':
                self.assertEqual(len(last), 2)
                for value in last.values():
                    self.assertAlmostEqual(value, 6)
            if name == 'energy':
                self.assertAlmostEqual(last['P["load","System"]'], 12)
                self.assertAlmostEqual(last['E["load","System"]'], 0.012)
            if name == 'two_cells':
                self.assertAlmostEqual(last['B["A","output"]'], 6)
                self.assertAlmostEqual(last['B["B","output"]'], 12)
            if name == 'eka-buck-2phase':
                self.assertAlmostEqual(last['V["OUT","0"]'], 12, delta=0.01)
                self.assertAlmostEqual(last['I["L101"]'] + last['I["L201"]'], 2, delta=0.03)
        old = self.bundle / BUCK / 'buck_coupled.ddec'
        original = old.read_bytes()
        rejected = self.cli('validate', old, expected=2)
        self.assertEqual(rejected['diagnostics'][0]['code'], 'circuit.wiring_version')
        self.assertEqual(old.read_bytes(), original)
        pi = self.cli('run', self.bundle / 'fixtures/pi.ddea', '--out', self.work / '控制 采样')
        self.assertEqual((pi['S'], pi['D'], pi['workload']), (7, 7, 'pi-samples'))
        self.assertFalse(pi['simulated'])
        pfc = self.cli('g3-pfc', self.bundle / 'fixtures/pfc/warm.json')
        self.assertEqual((pfc['periods'], pfc['locked_periods']), (10000, 10000))

    def test_l2(self):
        """验证独立示范卡、外部依赖声明及无库预览；仅显式指定授权目录时实跑。"""
        card = self.bundle / 'fixtures/p4/double.json'
        self.assertEqual({p.name for p in card.parent.iterdir()}, {'double.json', 'demo.lib', 'csd18543q3a.json', 'csd18543q3a-fast.json'})
        model = read_json(card)['model']
        self.assertEqual(model['path'], 'demo.lib')
        data = card.with_name('demo.lib').read_bytes().replace(b'\r\n', b'\n')
        self.assertEqual(hashlib.sha256(data).hexdigest(), model['sha256'])
        self.assertFalse((self.runtime / 'ngspice').exists())
        self.assertFalse([p for p in self.bundle.rglob('*') if p.name.casefold() in NGSPICE_DLLS])
        deps = {item['name']: item for item in read_json(self.bundle / 'licenses.json')['runtime']}
        for name in NGSPICE_DLLS:
            self.assertIs(deps[name]['bundled'], False)
        script = self.bundle / 'configure_ngspice.ps1'
        self.assertGreater(script.stat().st_size, 0)
        self.assertEqual(self.cli('device-preview', card)['config']['model'], model)
        if NGSPICE_DIR is None:
            return

        # 仅在临时解压副本中配置，退出测试时恢复无库状态，其他用例不继承原生依赖。
        target = self.runtime / 'ngspice'
        command = ['pwsh', '-NoProfile', '-NonInteractive', '-File', script, '-DllDir']
        for broken in NGSPICE_DLLS:
            bad = self.work / ('错误依赖 ' + broken)
            bad.mkdir()
            for name in NGSPICE_DLLS:
                if name != broken:
                    shutil.copyfile(NGSPICE_DIR / name, bad / name)
            (bad / broken).write_bytes(b'invalid')
            rejected = subprocess.run([*command, bad], cwd=self.work, capture_output=True, timeout=20)
            self.assertNotEqual(rejected.returncode, 0, broken)
            self.assertFalse(target.exists())
            self.assertFalse(list(self.runtime.glob('.ngspice-*')))
        subprocess.run([*command, NGSPICE_DIR], cwd=self.work, check=True, timeout=20)
        self.addCleanup(shutil.rmtree, target)
        repeat = subprocess.run([*command, NGSPICE_DIR], cwd=self.work, capture_output=True, timeout=20)
        self.assertNotEqual(repeat.returncode, 0)
        self.assertEqual({p.name: hashlib.sha256(p.read_bytes()).hexdigest() for p in target.iterdir()},
                         NGSPICE_DLLS)
        result = self.cli('device', card, '--out', self.work / '双脉冲', '--spice', target / 'ngspice.dll',
                          '--sha256', NGSPICE_DLLS['ngspice.dll'])
        self.assertEqual(result['status'], 'completed')
        raw = read_json(self.work / '双脉冲/raw.json')
        self.assertEqual(raw['solver'], 'ngspice-46')
        self.assertGreater(len(raw['timeS']), 1)
        for probe in ('vdsV', 'idsA', 'vgsV'):
            self.assertEqual(len(raw[probe]), len(raw['timeS']))

    def test_ti_model(self):
        """默认仅带 TI 模型卡，拒绝伪件；显式授权后在临时副本配置、预览及可选实跑。"""
        card = self.bundle / 'fixtures/p4/csd18543q3a.json'
        model = read_json(card)['model']
        self.assertEqual(model['path'], TI_LIB)
        self.assertEqual(model['sha256'], TI_SHA256)
        self.assertEqual(model['subcircuit'], 'CSD18543Q3A')
        self.assertFalse([p for p in self.bundle.rglob('*') if p.name.casefold() == TI_LIB.casefold()])
        deps = {item['name']: item for item in read_json(self.bundle / 'licenses.json')['runtime']}
        self.assertIs(deps[TI_LIB]['bundled'], False)
        self.assertEqual(deps[TI_LIB]['repository'], TI_URL)
        self.assertIn(TI_LIB, (self.bundle / 'THIRD_PARTY_LICENSES.md').read_text(encoding='utf-8'))
        guide = (self.bundle / '使用说明.txt').read_text(encoding='utf-8')
        for token in (TI_URL, TI_LIB, TI_SHA256, 'configure_ti.ps1 -ModelPath', '有权使用', '未实物校准'):
            self.assertIn(token, guide)

        script = self.bundle / 'configure_ti.ps1'
        self.assertIn(TI_SHA256, script.read_text(encoding='utf-8-sig'))
        command = ['pwsh', '-NoProfile', '-NonInteractive', '-File', script, '-ModelPath']
        target = card.with_name(TI_LIB)
        original = set(card.parent.iterdir())
        bad = self.work / TI_LIB
        bad.write_bytes(b'invalid')
        rejected = subprocess.run([*command, bad], cwd=self.work, capture_output=True, timeout=20)
        self.assertNotEqual(rejected.returncode, 0)
        self.assertIn(b'SHA-256', rejected.stderr)
        self.assertEqual(set(card.parent.iterdir()), original)
        if TI_MODEL is None:
            return

        data = TI_MODEL.read_bytes()
        self.assertEqual(hashlib.sha256(data.replace(b'\r\n', b'\n')).hexdigest(), TI_SHA256)
        subprocess.run([*command, TI_MODEL], cwd=self.work, check=True, timeout=20)
        self.addCleanup(target.unlink, missing_ok=True)
        self.assertEqual(target.read_bytes(), data)
        repeat = subprocess.run([*command, TI_MODEL], cwd=self.work, capture_output=True, timeout=20)
        self.assertNotEqual(repeat.returncode, 0)
        self.assertEqual(target.read_bytes(), data)
        self.assertEqual(set(card.parent.iterdir()), original | {target})
        self.assertEqual(self.cli('device-preview', card)['config']['model'], model)
        if NGSPICE_DIR is not None:
            out = self.work / '原厂模型双脉冲'
            result = self.cli('device', card, '--out', out, '--spice', NGSPICE_DIR / 'ngspice.dll',
                              '--sha256', NGSPICE_DLLS['ngspice.dll'])
            self.assertEqual(result['status'], 'completed')
            raw = read_json(out / 'raw.json')
            self.assertGreater(len(raw['timeS']), 1)
            for probe in ('vdsV', 'idsA', 'vgsV', 'vswV'):
                self.assertEqual(len(raw[probe]), len(raw['timeS']))

    def test_cblock(self):
        """验证默认拒绝原生代码；仅对临时生成的受控工程授信，实跑三拍。"""
        denied = self.cli('run', self.bundle / 'fixtures/a3/cblock_sample/cblock_project.ddea',
                          '--out', self.work / '拒绝运行', expected=5)
        self.assertEqual(denied['diagnostics'][0]['code'], 'trust.denied')
        self.assertFalse((self.work / '拒绝运行').exists())
        probe = subprocess.run([self.runtime / 'ddea_cblock_runner.exe'], cwd=self.work,
                               capture_output=True, timeout=10)
        self.assertEqual(probe.returncode, 1)
        cb = self.work / 'CBlock'
        cb.mkdir()
        (cb / 'ctrl.h').write_text(
            '#pragma once\n'
            'typedef struct { double kp; } BlockParams;\n'
            'typedef struct { double u; } BlockInputs;\n'
            'typedef struct { double y; } BlockOutputs;\n'
            'typedef struct { double s; } BlockState;\n'
            'void ddea_init(BlockState *s, const BlockParams *p, BlockOutputs *y);\n'
            'void ddea_step(double t, double dt, const BlockInputs *u, BlockOutputs *y, BlockState *s, const BlockParams *p);\n'
            'void ddea_terminate(BlockState *s, const BlockParams *p);\n', encoding='utf-8')
        (cb / 'ctrl.c').write_text(
            '#include "ctrl.h"\n'
            'void ddea_init(BlockState *s, const BlockParams *p, BlockOutputs *y) { (void)p; s->s = 0.0; y->y = 0.0; }\n'
            'void ddea_step(double t, double dt, const BlockInputs *u, BlockOutputs *y, BlockState *s, const BlockParams *p) '
            '{ (void)t; (void)dt; s->s = u->u; y->y = p->kp * u->u; }\n'
            'void ddea_terminate(BlockState *s, const BlockParams *p) { (void)s; (void)p; }\n', encoding='utf-8')
        project = cb / 'ctrl.ddea'
        port = dict(kind='signal', dtype='double', width=1, unit='1', clockId='sample')
        scalar = dict(dtype='double', width=1)
        project.write_text(json.dumps({
            'schemaVersion': '1.0', 'interfaceVersion': '1.0', 'kind': 'control',
            'projectId': 'bundle-cblock-check', 'clocks': [{'clockId': 'sample', 'period': 0.001}],
            'ports': [dict(port, portId='u', name='U', direction='input'),
                      dict(port, portId='y', name='Y', direction='output', directInputs=['u'])],
            'components': [{'id': 'CB1', 'type': 'CBlock', 'kp': 3.0, 'cblock': {
                'blockName': 'ctrl', 'sources': ['ctrl.c'], 'generatedInterface': 'ctrl.h',
                'params': [dict(scalar, id='kp')], 'inputs': [dict(scalar, id='u')],
                'outputs': [dict(scalar, id='y')], 'state': [dict(scalar, id='s')],
            }}],
        }), encoding='utf-8')
        result = run_webview2(self.bundle, project)
        self.assertTrue(result['build']['hasDebugSymbols'])
        self.assertTrue(result['job']['isComplete'])
        self.assertEqual(result['job']['S'], 3)

    def test_installer_templates(self):
        """仅检查安装定义及快捷方式，不构建或安装 MSI、安装向导。"""
        wix = ROOT / 'packaging/wix/DDEAsim.wxs'
        inno = ROOT / 'packaging/inno/DDEAsim.iss'
        for path in (wix, inno):
            text = path.read_text(encoding='utf-8-sig')
            self.assertIn('Release\\' + NAME, text)
            self.assertIn(HOST, text)
            self.assertNotIn('--peer-unavailable', text)
            self.assertNotIn('desktop_host.exe', text)
        root = ET.parse(wix).getroot()
        self.assertEqual(root.find('{*}Package').attrib['Name'], 'DDEAsim')
        self.assertEqual(root.find('.//{*}Shortcut').attrib['Target'], '[INSTALLFOLDER]' + HOST)
        self.assertEqual(root.find('.//{*}Files').attrib['Include'], r'$(var.BundleDir)\**')
        text = inno.read_text(encoding='utf-8-sig')
        excluded = {PureWindowsPath(e.attrib['Files']).name for e in root.findall('.//{*}Files/{*}Exclude')}
        self.assertTrue((NGSPICE_DLLS.keys() | {TI_LIB}) <= excluded)
        self.assertIn('Excludes: "ngspice.dll,libomp140.x86_64.dll,CSD18543Q3A.LIB"', text)
        for token in ('[Setup]', '[Files]', '[Icons]', 'recursesubdirs', r'{#BundleDir}\*', r'{app}\DDEAsim.exe'):
            self.assertIn(token, text)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__, add_help=False)
    parser.add_argument('--output-dir', type=Path, default=PACKAGES_DIR)
    parser.add_argument('--ngspice-dir', type=Path, help='显式授权在临时解压副本中配置官方 46 dll-vs 并实跑双脉冲')
    parser.add_argument('--ti-model', type=Path, help='显式授权在临时解压副本中配置 TI 原件；同时指定求解库时实跑双脉冲')
    args, remaining = parser.parse_known_args()
    PACKAGES_DIR = args.output_dir.resolve()
    NGSPICE_DIR = args.ngspice_dir.resolve() if args.ngspice_dir else None
    TI_MODEL = args.ti_model.resolve() if args.ti_model else None
    unittest.main(argv=[sys.argv[0], *remaining])

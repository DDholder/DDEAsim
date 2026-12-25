"""Windows 三档仿真验收。先构建工作台和完整 Release 工作区，或指定解压包。

    python -B crates/desktop/tests/webview2_levels.py -v [--bundle 解压目录]

默认器件卡需在本机另配 TI SLPM286 原厂文件；解压包请先运行 configure_ti.ps1。
外部求解器需同时指定 DDEA_NGSPICE 和 DDEA_NGSPICE_SHA256。否则由宿主
验证本机解压目录的 runtime/ngspice/ngspice.dll。DDEA_DIAGRAM_DIR 可保存两张图。
"""
import argparse
import base64
import hashlib
from html import escape
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import math
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import threading
from urllib.parse import urlsplit

ROOT = Path(__file__).resolve().parents[3]
CASE = Path('fixtures/a3/v06_buck_coupled')
TI_MODEL_SHA = 'fa4ef72177bc7691b956ef047985e6fc0a490ae1e12d41295c787e6e51dba170'


def check(condition, message):
    if not condition:
        raise AssertionError(message)


def read(path):
    return json.loads(path.read_bytes())


def exercise(host, ui, entry, capture):
    # 只提供本次工作台构建产物与驱动，不向浏览器公开临时目录和求解记录。
    assets = {'/assets/' + p.name: p for p in (ui / 'assets').iterdir() if p.is_file()}
    assets['/driver.js'] = Path(__file__).with_suffix('.js')
    missing = entry.parent / '不存在的器件卡.json'
    check(not missing.exists(), '无效卡路径应当不存在')
    script = (f'<script src="/driver.js" data-missing="{escape(str(missing))}" '
              f'data-capture="{int(capture)}"></script>')
    html = (ui / 'index.html').read_text(encoding='utf8').replace('<head>', '<head>' + script, 1)
    check(script in html, '未能在工作台加载之前插入测试驱动')
    result = {}

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_GET(self):
            path = urlsplit(self.path).path
            if path == '/':
                data, mime = html.encode(), 'text/html'
            elif path in assets:
                data = assets[path].read_bytes()
                mime = 'text/css' if path.endswith('.css') else 'text/javascript'
            else:
                return self.send_error(404)
            self.send_response(200)
            self.send_header('Content-Type', mime + '; charset=utf-8')
            self.send_header('Content-Length', str(len(data)))
            self.end_headers()
            self.wfile.write(data)

        def do_POST(self):
            if self.path != '/result' or self.headers.get_content_type() != 'application/json':
                return self.send_error(404)
            result.update(json.loads(self.rfile.read(int(self.headers['Content-Length']))))
            self.send_response(204)
            self.end_headers()

    report = entry.parent.parent / 'smoke.json'
    with ThreadingHTTPServer(('127.0.0.1', 0), Handler) as server:
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            proc = subprocess.run([
                host, '--smoke', '--smoke-timeout-ms', '180000', '--smoke-report', report,
                '--dev-url', f'http://127.0.0.1:{server.server_port}/', '--project', entry,
            ], cwd=report.parent, timeout=195)
        finally:
            server.shutdown()
            thread.join()
    smoke = read(report) if report.exists() else {}
    check(proc.returncode == 0 and smoke.get('ok') and result.get('ok'),
          (proc.returncode, smoke, result.get('error'), result.get('stack')))
    check(Path(result['project']).samefile(entry), '运行的不是目标工程副本')
    return result


def verify_record(entry, result, kind, library_sha):
    """逐点比对 WebView2 收到的通道与本次新生成的 P4 记录。"""
    data = result[kind]
    folder = Path(data['recordPath']).resolve()
    check(folder.parent == entry.parent / '.ddea_runs', f'{kind} 记录不在本次工程中')
    manifest = read(folder / 'manifest.json')
    waves = read(folder / 'waves.json')
    replay = kind == 'shortWindow'
    check(manifest['format'] == 'ddea.l2/1' and manifest['runId'] == data['runId']
          and manifest['ok'] and manifest['status'] == 'completed' and manifest['openLoop'] == replay,
          f'{kind} 终态清单不匹配')
    process = data['process']
    check(manifest['solver'] == waves['solver'] == data['solver'] and data['solver'].startswith('ngspice-')
          and all(manifest['process'][key] == waves['process'][key] == process[key]
                  for key in ('pid', 'netlistSha256', 'librarySha256', 'exitCode', 'interrupted'))
          and process['pid'] > 0 and process['exitCode'] == 0 and process['interrupted'] is None
          and process['librarySha256'].lower() == library_sha,
          f'{kind} 未使用指定的 ngspice 成功求解')
    model = manifest['model']
    check(model == data['model'] and model['subcircuit'] == 'CSD18543Q3A' and model['origin'] == 'TI SLPM286'
          and model['sha256'].lower() == TI_MODEL_SHA and model['calibration'] == 'unverified',
          f'{kind} 默认器件型号、原厂来源、原件摘要或校准状态错误')
    keys = ['vdsV', 'idsA', 'vgsV']
    if replay:
        keys += ['iLA', 'voutV']
        source = manifest['replay']['source']
        l1 = read(entry.parent / '.ddea_runs' / result['autoRunId'] / 'manifest.json')
        check(source['runId'] == l1['runId'] == result['autoRunId'] and source['digest'] == l1['digest']
              and manifest['initialization']['preRunVerified'], '短窗未使用本次自动运行的 L1 初态与门极')
    keys.append('vswV')
    check(manifest['diff']['probes']['Vsw'] == 'SW-0' and waves['units']['vswV'] == 'V'
          and int(data['canvas']['trackCount']) == len(keys), f'{kind} 的 Vsw 探针、单位或轨道数不符')
    count = manifest['samples']
    check(count == data['samples'] and count > 2, f'{kind} 采样点数无效')
    for key in ['timeS', *keys]:
        actual, expected = data['waves'][key], waves[key]
        check(len(actual) == len(expected) == count and all(
            math.isclose(a, b, rel_tol=1e-14) for a, b in zip(actual, expected)
        ), f'{kind} 的 {key} 与求解记录不符')
    check(max(waves['vswV']) > min(waves['vswV']) and waves['vswV'] != waves['vdsV'],
          f'{kind} 的 Vsw 无变化或错误地复制了 Vds')
    check(math.isclose(max(waves['vdsV']), data['metrics']['vdsPeakV'], rel_tol=1e-14),
          f'{kind} 的 Vds 峰值与采样不符')
    if not replay:
        for key in ('eOnJ', 'eOffJ'):
            check(math.isclose(manifest['metrics'][key], data['metrics'][key], rel_tol=1e-14),
                  f'双脉冲 {key} 与记录不符')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--bundle', type=Path, help='使用解压包中的宿主、界面和工程')
    parser.add_argument('-v', '--verbose', action='store_true', help='打印求解摘要')
    args = parser.parse_args()
    if args.bundle:
        bundle = args.bundle.resolve()
        host, ui, case = bundle / 'DDEAsim.exe', bundle / 'ui', bundle / CASE
    else:
        host = Path(os.getenv('DDEA_DESKTOP_HOST', ROOT / 'target/release/desktop_host.exe')).resolve()
        ui, case = ROOT / 'ui/packages/workbench/dist', ROOT / 'tests/app' / CASE
    library = os.getenv('DDEA_NGSPICE')
    digest = os.getenv('DDEA_NGSPICE_SHA256')
    check(bool(library) == bool(digest), '外部 ngspice 路径和授权摘要必须同时指定')
    dll = Path(library) if library else host.parent / 'runtime/ngspice/ngspice.dll'
    check(dll.is_absolute() and dll.is_file(), '请指定已授权的 ngspice 绝对路径和摘要，或提供包内本机运行库')
    # 仅核对证据，不自动将本机计算的摘要作为授权传给宿主。
    library_sha = hashlib.sha256(dll.read_bytes()).hexdigest()
    check(not digest or digest.lower() == library_sha, '外部 ngspice 与授权摘要不符')
    output = os.getenv('DDEA_DIAGRAM_DIR')
    with tempfile.TemporaryDirectory() as work:
        folder = Path(work).resolve() / case.name
        shutil.copytree(case, folder, ignore=shutil.ignore_patterns('.ddea_runs'))
        entry = folder / 'buck_coupled.ddec'
        result = exercise(host, ui, entry, bool(output))
        for kind in ('shortWindow', 'dpt'):
            verify_record(entry, result, kind, library_sha)
            if args.verbose:
                data = result[kind]
                sw = data['waves']['vswV']
                print('开环短窗' if kind == 'shortWindow' else '双脉冲', data['solver'], data['model']['subcircuit'],
                      data['model']['origin'], '未经实物校准', data['samples'], '点',
                      f'Vsw 谷值 {min(sw):.3f} V，峰值 {max(sw):.3f} V', data['canvas'], data['metrics'])
        if output:
            target = Path(output)
            target.mkdir(parents=True, exist_ok=True)
            for kind, name in [('shortWindow', 'l2-short-window.png'), ('dpt', 'l2-dpt.png')]:
                (target / name).write_bytes(base64.b64decode(result[kind]['png'], validate=True))
    print(f"三档仿真通过：L0 波特图 {result['points']} 点，L1 2001 点，L2 默认 TI 器件短窗、双脉冲、Vsw 逐点核对和无效卡拒绝。")


if __name__ == '__main__':
    main()

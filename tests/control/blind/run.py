"""冻结包的独立盲测。编辑只经过 WebView2 界面。"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import time

from reference import report

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[2]
BASE = REPO / 'target/acceptance'
PKG = BASE / 'control-U9-candidate-267031631/pilotpackage'
OUT = BASE / 'uc31-agent-independent'
SHA = '7907fb92c1d529691fcecff2ba708a247cc2fe64f0262557e0d8683b1fd24956'
sys.path.insert(0, str(REPO / 'crates/desktop/tests'))


def write(path, data):
    path.write_text(json.dumps(data, ensure_ascii=False, indent=2), encoding='utf8')


def digest(path):
    with path.open('rb') as f:
        return hashlib.file_digest(f, 'sha256').hexdigest()


def fingerprint(label):
    recorded = json.loads((PKG / 'freeze.json').read_text(encoding='utf-8-sig'))
    actual = {p.relative_to(APP).as_posix(): digest(p) for p in APP.rglob('*') if p.is_file()}
    expected = recorded['files']
    diff = [k for k in sorted(set(expected) | set(actual)) if actual.get(k) != expected.get(k)]
    summary = dict(zip=digest(PKG / 'DDEAsim-win-x64.zip'), count=len(actual), differences=diff,
                   manifest=digest(PKG / 'freeze.json'), spec=digest(HERE / '盲测规格.md'), ts=time.time())
    OUT.mkdir(exist_ok=True, parents=True)
    write(OUT / (label + '.json'), summary)
    print(summary)
    if diff or summary['zip'] != recorded['sha256'] or summary['zip'] != SHA:
        raise ValueError('冻结包指纹不一致。')


def perform(folder, action, entry=None):
    os.environ['DDEA_DESKTOP_HOST'] = str(APP / 'DDEAsim.exe')
    from webview2_g2 import exercise
    folder.mkdir(parents=True, exist_ok=True)
    os.environ['TEMP'] = os.environ['TMP'] = str(OUT)
    os.environ['DDEA_SMOKE_SAVE_CONTROL'] = 'unit.ddea'
    os.environ['DDEA_SMOKE_SAVE_CIRCUIT'] = 'plant.ddec'
    source = (REPO / 'tests/topology/blind/driver.js').read_text(encoding='utf8')
    source = source.replace('await wait(() => rendered && log.loads.length && canvas()?.dataset.ports',
                            'await wait(() => rendered && test("new-model-btn")')
    code = (HERE / 'control.js').read_text(encoding='utf8')
    driver = folder / f'{action}.js'
    code = code.replace('__ACTION__', action).replace('__CASE__', folder.name)
    if action == 'circuit':
        code = code.replace('__FILE__', json.dumps((folder / 'unit.ddea').read_text(encoding='utf8')))
    else:
        code = code.replace('__FILE__', 'null')
    driver.write_text(source.replace('/* 执行盲测动作 */', code), encoding='utf8')
    os.chdir(folder)
    response, _ = exercise(entry or (folder / 'start'), demo=entry is None, driver=driver, ui_dir=APP / 'ui')
    write(folder / f'{action}.json', response)
    if action == 'blank':
        if 'blank' not in response:
            raise ValueError('未取得界面下载的起始画布。')
        blank = json.loads(response['blank'])
        if any(blank.get(name) for name in ('components', 'instances', 'connections', 'ports')):
            raise ValueError('起始画布不为空。')
        (OUT / 'empty.ddea').write_text(response['blank'], encoding='utf8')
    print(folder.name, action, response.get('failure', '完成'), response.get('reason'), response.get('outDir'), flush=True)
    return response


def command(folder, operation, *args):
    proc = subprocess.run([CLI, operation, *args], cwd=folder, capture_output=True, timeout=40)
    output = dict(status=proc.returncode, stdout=proc.stdout.decode('utf8'), stderr=proc.stderr.decode('utf8'))
    write(folder / (operation + '.json'), output)
    print(folder.name, operation, proc.returncode, flush=True)
    return output


def test_case(folder):
    for action in ('template', 'circuit', 'reopen'):
        if action == 'circuit' and not (folder / 'unit.ddea').is_file():
            print('未能保存模板。')
            return
        if action == 'reopen' and not (folder / 'plant.ddec').is_file():
            print('未能保存工程。')
            return
        entry = folder / 'plant.ddec' if action == 'reopen' else empty(folder)
        result = perform(folder, action, entry)
        if 'failure' in result:
            return
        if action == 'reopen':
            command(folder, 'validate', entry)
            if result.get('outDir'):
                command(folder, 'replay', result['outDir'], '--out', folder / 'cli')


def empty(folder):
    folder.mkdir(exist_ok=True, parents=True)
    path = folder / 'start.ddea'
    path.write_bytes((OUT / 'empty.ddea').read_bytes())
    return path


def full():
    global OUT
    OUT = OUT / time.strftime('run-%Y%m%d-%H%M%S')
    OUT.mkdir(parents=True)
    print(OUT, flush=True)
    fingerprint('before')
    try:
        perform(OUT / 'blank', 'blank')
        for case in ('mountain', 'cedar', 'turquoise', 'maple', 'copper'):
            test_case(OUT / case)
    finally:
        fingerprint('after')
    if not report(OUT):
        raise SystemExit('盲测结果未通过，请检查证据目录中的 audit.json。')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description='对冻结的分发包执行 UC31 独立代理盲测或同组回归。')
    parser.add_argument('mode', choices=['full', 'verify'])
    parser.add_argument('--package', type=Path, default=PKG, help='含 freeze.json 和 ZIP 的目录')
    parser.add_argument('--sha256', default=SHA, help='预期的 ZIP 指纹')
    parser.add_argument('--out', type=Path, default=OUT, help='证据目录，完整运行时另建时间戳子目录')
    args = parser.parse_args()
    PKG, SHA, OUT = args.package.resolve(), args.sha256.lower(), args.out.resolve()
    APP, CLI = PKG / 'DDEAsim-win-x64', PKG / 'DDEAsim-win-x64/runtime/ddea.exe'
    if not OUT.is_relative_to(BASE) or OUT == BASE or OUT.is_relative_to(PKG):
        raise ValueError('请在 target/acceptance 下为证据单独指定目录，避开冻结包。')
    if args.mode == 'full':
        full()
    else:
        fingerprint('verify-' + time.strftime('%Y%m%d-%H%M%S'))

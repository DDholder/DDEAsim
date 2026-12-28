"""通用 L1 软件验收。各项保存实际证据，缺失的必测项不会变成通过。"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile

from topology_candidate import CATALOG, DIST, ROOT, freeze, identity
from topology_scale import measure
import topology_sweep

STAGES = [
    [1, 2, 17], [2, 3, 4, 13], [4, 5, 6, 7, 14], [8, 9, 14],
    [1, 10, 11, 14, 15], [11, 12], [3, 13, 14, 15], [14, 15, 16, 17], list(range(1, 19))
]
TESTS = {
    1: ['q01_q10', 'q01_parallel', 'migrated_pi'], 2: ['inventory_legacy_projects'],
    3: ['q03_q13', 'q03_isolated'], 4: ['q04_and_q13', 'storage_constraints'],
    5: ['q05_divider', 'divider_polarity'], 6: ['q06_rc', 'q06_lc', 'q06_linear'],
    7: ['q07_bridge', 'divider_polarity'], 8: ['commutation', 'q08_q09'],
    9: ['q09_phase', 'q09_fault', 'q08_q09', 'q09_rectifier'], 10: ['q10_kcl', 'migrated_pi'],
    11: ['q11_feedback','q11_array'], 12: ['q12_affine', 'q12_coupled'],
    13: ['q03_q13', 'q04_and_q13', 'circuit_execution_profile'],
    14: ['q14_worker', 'q14_inconsistent', 'circuit_verified_prefix'],
    15: ['q15_wired_pi_pwm_input_series_and_variable_load_match_reference'],
}
DESKTOP = {1: 'test_v06_existing_branch', 5: 'test_blank_rc', 14: 'test_paused_edit', 15: 'test_v06_migrate'}
PENDING = '待验证'
PASS = '已通过'
FAILED = '未通过'


def read(path):
    return json.loads(path.read_bytes())


def write(path, data):
    path.write_text(json.dumps(data, indent=2, ensure_ascii=False), encoding='utf8')


def invoke(folder, key, args, expected=0):
    print(f'执行 {key}', flush=True)
    runtime = folder / 'candidate'
    env = dict(os.environ, PYTHONUTF8='1', DDEA_DESKTOP_HOST=str(runtime / 'release/desktop_host.exe'),
               DDEA_TOPOLOGY_UI=str(runtime / 'ui'), DDEA_TOPOLOGY_EVIDENCE=str(folder / 'editor'))
    if key == 'pfc':
        env['CARGO_TARGET_DIR'] = str(runtime)
    result = subprocess.run(args, cwd=ROOT, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                            timeout=1200, env=env)
    (folder / (key + '.log')).write_bytes(result.stdout)
    if result.returncode != expected:
        raise RuntimeError(f'{key} 失败，退出码 {result.returncode}，期望 {expected}')
    return result.stdout.decode('utf8', errors='replace')


def blind(path, candidate):
    data = read(path)
    if data.get('candidate') != candidate:
        raise ValueError('盲测报告与当前候选指纹不匹配。')
    cases = data['cases']
    if len({c['id'] for c in cases}) != len(cases):
        raise ValueError('盲测案例重复。')
    for c in cases:
        file = (path.parent / c['evidence']).resolve()
        if not file.is_relative_to(path.parent.resolve()) or not file.is_file() or not file.stat().st_size:
            raise ValueError('缺少盲测原始证据。')
        raw = read(file)
        if (raw.get('candidate') != candidate or raw.get('case', {}).get('id') != c['id']
                or raw['case']['valid'] is not c['valid'] or raw['case']['coverage'] != c['coverage']
                or raw.get('ok') is not True or c['ok'] is not True):
            raise ValueError('存在未通过的盲测。')
        if c['valid'] is True:
            project = file.parent / 'boot/blind.ddec'
            replay = read(file.parent / 'replay.json')
            if (raw.get('saved') != hashlib.sha256(project.read_bytes()).hexdigest()
                    or raw.get('replay') is not True or replay.get('match') is not True
                    or replay.get('simulated') is not True):
                raise ValueError('盲测工程、记录或重放不一致。')
    coverage = {k for c in cases if c['valid'] is True for k in c['coverage']}
    if (sum(c['valid'] is True for c in cases) < 10 or sum(c['valid'] is False for c in cases) < 5
            or not {'multi-node', 'bridge', 'pwm', 'multirate', 'hierarchy'} <= coverage):
        raise ValueError('盲测的样本数量或覆盖范围不足。')
    return str(path.resolve())


def sweep(folder):
    channel = 'V["tap","0"]'
    d = dict(schemaVersion='1.0', interfaceVersion='1.0', projectId='sweep', kind='circuit', ports=[],
             components=[dict(id='s', type='Voltage', p='top', n='0', value=12),
                         dict(id='a', type='R', p='top', n='tap', value=1000),
                         dict(id='b', type='R', p='tap', n='0', value=2000)],
             experiment=dict(wiringVersion=2, workload=dict(kind='circuit-l1'), endTime=1e-4, samplePeriod=1e-5,
                             measurementPlan=dict(version=1, analysis=False, channels=[channel])))
    entry = folder / 'divider.ddec'
    write(entry, d)
    topology_sweep.EXE = folder / 'candidate/release/ddea.exe'
    rows = topology_sweep.scan(entry, folder / 'scan', 'b', [2000, 1000, 500], channel)
    if read(entry) != d or any(not abs(row[k] - x) <= 1e-9 for row, x in zip(rows, (8, 6, 4), strict=True)
                               for k in ('minimum', 'maximum', 'last')):
        raise ValueError('电阻扫描结果与解析值不一致，或原件发生变化。')
    legacy = folder / 'legacy.ddec'
    old = read(entry)
    del old['experiment']['wiringVersion']
    write(legacy, old)
    original = legacy.read_bytes()
    output = folder / 'legacy-run'
    for op, opts in [('compile', ['--target', 'L1', '--explain']), ('run', ['--out', output])]:
        result = json.loads(invoke(folder, 'legacy-' + op, [topology_sweep.EXE, op, legacy, *opts], expected=2))
        if (result.get('ok') is not False or result['diagnostics'][0]['code'] != 'circuit.wiring_version'
                or legacy.read_bytes() != original or output.exists()):
            raise ValueError('旧版电路未在执行前被正确拒绝，或原件发生变化。')
    return 'scan/comparison.json'


def wired(folder):
    """仅复核新版公开接线入口，报告不能用于全量验收的证据复用。"""
    report = dict(ok=False, scope='新版接线拓扑专项，不计入 T0 至 T8 验收')
    runtime = folder / 'candidate'
    try:
        freeze(runtime)
        report.update(read(runtime / 'candidate.json'))
        log = invoke(folder, 'rust', ['cargo', 'test', '--release', '--locked', '-p', 'ddea-cli',
                                      '--test', 'topology'])
        for name in ('q01_q10_rejects_legacy', 'q05_divider', 'q03_q13_shared_rc', 'q08_q09', *TESTS[15]):
            if not re.search(r'test ' + name + r'\w* \.\.\. ok', log):
                raise ValueError(f'未找到接线测试结果 {name}。')
        report['sweep'] = sweep(folder)
        if identity(runtime / 'release', runtime / 'ui', runtime / 'capabilities.json')['candidate'] != report['candidate']:
            raise ValueError('验收过程中候选文件发生变化。')
        report['ok'] = True
    except Exception as ex:
        report['error'] = str(ex)
        print(f'拓扑接线专项失败，{ex}', file=sys.stderr)
    write(folder / 'report.json', report)
    return 0 if report['ok'] else 1


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument('--g2', type=Path, help='当前候选的 G2 报告路径')
    ap.add_argument('--blind', type=Path, help='独立测试者提供的盲测报告')
    ap.add_argument('--reuse', type=Path, help='复核本工具上轮的同指纹证据，只追加独立报告')
    ap.add_argument('--frozen', type=Path, help='由 topology_candidate.py 冻结的程序目录')
    ap.add_argument('--wired', action='store_true', help='单独复核新版接线 CLI、参数扫描和重放')
    args = ap.parse_args()
    base = ROOT / 'target/acceptance'
    base.mkdir(parents=True, exist_ok=True)
    if args.wired:
        if args.g2 or args.blind or args.reuse or args.frozen:
            ap.error('接线专项不能与全量验收参数混用。')
        folder = Path(tempfile.mkdtemp(prefix='topology-wired-', dir=base))
        print('拓扑接线专项目录', folder, flush=True)
        return wired(folder)
    folder = Path(tempfile.mkdtemp(prefix='topology-', dir=base))
    runtime = folder / 'candidate'
    print('拓扑验收目录', folder, flush=True)
    checks = {f'Q{n:02}': {'status': PENDING, 'evidence': []} for n in range(1, 19)}
    report = dict(ok=False, baseline='7e1e793', checks=checks, stages={}, errors={})
    def execute(label, indices, fn):
        try:
            detail = fn()
            for n in indices:
                row = checks[f'Q{n:02}']
                row['evidence'].append(detail or label)
                if row['status'] != FAILED:
                    row['status'] = PASS
        except Exception as ex:
            report['errors'][label] = str(ex)
            print(f'{label} 未通过，{ex}', flush=True)
            for n in indices:
                checks[f'Q{n:02}']['status'] = FAILED
    py = [sys.executable, '-B']
    def run_tests():
        log = invoke(folder, 'rust', ['cargo', 'test', '--release', '--locked', '-p', 'ddea-compiler',
                      '-p', 'ddea-cli', '-p', 'ddea-record', '--test', 'circuit', '--test', 'dynamics',
                      '--test', 'topology', '--test', 'variants', '--test', 'topology_inventory', '--', '--nocapture'])
        for n, names in TESTS.items():
            if any(not re.search(r'test ' + name + r'\w* \.\.\. ok', log) for name in names):
                raise ValueError(f'Q{n:02} 未执行规定的 Rust 测试。')
        return 'rust.log'
    def inventory():
        invoke(folder, 'inventory', py + ['tools/verify_topology_inventory.py', '--release', '--out', folder / 'inventory.json'])
        if not read(folder / 'inventory.json')['ok']:
            raise ValueError('存量盘点未通过。')
        return 'inventory.json'
    def desktop():
        log = invoke(folder, 'desktop', py + ['crates/desktop/tests/webview2_topology.py', '-v'])
        if not log.strip().endswith('OK') or any(name not in log for name in DESKTOP.values()):
            raise ValueError('桌面验收覆盖不足。')
        return 'desktop.log'
    def web(suite, case):
        log = invoke(folder, suite, py + [f'crates/desktop/tests/webview2_{suite}.py', '-v'])
        if not log.strip().endswith('OK') or case not in log:
            raise ValueError(f'{suite} 桌面验收覆盖不足。')
        return suite + '.log'
    def special():
        g2 = read(args.g2)
        if not g2['ok'] or not all(report['files'][k] == v for k, v in g2['binaries'].items()
                                   if k in report['files']) or not all(
                k in g2['binaries'] for k in ('desktop_host.exe', 'ddea.exe', 'ddea_worker.exe')):
            raise ValueError('G2 未通过或程序版本不一致。')
        invoke(folder, 'pfc', py + ['tools/verify_g3.py', '--pfc-only'])
        log = invoke(folder, 'a4', py + ['crates/desktop/tests/webview2_a4.py', '-v'])
        if not log.strip().endswith('OK') or any(tag not in log for tag in ('v09', 'v10', 'v11', 'v04')):
            raise ValueError('专用路径回归不完整。')
        return str(args.g2.resolve())
    def scale():
        measure(folder)
        return 'scale.json'
    try:
        # Cargo 测试会临时重新链接产品程序。所有桌面、扫描与重放均使用独立冻结的文件。
        if args.frozen:
            import shutil
            shutil.copytree(args.frozen, runtime)
        else:
            freeze(runtime)
        def frozen_identity():
            return identity(runtime / 'release', runtime / 'ui', runtime / 'capabilities.json')
        report.update(frozen_identity())
        if (report['candidate'] != read(runtime / 'candidate.json')['candidate'] or
                identity(runtime / 'release', DIST, CATALOG) != frozen_identity()):
            raise ValueError('当前工作台、能力目录或程序文件不匹配冻结指纹。')
        report['head'] = subprocess.check_output(['git','rev-parse','HEAD'],cwd=ROOT,text=True).strip()
        report['catalog'] = read(CATALOG)
        changes = subprocess.check_output(['git','diff','--binary','HEAD'],cwd=ROOT)
        (folder / 'changes.patch').write_bytes(changes)
        names = subprocess.check_output(['git','ls-files','-z','-o','--exclude-standard'], cwd=ROOT).decode().split('\0')
        report['untracked'] = {n: hashlib.sha256((ROOT / n).read_bytes()).hexdigest() for n in names if n and (ROOT / n).is_file()}
        if args.reuse:
            previous = read(args.reuse)
            if previous['candidate'] != report['candidate'] or previous['errors']:
                raise ValueError('原始报告存在失败，或候选指纹不匹配。')
            report['previous'] = str(args.reuse.resolve())
            for key in checks:
                if key != 'Q18':
                    checks[key] = previous['checks'][key]
        else:
            execute('rust', TESTS, run_tests)
            execute('inventory', [1, 2], inventory)
            # 测试依赖有时会触发 Cargo 重新链接产品程序。恢复正式发布版再验证桌面与记录。
            invoke(folder, 'release', ['cargo','build','--release','--workspace','--locked'])
            execute('desktop', DESKTOP, desktop)
            execute('divider', [5], lambda: web('divider', 'test_blank_divider'))
            execute('hierarchy', [3, 13], lambda: web('hierarchy', 'test_continuous_template'))
            execute('scan', [5, 17], lambda: sweep(folder))
            invoke(folder, 'scale-build', ['cargo','build','--release','--locked','-p','ddea-compiler','--example','topology_scale'])
            execute('scale', [17], scale)
        if args.g2:
            execute('special', [16], special)
        if args.blind:
            execute('blind', [18], lambda: blind(args.blind, report['candidate']))
        if frozen_identity()['candidate'] != report['candidate'] or identity(runtime / 'release', DIST, CATALOG) != frozen_identity():
            raise ValueError('验收过程中程序发生变化，须对同一候选重新验收。')
        report['ok'] = all(c['status'] == PASS for c in checks.values()) and not report['errors']
    except Exception as ex:
        report['errors']['gate'] = str(ex)
    finally:
        for i, group in enumerate(STAGES):
            rows = [checks[f'Q{n:02}']['status'] for n in group]
            report['stages'][f'T{i}'] = FAILED if FAILED in rows else PENDING if PENDING in rows else PASS
        write(folder / 'report.json', report)
        print(json.dumps({k: report[k] for k in ['ok','stages','errors']}, ensure_ascii=False))
    return 0 if report['ok'] else 1


if __name__ == '__main__':
    raise SystemExit(main())

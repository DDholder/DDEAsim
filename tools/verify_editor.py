"""E01 元件库操作和 E13 桌面交互对照与旧版回退演练。先分别构建两个工作台，运行时只操作临时工程副本。"""

import argparse
from datetime import datetime, timezone
import hashlib
import json
import math
from pathlib import Path
import platform
import shutil
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / 'crates/desktop/tests'))
from webview2_g2 import CASE, HOST, UI, exercise, read

DRIVER = Path(__file__).with_suffix('.js')
BASELINE = ROOT / 'target/editor-baseline-72b4d54/ui/packages/workbench/dist'
OUTPUT = ROOT / 'target/editor-verification/rollback.json'


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def tree(folder):
    return {p.relative_to(folder).as_posix(): digest(p) for p in sorted(folder.rglob('*'))
            if p.is_file() and '.ddea_runs' not in p.parts}


def prepare(folder, count):
    shutil.copytree(CASE, folder, ignore=shutil.ignore_patterns('.ddea_runs'))
    entry = folder / 'buck_coupled.ddec'
    doc = read(entry)
    # 固定同一视口，消除初次自适应时标准表计与旧边界端口尺寸不同造成的缩放差。
    doc['view']['viewport'] = dict(zoom=0.24 if count else 0.8, panX=16, panY=16)
    if count:
        layout = doc['view'].setdefault('components', {})
        for i in range(count):
            name = f'Branch{i + 1:02d}'
            doc['components'].append(dict(id=name, type='R', value=120, p='out', n='0'))
            layout[name] = dict(x=1000 + 110 * i, y=180, rotation=90)
    entry.write_text(json.dumps(doc, ensure_ascii=False), encoding='utf8')
    return entry


def run(entry, bundle, mode):
    result, _ = exercise(entry, editor=mode, ui_dir=bundle, driver=DRIVER)
    if mode in ('candidate', 'baseline'):
        result['p95Ms'] = {}
        for operation in ['drag', 'connect', 'undo']:
            samples = result['samples'][operation]
            if len(samples) < 20 or not all(math.isfinite(x) and x >= 0 for x in samples):
                raise AssertionError(f'{operation} 的有效测量次数不足。')
            result['p95Ms'][operation] = round(sorted(samples)[math.ceil(len(samples) * .95) - 1], 3)
        if not result['heapPeak']:
            raise AssertionError('当前 WebView2 未提供 JS 堆采样，无法判定。')
    return result


def check_ports(result, count, legacy, added=None):
    # 旧版每个边界信号都有两个可点击位置。新版直接显示电压表的三个端口。
    ports = {name: ['p', 'n'] for name in ['Vin', 'D1', 'L1', 'C1']}
    ports.update({f'Branch{i + 1:02d}': ['p', 'n'] for i in range(count)})
    ports.update(Q1=['p', 'n', 'drive'], load=['p', 'n', 'resistance'], Step_load=['out'],
                 ctrl_pi=['vout', 'duty'])
    ports['BuckPWM' if legacy else 'PWM_1'] = ['in', 'out', 'ref']
    if legacy:
        ports['self'] = ['vout', 'vout', 'duty', 'duty']
    else:
        ports['MeasurementProbe_1'] = ['p', 'n', 'out']
    if added:
        ports[added] = ['p', 'n']
    expected = sorted([owner, pin] for owner, pins in ports.items() for pin in pins)
    geometry = result['geometry']
    if (geometry['components'] != count + 6 + int(bool(added)) or geometry['ports'] != len(expected)
            or sorted(result['portContract']) != expected):
        raise AssertionError(('画布端口与预期接线不符', result['portContract'], expected))
    return {key: value for key, value in geometry.items() if key != 'ports'}


def compare(baseline, count):
    with tempfile.TemporaryDirectory(prefix='ddea-e13-') as work:
        folder = Path(work)
        original = prepare(folder / 'before', count)
        edited = prepare(folder / 'after', count)
        initial = digest(original)
        if initial != digest(edited):
            raise AssertionError('对照组输入不一致。')
        before = run(original, baseline, 'baseline')
        if initial != digest(original):
            raise AssertionError('只读对照过程修改了输入。')
        after = run(edited, UI, 'candidate')
        if (check_ports(before, count, True) != check_ports(after, count, False)
                or before['heapSamples'] != after['heapSamples']):
            raise AssertionError(('画布或运行环境不一致', before['geometry'], after['geometry']))
        copy = edited.with_suffix('.circuit-l1.ddec')
        if (digest(edited) != initial or Path(after['savedPath']).resolve() != copy.resolve()
                or not copy.is_file() or copy.is_symlink()):
            raise AssertionError('迁移未在原文件旁另存独立电路，或原工程已改变。')
        saved = read(copy)
        if saved['experiment']['workload']['kind'] != 'circuit-l1' or not saved['view'].get('controllerWiring'):
            raise AssertionError('迁移副本缺少通用电路标识或实际控制器接线。')
        branch = [c for c in saved['components'] if c['id'] == after['id']]
        if branch != [dict(id=after['id'], type='R', value=10, p='out', n='0')]:
            raise AssertionError(('新版本未实际写入两端接线', branch))
        saved_digest = digest(copy)
        reopened = run(copy, UI, 'reopen')
        check_ports(reopened, count, False, after['id'])
        if reopened['id'] != after['id'] or saved_digest != digest(copy) or digest(edited) != initial:
            raise AssertionError('新版重开时支路标识错误，或改变了保存文件或原件。')
        # 72b4d54 仅为旧格式展开支路接点。回退入口是迁移时保留的原件。
        rollback = run(edited, baseline, 'rollback-original')
        if (check_ports(rollback, count, True) != check_ports(before, count, True)
                or saved_digest != digest(copy) or digest(edited) != initial):
            raise AssertionError('旧版未按原图恢复，或改变了原件或副本。')
        return dict(extraBranches=count, inputSha256=initial, savedSha256=saved_digest,
                    baseline=before, candidate=after, reopened=reopened, rollback=rollback, rollbackUnchanged=True)


def verify_catalog():
    result = {}
    with tempfile.TemporaryDirectory(prefix='ddea-e01-') as work:
        entry = prepare(Path(work) / 'fixture', 0)
        for kind in ('circuit', 'control'):
            click, drag = [exercise(entry, editor=f'catalog-{kind}-{gesture}', driver=DRIVER)[0]
                           for gesture in ('click', 'drag')]
            if click != drag or click['kind'] != kind:
                raise AssertionError(('点击与拖放结果不一致', kind, click, drag))
            expected = 29 if kind == 'circuit' else 25
            if (len(click['types']) != expected or len(set(click['types'])) != expected
                    or [p['type'] for p in click['parts']] != click['types']):
                raise AssertionError(('放置元件与目录不一致', kind, click))
            if {key for key, pin in click['ports']} != {p['id'] for p in click['parts']}:
                raise AssertionError(('元件端口归属异常', kind, click))
            result[kind] = click
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--baseline', type=Path, default=BASELINE, help='基线工作台生产包目录')
    parser.add_argument('--output', type=Path, default=OUTPUT, help='输出 JSON 文件')
    args = parser.parse_args()
    if not all(path.is_file() for path in [HOST, DRIVER, UI / 'index.html', args.baseline / 'index.html']):
        parser.error('缺少宿主、测试驱动、基线或当前工作台生产包。')
    if args.baseline.samefile(UI):
        parser.error('请分别指定旧版和当前工作台。')
    fixtures = tree(CASE)
    bundles = {name: tree(folder) for name, folder in [('baseline', args.baseline), ('candidate', UI)]}
    report = dict(startedUtc=datetime.now(timezone.utc).isoformat(), platform=platform.platform(),
                  hostSha256=digest(HOST), bundles=bundles, driverSha256=digest(DRIVER),
                  method='每项预热 3 次，再记录 20 次。按最近秩计算 P95。拖动从按下、接线从选好端子后的落点、撤销从点击开始，'
                         '均截至原理图目标状态完成 Canvas2D 绘图，不含 GPU 呈现。JS 堆峰值为操作后采样的最大值，受浏览器采样粒度影响。',
                  catalog=verify_catalog(), cases=[])
    for count in (0, 24):
        case = compare(args.baseline, count)
        report['cases'].append(case)
        print('附加支路', count, '基线 P95（ms）', case['baseline']['p95Ms'],
              '新版本 P95（ms）', case['candidate']['p95Ms'], flush=True)
    if fixtures != tree(CASE):
        raise AssertionError('原始夹具已变化，丢弃本次结果。')
    if report['hostSha256'] != digest(HOST) or bundles != dict(baseline=tree(args.baseline), candidate=tree(UI)):
        raise AssertionError('宿主或工作台生产包在运行中被替换，丢弃本次结果。')
    report.update(originalsUnchanged=True, rollbackPassed=True,
                  rollbackScope='新版重开通用电路副本并恢复两端接点。旧版回退到保留的原件，未验证旧版读取新版格式。',
                  performancePolicy='report-only', performanceAccepted=None)
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(json.dumps(report, ensure_ascii=False, indent=2) + '\n', encoding='utf8')
    print('新版重开副本、旧版回退原件通过。性能仅报告同机实测对照，暂不设通过线。', args.output)


if __name__ == '__main__':
    if not sys.stdout.isatty():
        sys.stdout.reconfigure(encoding='utf8')
    main()

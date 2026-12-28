"""UC32 复核。读取两个真实工作台运行目录，用同包 CLI 重放并与离线检查逐帧比对。"""
import argparse
import json
import os
from pathlib import Path
import sys
import tempfile

# Python -I 模式只从本脚本所在目录加载随包核验工具，受测记录放到其他目录。
sys.path.insert(0, str(Path(__file__).resolve().parent))
from control_portable_check import check, extract, launch, layout, read, record, sha, tree, write


def first_delta(left, right, pointer=''):
    if type(left) is type(right):
        if isinstance(left, (dict, list)):
            a = left if isinstance(left, dict) else dict(enumerate(left))
            b = right if isinstance(right, dict) else dict(enumerate(right))
            for key in dict.fromkeys((*a, *b)):
                child = pointer + '/' + str(key).replace('~', '~0').replace('/', '~1')
                if key not in a or key not in b:
                    return dict(field=child, missing='参考' if key not in a else '实测')
                delta = first_delta(a[key], b[key], child)
                if delta:
                    return delta
            return None
        if left == right:
            return None
    return dict(field=pointer, reference=left, actual=right)


def frames(folder):
    waves = folder / 'waves'
    for i in range(1, len(list(waves.glob('*.index.json'))) + 1):
        yield from read(waves / f'{i}.json')['frames']


def register(seen, folder, reply=None, *, replay=False):
    manifest = read(folder / 'manifest.json')
    identity = manifest['runId']
    check(isinstance(identity, str) and identity and identity.strip() == identity and identity not in seen,
          f'{folder.name} 运行编号无效或重复。')
    worker = manifest['worker']
    check(manifest['simulated'] is True and manifest['recordComplete'] is True
          and all(type(manifest[k]) is int for k in ('D', 'S')) and type(worker['pid']) is int,
          f'{folder.name} 清单中的完成状态或计数字段类型错误。')
    if reply is not None:
        expected = {k: manifest[k] for k in ('runId', 'D', 'S', 'digest', 'executor', 'simulated')}
        expected.update({k: worker[k] for k in ('planDigest', 'channels', 'workload')})
        expected['ok'] = True
        if replay:
            expected['match'] = True
        delta = first_delta(expected, {k: reply[k] for k in expected if k in reply})
        if delta:
            raise ValueError(f"{folder.name} 命令行输出与清单不符，字段 {delta['field']}。")
    seen.add(identity)
    return identity


def compare(reference, candidate, row):
    def equal(a, b, pointer, number=None):
        # 逐项区分整数、布尔和浮点。常见的相同值先用序列化快速核对。
        if json.dumps(a, sort_keys=True, allow_nan=False) == json.dumps(b, sort_keys=True, allow_nan=False):
            return
        delta = first_delta(a, b, pointer)
        if delta:
            row['firstDifference'] = dict(frame=number, **delta)
            raise ValueError(f"第 {number} 帧首差 {delta['field']}" if number else f"首差 {delta['field']}")

    ref = read(reference / 'manifest.json')
    got = read(candidate / 'manifest.json')
    for key in ('engine', 'digest', 'status', 'simulated', 'recordComplete', 'D', 'S'):
        equal(ref[key], got[key], '/manifest/' + key)
    for key in ('planDigest', 'channels', 'samplePeriod', 'endTime'):
        equal(ref['worker'][key], got['worker'][key], '/worker/' + key)
    sequence = 0
    with (candidate / 'events.jsonl').open('rb') as events, (reference / 'events.jsonl').open('rb') as original:
        actual = frames(candidate)
        for frame in frames(reference):
            n = frame['s']
            equal(frame, next(actual, None), '/waves', n)
            for i, event in enumerate(frame['events']):
                full = dict(event, s=n, time=frame['time'], eventIndex=i, microstep=event.get('microstep', 0))
                line = events.readline()
                equal(full, json.loads(line) if line else None, f'/events/{i}', n)
                line = original.readline()
                equal(full, json.loads(line) if line else None, f'/reference/events/{i}', n)
                sequence += 1
        equal(None, next(actual, None), '/waves', ref['D'] + 1)
        check(not events.read(1) and not original.read(1), '事件文件有多余数据。')
    verified = record(candidate, {**got, 'planDigest': got['worker']['planDigest']})
    check(sequence == sum(verified['events'].values()), '事件数不符。')
    row.update(verified, runId=got['runId'], eventCount=sequence, firstDifference=None)
    return verified


def audit(archive, expected, evidence, circuit, control, out):
    for folder in (evidence, circuit, control):
        check(folder.is_dir() and not out.is_relative_to(folder), '请将新证据目录与既有记录分开。')
    out.mkdir(parents=True, exist_ok=False)
    report = dict(ok=False, sha256=expected, comparisons={},
                  scope='运行记录比对，入口来源、独立操作、干净环境及调试回退由现场另验')
    try:
        prior = read(evidence / 'report.json')
        check(prior['ok'] is True and prior['format'] == 'ddea.uc32/1' and
              prior['sha256'] == expected == prior['sha256Expected'] == sha(archive),
              '原始检查报告与本次指定的发布包不一致。')
        check(isinstance(prior['gui'], dict) and set(prior['gui']) == {'circuit', 'control'},
              '原始检查未覆盖两个桌面首屏。')
        check(not first_delta(prior['circuit'], prior['control']), '原始命令行双入口不一致。')
        seen = set()
        for label in ('circuit', 'control'):
            folder = evidence / label
            source = read(evidence / (label + '-run.out'))
            register(seen, folder, source)
            sheet = record(folder, source)
            check(not first_delta(sheet, {k: prior[label][k] for k in sheet}),
                  '参考记录与原始核对结果不符。')
            replayed = read(evidence / (label + '-repeat.out'))
            restored = evidence / (label + '-replay')
            register(seen, restored, replayed, replay=True)
            check(compare(folder, restored, {}) == sheet, '命令行参考重放记录已发生变化。')
        targets = {'circuit': circuit, 'control': control}
        before = {}
        for label, folder in targets.items():
            register(seen, folder)
            before[label] = tree(folder)
            item = report['comparisons'][label] = {}
            compare(evidence / label, folder, item)
        with tempfile.TemporaryDirectory(dir=out) as tmp:
            base = extract(archive, Path(tmp), expected)
            layout(base)
            files = read(evidence / 'files.json')
            check(files == tree(base), '程序内容与自动检查时不同。')
            env = {k: v for k, v in os.environ.items()
                   if not k.upper().startswith(('DDEA', 'WEBVIEW2_', 'CARGO_', 'RUST', 'NODE_'))}
            system = Path(os.environ['SystemRoot'])
            env.update(PATH=os.pathsep.join((str(system / 'System32'), str(system))), TEMP=tmp, TMP=tmp)
            for label, folder in targets.items():
                replay = out / (label + '-replay')
                launch(out, Path(tmp), env, label, base / 'runtime/ddea.exe', 'replay', folder, '--out', replay)
                data = read(out / (label + '.out'))
                item = report['comparisons'][label]
                item['replayRunId'] = register(seen, replay, data, replay=True)
                replay_row = {}
                try:
                    verified = compare(folder, replay, replay_row)
                except ValueError:
                    if replay_row.get('firstDifference'):
                        item['firstDifference'] = dict(replay_row['firstDifference'], stage='replay')
                    raise
                check(all(item[k] == v for k, v in verified.items()), '工作台重放轨迹与原记录不同。')
                item['replayed'] = True
            check(files == tree(base), '包内文件发生变化。')
        check(all(before[k] == tree(v) for k, v in targets.items()) and sha(archive) == expected,
              '核对过程中程序包或输入记录发生变化。')
        report['ok'] = True
        return report
    except Exception as exc:
        report['error'] = str(exc)
        raise
    finally:
        write(out / 'report.json', report)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--sha256', required=True, help='从发布清单核实的 ZIP 摘要')
    for key, help_text in (('archive', '便携包 ZIP'), ('evidence', '原离线检查结果目录'),
                           ('circuit', '电路入口运行记录目录'), ('control', '控制入口运行记录目录'),
                           ('out', '新建核对结果目录')):
        parser.add_argument('--' + key, type=Path, required=True, help=help_text)
    a = parser.parse_args()
    try:
        audit(a.archive.resolve(), a.sha256.lower(), a.evidence.resolve(), a.circuit.resolve(),
              a.control.resolve(), a.out.resolve())
    except Exception as exc:
        print(f'双入口记录核对失败。{exc}', file=sys.stderr)
        return 1
    print('两份工作台记录与命令行参考及完整重放一致。环境、调试与回退仍须现场验证。')
    return 0


if __name__ == '__main__':
    sys.exit(main())

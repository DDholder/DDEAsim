"""在同一份 V2 工程上交错运行两版 L1，核对完整波形、事件与进程内帧摘要。"""
import argparse
import hashlib
import json
import math
import os
from itertools import zip_longest
from pathlib import Path
import shutil
from statistics import median

from kernel_study import FIX, REAL, accuracy, call, cases
from verify_wired import frames, read, write

SIDES = ('before', 'after')
REFUSED = ('series-511', 'parallel-1024', 'rlc-128', 'rlc-1000')


def projects():
    models = dict(cases())
    for name in ('adc_isr_pwm', 'overcurrent_protection', 'high_side_pwm', 'buck_step', 'energy', 'divider'):
        models[name] = read(FIX / f'{name}.ddec')
    return models


def compare(dest, label, expected, actual):
    if expected != actual:
        write(dest / 'first-difference.json', dict(field=label, expected=expected, actual=actual))
        raise ValueError(f'{dest.name} 的{label}不一致，已保存首差。')


def check_budgets(out, bins, inputs):
    results = {}
    for name in REFUSED:
        dest = out / name
        dest.mkdir()
        project = dest / 'study.ddec'
        write(project, inputs[name])
        for side in SIDES:
            try:
                call([bins[side] / 'ddea.exe', 'compile', project, '--target', 'L1', '--explain'])
            except RuntimeError as error:
                data = json.loads(str(error))
                if data['ok'] or data['stage'] != 'compile' or not any(
                    d['code'] == 'circuit.compile' and '预算' in d['message'] for d in data['diagnostics']
                ):
                    raise
                compare(dest, '预算拒绝结果', results.setdefault(name, data), data)
            else:
                raise ValueError(f'{name} 在 {side} 未按预期拒绝。')
        results[name].pop('source', None)
    return results


def check_trajectory(dest, counts):
    for field in ('steps', 'roots', 'edges', 'retries'):
        compare(dest, field, counts['before'][field], counts['after'][field])


def events(record):
    with (record / 'events.jsonl').open('rb') as stream:
        for line in stream:
            yield json.loads(line)


def encoded(row):
    # 保留浮点符号和整型区别，字典顺序无关。波形摘要与 kernel_study.py 同口径。
    return json.dumps(row, sort_keys=True, allow_nan=False).encode()


def audit(dest, record, reference, plan, job):
    manifest = read(record / 'manifest.json')
    metrics = read(record / 'metrics.json')
    expected = plan['samples']
    compare(dest, '运行状态', [True, 'completed', True], [
        job['ok'], manifest['status'], manifest['recordComplete']])
    compare(dest, '运行计划', [plan['planDigest']]*2, [
        job['planDigest'], manifest['worker']['planDigest']])
    compare(dest, '帧数', [expected]*5, [
        job['S'], job['D'], manifest['D'], manifest['S'], metrics['samples']])
    result = {}
    for label, reader, key in [('帧', frames, 'waveSha256'), ('事件', events, 'eventsSha256')]:
        digest = hashlib.sha256()
        count = 0
        for count, row in enumerate(reader(record), 1):
            if reader is frames:
                compare(dest, '帧序号', count, row['s'])
            digest.update(encoded(row))
        compare(dest, f'{label}总数', expected if reader is frames else metrics['events'], count)
        result[key] = digest.hexdigest()
        if reference and result[key] != reference[key]:
            pairs = zip_longest(reader(reference['path']), reader(record))
            for i, (a, b) in enumerate(pairs, 1):
                if encoded(a) != encoded(b):
                    write(dest / 'first-difference.json', dict(
                        record=record.name, field=label, index=i, expected=a, actual=b))
                    raise ValueError(f'{dest.name}/{record.name} 第 {i} 个{label}不同，已保存首差。')
            raise ValueError(f'{label}摘要不一致。')
    result['events'] = metrics['events']
    return result


def timing(pairs, field):
    values = {k: [p[k][field] for p in pairs] for k in SIDES}
    before, after = (median(values[k]) for k in SIDES)
    deltas = [b-a for a, b in zip(*values.values(), strict=True)]
    return dict(beforeMs=before, afterMs=after,
                reductionPct=100*(1-after/before) if before else None,
                speedup=before/after if after else None, pairedDeltaMs=median(deltas),
                fasterPairs=sum(d < 0 for d in deltas),
                p95Ms={k: sorted(v)[math.ceil(len(v)*0.95)-1] for k, v in values.items()})


def run_case(args, bins, name, model):
    dest = args.out / name
    dest.mkdir()
    project = dest / 'study.ddec'
    write(project, model)
    if name in ('real', 'startup', 'aliased'):
        shutil.copyfile(REAL / 'buck-model.json', dest / 'buck-model.json')
    summary = {}
    for side in SIDES:
        plan, _ = call([bins[side] / 'ddea.exe', 'compile', project, '--target', 'L1', '--explain'])
        write(dest / f'{side}-plan.json', plan)
        if side == 'before':
            summary.update(planDigest=plan['planDigest'], frames=plan['samples'])
        else:
            compare(dest, '编译计划', read(dest / 'before-plan.json'), plan)

    reference = None
    pairs = []
    for round_no in range(1, args.rounds+1):
        order = SIDES if round_no % 2 else SIDES[::-1]
        pair = dict(round=round_no, order=order, before={}, after={})
        pairs.append(pair)
        print(f'{name} 第 {round_no}/{args.rounds} 轮', flush=True)
        if not args.meter_only:
            for side in order:
                record = dest / f'{round_no}-{side}'
                job, elapsed = call([bins[side] / 'ddea.exe', 'run', project, '--out', record])
                write(dest / f'{record.name}.json', job)
                pair[side]['runMs'] = elapsed
            for side in order:
                record = dest / f'{round_no}-{side}'
                data = audit(dest, record, reference, plan, read(dest / f'{record.name}.json'))
                if reference is None:
                    reference = dict(path=record, **data)
                    summary.update(data)
                pair[side].update(data)
        if not args.skip_meter:
            for side in order:
                data, _ = call([bins[side] / 'kernel_study.exe', project, 'normal'])
                pair[side].update(advanceMs=data['advanceMs'], meter=data)
                write(dest / f'{round_no}-{side}-meter.json', data)
                summary.setdefault('meterSha256', data['framesSha256'])
                compare(dest, '进程内计划及帧摘要',
                        [summary['planDigest'], summary['frames'], summary['meterSha256']],
                        [data['planDigest'], data['frames'], data['framesSha256']])
            check_trajectory(dest, {side: pair[side]['meter'] for side in SIDES})
        write(dest / 'pairs.json', pairs)

    if not args.meter_only:
        summary['cli'] = timing(pairs, 'runMs')
    if not args.skip_meter:
        summary['advance'] = timing(pairs, 'advanceMs')
        summary['counts'] = {side: {k: pairs[0][side]['meter'][k] for k in (
            'steps', 'roots', 'edges', 'retries', 'hits', 'requests', 'factorizations')} for side in SIDES}
    write(dest / 'summary.json', summary)
    return summary


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--before', required=True, type=Path, help='基线程序目录')
    parser.add_argument('--after', required=True, type=Path, help='候选程序目录')
    parser.add_argument('--out', required=True, type=Path, help='新的结果目录')
    parser.add_argument('--cases', nargs='+', required=True, help='工况名，空格或逗号分隔')
    parser.add_argument('--rounds', type=int, default=3, help='每组配对轮数')
    parser.add_argument('--accuracy', action='store_true', help='追加通用工况，复算解析精度并检查超预算工程')
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument('--skip-meter', action='store_true', help='仅验证发布程序')
    mode.add_argument('--meter-only', action='store_true', help='仅编译核对计划并测进程内推进')
    args = parser.parse_args()
    if args.rounds <= 0:
        parser.error('轮数必须为正整数。')
    inputs = projects()
    names = [n for group in args.cases for n in group.split(',')]
    if args.accuracy:
        if args.meter_only:
            parser.error('复算解析精度需要保留运行记录。')
        names = list(dict.fromkeys([*names, *(n for n, _ in cases() if n not in REFUSED)]))
    if set(names).intersection(REFUSED):
        parser.error('超预算工程由 --accuracy 统一检查，请从 --cases 去掉。')
    if len(names) != len(set(names)) or set(names) - inputs.keys():
        parser.error('工况重复或不存在。可选工况包括 ' + '、'.join(inputs))
    args.out = args.out.resolve()
    args.out.mkdir(parents=True, exist_ok=False)
    temp = args.out / 'tmp'
    temp.mkdir()
    os.environ.update(TEMP=str(temp), TMP=str(temp), TMPDIR=str(temp))
    bins = {k: getattr(args, k).resolve() for k in SIDES}
    report = dict(ok=False, rounds=args.rounds, skipMeter=args.skip_meter,
                  meterOnly=args.meter_only, binaries={}, cases={})
    output = args.out / 'summary.json'
    try:
        binaries = ['ddea.exe', 'ddea_worker.exe']
        if not args.skip_meter:
            binaries.append('kernel_study.exe')
        for k, folder in bins.items():
            report['binaries'][k] = {f: hashlib.sha256((folder/f).read_bytes()).hexdigest()
                                     for f in binaries}
        for name in names:
            report['current'] = name
            write(output, report)
            report['cases'][name] = run_case(args, bins, name, inputs[name])
        if args.accuracy:
            report['refused'] = check_budgets(args.out, bins, inputs)
            report['accuracy'] = {side: accuracy(args.out, '1-' + side) for side in SIDES}
            compare(args.out, '解析误差和采样时刻', report['accuracy']['before'], report['accuracy']['after'])
        report.pop('current')
        report['ok'] = True
        write(output, report)
    except Exception as e:
        report['error'] = str(e)
        write(output, report)
        raise
    print(f'对照通过，共 {len(names)} 个工况。结果保存在 {output}', flush=True)


if __name__ == '__main__':
    main()

"""交错运行 K3 与 K4。验明装配清单，逐帧核对原工程并用恒功率解析解复算能量误差。"""
import argparse
from decimal import Decimal
import hashlib
import json
import math
import os
from pathlib import Path
import shutil

from compare_k1 import REFUSED, SIDES, audit, check_budgets, compare, encoded, projects, timing
from compare_k2 import record_bytes
from kernel_study import REAL, accuracy, call, stats
from verify_wired import frames, read, write

# K3 的 46 组工程中，仅此工程含能量通道。瞬时功率、事件、时刻仍须逐位相同。
ENERGY = ('J["A1",1,"b","0"]', 'E["input","System"]', 'E["load","System"]')
COUNTS = ('rows', 'steps', 'roots', 'edges', 'retries', 'requests', 'hits', 'factorizations')


def exact(dest, field, before, after):
    if encoded(before) != encoded(after):
        write(dest / 'first-difference.json', dict(field=field, expected=before, actual=after))
        raise ValueError(f'{dest.name} 的{field}不一致，已保存首差。')


def check_plans(dest, plans):
    before, after = plans['before'], plans['after'].copy()
    report = after.pop('modelAudit')
    exact(dest, '扣除装配清单后的完整计划', before, after)
    entries = report['devices']
    exact(dest, '清单元件覆盖', [(p['id'], p['type']) for p in before['components']],
          [(p['id'], p['type']) for p in entries])
    if not entries or not report['limitations'] or any(
            not isinstance(c[k], list) for c in entries for k in ('parameters', 'limitations')):
        raise ValueError(f'{dest.name} 模型清单不完整。')
    return dict(devices=len(entries), parameters=sum(len(c['parameters']) for c in entries),
                limitations=sum(len(c['limitations']) for c in entries),
                sha256=hashlib.sha256(encoded(report)).hexdigest())


def energy_meter_hash(rows, channels):
    # 从这个无事件工况的 CLI 帧还原 CircuitRun::step 的原始序列，逐版核对进程内摘要。
    # serde_json 在该量程内用普通十进制表示 1e-5，保留 0.0 与 -0.0 的区别。
    def number(value):
        return format(Decimal(repr(value)), 'f')

    packet = []
    for row in rows:
        if row['events']:
            raise ValueError('恒功率参考工况出现开关事件。')
        done = 'true' if row['s'] == len(rows) else 'false'
        values = ','.join(number(row['values'][c['id']]) for c in channels)
        packet.append('{"done":%s,"events":[],"seq":%d,"time":%s,"values":[%s]}' %
                      (done, row['s'], number(row['time']), values))
    return hashlib.sha256(('[' + ','.join(packet) + ']').encode()).hexdigest()


def energy_errors(dest, plan, hashes):
    channels = plan['channels']
    exact(dest, '支路及整机能量表', sorted(ENERGY), sorted(
        c['id'] for c in channels if c['kind'] == 'energy' and c['role'] == 'terminal' and c['unit'] == 'J'))
    rows = {s: list(frames(dest / f'1-{s}')) for s in SIDES}
    for side in SIDES:
        compare(dest, f'{side} 能量表进程内帧与记录', hashes[side], energy_meter_hash(rows[side], channels))
    for i, (left, right) in enumerate(zip(*rows.values(), strict=True), 1):
        def unchanged(frame):
            return dict(frame, values={k: v for k, v in frame['values'].items() if k not in ENERGY})
        exact(dest, f'第 {i} 帧除三个累计能量值之外的内容', unchanged(left), unchanged(right))

    # 12 V 电源驱动 12 Ω 负载，恒功率为 12 W。参考按每帧实际时间计算。
    expected = [12. * row['time'] for row in rows['before']]
    result = {}
    for key in ENERGY:
        values = {s: [row['values'][key] for row in rows[s]] for s in SIDES}
        pairs = list(zip(*values.values(), strict=True))
        delta = [abs(a - b) for a, b in pairs]
        errors = {s: [x - y for x, y in zip(v, expected, strict=True)] for s, v in values.items()}
        # 旧算法在该固定工程上的最大误差为 22 ULP。逐点限制每版误差和跨版变化。
        for i, target in enumerate(expected):
            limit = 32 * math.ulp(target) if target else 0.
            if max(delta[i], *(abs(e[i]) for e in errors.values())) > limit:
                write(dest / 'first-difference.json', dict(field=key, index=i+1, reference=target,
                                                          limit=limit, before=pairs[i][0], after=pairs[i][1]))
                raise ValueError(f'恒功率工况第 {i+1} 帧 {key} 相对解析值或跨版差异超限。')
        precision = {s: stats(e) for s, e in errors.items()}
        if any(precision['after'][k] > precision['before'][k] for k in ('peak', 'rms')):
            raise ValueError(f'{key} 的解析峰值或均方根误差增大。')
        result[key] = dict(unit='J', samples=len(expected), changed=sum(encoded(a) != encoded(b) for a, b in pairs),
                           maxAbsDiff=max(delta), maxDiffFrame=delta.index(max(delta))+1,
                           scale=max(map(abs, expected)), finalReference=expected[-1],
                           final={s: v[-1] for s, v in values.items()}, error=precision)
    return result


def run_case(args, bins, name, model):
    dest = args.out / name
    dest.mkdir()
    project = dest / 'study.ddec'
    write(project, model)
    if name in ('real', 'startup', 'aliased'):
        shutil.copyfile(REAL / 'buck-model.json', dest / 'buck-model.json')
    plans = {}
    for side in SIDES:
        plans[side], _ = call([bins[side] / 'ddea.exe', 'compile', project, '--target', 'L1', '--explain'])
        write(dest / f'{side}-plan.json', plans[side])
    plan = plans['before']
    summary = dict(planDigest=plan['planDigest'], frames=plan['samples'], modelAudit=check_plans(dest, plans))
    records, meters, pairs = {}, {}, []
    for index in range(1, args.rounds+1):
        order = SIDES if index % 2 else SIDES[::-1]
        pair = dict(round=index, order=order, before={}, after={})
        print(f'{name} 第 {index}/{args.rounds} 轮', flush=True)
        for side in order:
            record = dest / f'{index}-{side}'
            job, pair[side]['runMs'] = call([bins[side] / 'ddea.exe', 'run', project, '--out', record])
            write(dest / f'{record.name}.json', job)
        for side in order:
            meter, _ = call([bins[side] / 'kernel_study.exe', project, 'normal'])
            write(dest / f'{index}-{side}-meter.json', meter)
            for field in ('initMs', 'advanceMs'):
                pair[side][field] = meter.pop(field)
            exact(dest, '进程内计划及帧数', [plan['planDigest'], plan['samples']],
                  [meter['planDigest'], meter['frames']])
            exact(dest, f'{side} 进程内重复运行', meters.setdefault(side, meter), meter)
        for side in order:
            record = dest / f'{index}-{side}'
            data = audit(dest, record, None, plan, read(dest / f'{record.name}.json'))
            blocks = sum(1 for _ in (record / 'waves').glob('*.index.json'))
            data['raw'] = record_bytes(record, blocks)
            first = read(record / 'waves' / '1.index.json')
            compare(dest, '首块末帧', min(plan['samples'], 64), first['last'])
            exact(dest, f'{side} 重复运行的记录摘要', records.setdefault(side, data), data)
        if index == 1:
            # 每版的后续轮次均与该版首轮的完整摘要比较。跨版本只需审核一次。
            left, right = records.values()
            exact(dest, '事件与指标', [left['eventsSha256'], left['raw']['eventBytesSha256'],
                                   left['raw']['metricsSha256']],
                  [right['eventsSha256'], right['raw']['eventBytesSha256'], right['raw']['metricsSha256']])
            exact(dest, '进程内计数和模式', *({k: v for k, v in m.items() if k != 'framesSha256'}
                                       for m in meters.values()))
            hashes = {s: m['framesSha256'] for s, m in meters.items()}
            if name == 'energy':
                summary['energy'] = energy_errors(dest, plan, hashes)
            else:
                exact(dest, '进程内帧摘要', *hashes.values())
                if left != right:
                    audit(dest, dest/'1-after', dict(left, path=dest/'1-before'), plan, read(dest/'1-after.json'))
                    exact(dest, '原始记录摘要', left, right)
            summary.update(events=left['events'], eventsSha256=left['eventsSha256'],
                           metrics=read(dest/'1-before'/'metrics.json'), meterSha256=hashes,
                           waveSha256={s: r['waveSha256'] for s, r in records.items()},
                           raw={s: r['raw'] for s, r in records.items()},
                           counts={s: {k: m[k] for k in COUNTS} for s, m in meters.items()})
        pairs.append(pair)
    summary.update(pairs=pairs, cli=timing(pairs, 'runMs'), init=timing(pairs, 'initMs'),
                   advance=timing(pairs, 'advanceMs'))
    write(dest / 'summary.json', summary)
    return summary


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--before', required=True, type=Path, help='K3 程序目录')
    parser.add_argument('--after', required=True, type=Path, help='K4 程序目录')
    parser.add_argument('--out', required=True, type=Path, help='新的结果目录')
    parser.add_argument('--rounds', type=int, default=1, help='每个工况的配对轮数')
    parser.add_argument('--cases', nargs='+', required=True, help='工况名，空格或逗号分隔')
    parser.add_argument('--accuracy', action='store_true', help='补齐 46 组，复算解析误差并核对 4 个超预算工况')
    args = parser.parse_args()
    models = projects()
    names = [n for group in args.cases for n in group.split(',')]
    allowed = [name for name in models if name not in REFUSED]
    if args.rounds < 1 or len(names) != len(set(names)) or not set(names).issubset(allowed):
        parser.error('轮数必须为正，工况须唯一且属于 ' + '、'.join(allowed))
    if args.accuracy:
        names = list(dict.fromkeys(names + allowed))
    args.out = args.out.resolve()
    args.out.mkdir(parents=True, exist_ok=False)
    temp = args.out / 'tmp'
    temp.mkdir()
    os.environ.update(TEMP=str(temp), TMP=str(temp), TMPDIR=str(temp))
    bins = {s: getattr(args, s).resolve() for s in SIDES}
    report = dict(ok=False, rounds=args.rounds, binaries={}, cases={})
    output = args.out / 'summary.json'
    try:
        for side, folder in bins.items():
            report['binaries'][side] = {
                f: hashlib.sha256((folder/f).read_bytes()).hexdigest()
                for f in ('ddea.exe', 'ddea_worker.exe', 'kernel_study.exe')}
        for name in names:
            report['current'] = name
            write(output, report)
            report['cases'][name] = run_case(args, bins, name, models[name])
        if args.accuracy:
            report['refused'] = check_budgets(args.out, bins, models)
            report['accuracy'] = {s: accuracy(args.out, '1-' + s) for s in SIDES}
            exact(args.out, '解析误差、采样和事件统计', *report['accuracy'].values())
        report.pop('current')
        report['ok'] = True
    except Exception as error:
        report['error'] = str(error)
        raise
    finally:
        write(output, report)
    print(f'K4 对照通过，共 {len(names)} 组。结果保存在 {output}')


if __name__ == '__main__':
    main()

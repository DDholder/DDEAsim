"""用第二版接线工程测量通用 L1。生成的工程和运行记录仅放入指定的新目录。"""
import argparse
import copy
import hashlib
import json
import math
import os
from pathlib import Path
import platform
import shutil
import statistics
import subprocess
import sys
import time

from verify_wired import frames, read, write

ROOT = Path(__file__).resolve().parents[1]
PACKAGE = ROOT / 'Release/DDEAsim-win-x64'
CLI = PACKAGE / 'runtime/ddea.exe'
METER = ROOT / 'target/release/examples/kernel_study.exe'
FIX = PACKAGE / 'fixtures/wired'
REAL = ROOT / 'examples/Buck闭环负载阶跃'


def passive(kind, n):
    """阶跃驱动。每节串联 R、L，末端接对地电容，测第一节，电阻链测末端。"""
    p = read(FIX / 'divider.ddec')
    p.pop('view')
    parts = p['components'] = [p['components'][0], p['components'][-1]]
    before, target, tap = 'a', 'b', 'C1'
    for i in range(1, n + 1):
        after = f'v{i}'
        if kind in ('series', 'parallel'):
            end = '0' if i == n else after
            if kind == 'parallel':
                before, end = 'a', '0'
            parts.append(dict(id=f'R{i}', type='R', p=before, n=end, value=1000))
            target, tap = before, f'R{i}'
        else:
            mid = f'm{i}'
            parts.append(dict(id=f'R{i}', type='R', p=before, n=mid if kind == 'rlc' else after,
                              value=1 if kind == 'rlc' else 100))
            if kind == 'rlc':
                parts.append(dict(id=f'L{i}', type='L', p=mid, n=after, value=1e-4, initialCurrent=0))
            parts.append(dict(id=f'C{i}', type='C', p=after, n='0', value=1e-6, initialVoltage=0))
            target = 'v1'
        before = after
    exp = p['experiment']
    exp.update(endTime=1e-6, maxStep=1e-7, samplePeriod=5e-7)
    exp['observations']['pairs'] = [dict(p=target, n='0')]
    exp['measurementPlan']['channels'] = [f'V["{target}","0"]']
    graph = exp['wiring']
    graph['components'] = [graph['components'][0], dict(id='Scope1', type='Scope', inputCount=1)]
    wires = graph['connections']
    graph['connections'] = [wires[0], wires[1], wires[4]]
    for w in wires[:2]:
        w['from']['instanceId'] = tap
    return p


def multiphase(n):
    """以 EKA 两相为模板，保留输入输出网络，各相等间隔，共用 12 V 输出母线。"""
    p = read(FIX / 'eka-buck-2phase.ddec')
    p.pop('view')
    exp = p['experiment']
    exp.update(endTime=8e-6, drives=[])
    graph = exp['wiring']
    graph['components'] = [v for v in graph['components'] if v['id'] in ('Duty', 'Vout', 'Output')]
    graph['components'][-1]['inputCount'] = 1
    wires = graph['connections'] = graph['connections'][4:7]
    exp['measurementPlan']['channels'] = ['V["OUT","0"]']
    fixed = ('J1', 'C103', 'C203', 'C106', 'C10', 'C206', 'J4', 'GND')
    parts = p['components'] = [v for v in p['components'] if v['id'] in fixed]
    next(v for v in parts if v['id'] == 'J4')['value'] = 12 / n
    for i in range(n):
        phase = i / n
        sw, sense = f'sw{i}', f'sense{i}'
        for high in (True, False):
            name = ('hi' if high else 'lo') + str(i)
            gate = 'g' + name
            a, b = ('VIN', sw) if high else (sw, sense)
            parts.extend([dict(id='Q'+name, type='MOSFET', p=a, n=b, gate=gate, thresholdVoltage=5),
                          dict(id=name, type='Voltage', p=gate, n=b, pwmDrive=name, value=12, lowVoltage=0)])
            exp['drives'].append(dict(id=name, control='Duty', frequency=250000, phase=phase,
                                      deadTime=0, inverted=not high))
            graph['components'].append(dict(id=name, type='PWM', triggerMode='wired',
                                            switchFrequency=250000, phase=phase, inverted=not high,
                                            gateVoltage=12, lowVoltage=0))
            wires.append({'id': 'w'+name, 'from': dict(instanceId='Duty', portId='out'),
                          'to': dict(instanceId=name, portId='in')})
        current = 1 + (min(phase, 1-phase)*4-1)*6/11
        parts.extend([dict(id=f'R{i}', type='R', p=sense, n='0', value=0.01, powerRole='loss'),
                      dict(id=f'L{i}', type='L', p=sw, n='OUT', value=22e-6, initialCurrent=current)])
    return p


def cases():
    for kind, sizes in [('rlc', (1, 10, 25, 50, 100, 127, 128, 1000)),
                        ('series', (510, 511)), ('parallel', (1023, 1024))]:
        for n in sizes:
            yield f'{kind}-{n}', passive(kind, n)
    for n in (1, 2, 4, 8):
        yield f'phase-{n}', multiphase(n)
    # 仅为定位开销的反事实对照。去掉体二极管会改变实际器件语义。
    for n in (2, 4):
        p = multiphase(n)
        for v in p['components']:
            if v['type'] == 'MOSFET':
                v['type'] = 'Switch'
        yield f'switch-{n}', p
    for n in (10, 25, 50, 100):
        p = passive('rlc', n)
        p['experiment'].update(endTime=1e-4, samplePeriod=1e-6)
        yield f'line-{n}', p
    for name, step in [('ccm', 500e-9), ('ccm-fine', 50e-9)]:
        p = read(FIX / 'buck_step.ddec')
        exp = p['experiment']
        exp.update(endTime=200e-6, maxStep=step, samplePeriod=500e-9)
        next(v for v in p['components'] if v['id'] == 'L1')['initialCurrent'] = 1.14
        exp['controls'][0]['source']['initialValue'] = 10
        next(v for v in exp['wiring']['components'] if v['id'] == 'LoadStep')['initialValue'] = 10
        yield name, p
        # 重接为独立的升压拓扑，电源接电感、开关接地、二极管接输出。
        boost = copy.deepcopy(p)
        boost.pop('view', None)
        el = {v['id']: v for v in boost['components']}
        el['L1'].update(p='in', n='sw', initialCurrent=4.68)
        el['C1'].update(initialVoltage=48)
        el['D1'].update(p='sw', n='out')
        el['Q1'].update(p='sw', n='0')
        el['PWM1']['n'] = '0'
        bx = boost['experiment']
        bx['observations']['pairs'][1]['n'] = '0'
        bx['measurementPlan']['channels'][4] = 'V["g","0"]'
        bx['controls'][0]['source']['initialValue'] = 20
        next(v for v in bx['wiring']['components'] if v['id'] == 'LoadStep')['initialValue'] = 20
        yield name.replace('ccm', 'boost'), boost
    for name, step in [('clamp', 1e-6), ('clamp-fine', 1e-7)]:
        p = passive('rc', 1)
        p['components'][0]['value'] = -12
        p['components'][-1]['initialVoltage'] = 12
        p['components'].append(dict(id='D1', type='Diode', p='0', n='v1'))
        p['experiment'].update(endTime=100e-6, maxStep=step, samplePeriod=1e-6)
        yield name, p
    for kind in ('rc', 'rlc'):
        for ns in (1000, 250, 50):
            p = passive(kind, 1)
            p['experiment'].update(endTime=0.0005, maxStep=ns/1e9, samplePeriod=1e-6)
            yield f'{kind}-h{ns}', p
    for name, mult, step in [('buck', 1, 1), ('sparse', 5, 1), ('dense', 0.25, 1),
                             ('tight', 1, 0.1), ('period', 50, 1)]:
        p = read(FIX / 'closed_loop_buck.ddec')
        p['experiment']['samplePeriod'] *= mult
        p['experiment']['maxStep'] *= step
        yield name, p
    for name in ('eka-buck-2phase', 'gate_rc'):
        yield name, read(FIX / (name+'.ddec'))
    for name, period in [('real', 10e-6), ('startup', 1e-7), ('aliased', 1e-5)]:
        p = read(REAL / 'buck_coupled.ddec')
        if name != 'real':
            p['experiment'].update(endTime=1e-3, samplePeriod=period)
        yield name, p


def call(args):
    start = time.perf_counter()
    proc = subprocess.run(args, capture_output=True, timeout=180, cwd=ROOT)
    elapsed = (time.perf_counter()-start)*1000
    if proc.returncode:
        raise RuntimeError((proc.stderr + proc.stdout).decode('utf8', 'replace')[:800])
    return json.loads(proc.stdout), elapsed


def measure(folder, name, p):
    dest = folder / name
    dest.mkdir()
    project = dest / 'study.ddec'
    write(project, p)
    if name in ('real', 'startup', 'aliased'):
        shutil.copyfile(REAL / 'buck-model.json', dest / 'buck-model.json')
    row = dict(name=name)
    try:
        plan, duration = call([CLI, 'compile', project, '--target', 'L1', '--explain'])
    except RuntimeError as e:
        if name not in ('rlc-128', 'rlc-1000', 'series-511', 'parallel-1024') or '预算' not in str(e):
            raise
        return dict(name=name, rejected=str(e))
    write(dest / 'plan.json', plan)
    row.update(planDigest=plan['planDigest'], compileMs=duration, parts=len(plan['components']),
               budget=plan['budget']['rows'], period=plan['samplePeriod'], maxStep=plan['maxStep'],
               end=plan['endTime'], channels=len(plan['channels']))
    times = []
    repeats = 3 if name in ('real', 'buck', 'eka-buck-2phase', 'phase-1', 'phase-2', 'phase-4',
                            'phase-8', 'sparse', 'dense', 'period', 'tight') else 1
    for i in range(repeats):
        run = dest / f'run{i}'
        job, duration = call([CLI, 'run', project, '--out', run])
        if not (job['ok'] and job['planDigest'] == plan['planDigest'] and
                job['D'] == job['S'] == plan['samples'] and read(run/'manifest.json')['recordComplete']):
            raise ValueError(f'{name} 记录或计划校验失败')
        digest = hashlib.sha256()
        for frame in frames(run):
            digest.update(json.dumps(frame, sort_keys=True).encode())
        if i and row['waveSha256'] != digest.hexdigest():
            raise ValueError(f'{name} 重复运行结果不同')
        times.append(duration)
        row.update(waveSha256=digest.hexdigest(), frames=job['D'], events=read(run/'metrics.json')['events'],
                   bytes=sum(x.stat().st_size for x in run.rglob('*') if x.is_file()))
    row.update(runMs=times, medianMs=statistics.median(times))
    return row


def profile(folder, row):
    if 'rejected' in row:
        return
    name = row['name']
    modes = ['normal']
    n = 3
    if name in ('buck', 'eka-buck-2phase', 'gate_rc', 'rlc-10', 'phase-4', 'aliased', 'switch-4'):
        modes += ['lu', 'both']
    if name in ('buck', 'rlc-10'):
        modes += ['off']
    if name == 'real':
        n, modes = 1, ['normal', 'lu']
    rows = row['meter'] = []
    for i in range(n):
        for mode in (modes if i % 2 == 0 else reversed(modes)):
            data, _ = call([METER, folder/name/'study.ddec', mode])
            if (data['planDigest'] != row['planDigest'] or data['frames'] != row['frames']
                    or rows and data['framesSha256'] != rows[0]['framesSha256']):
                raise ValueError(f'{name} 计量程序计划或波形不一致')
            rows.append(data)


def stats(errors):
    return dict(peak=max(map(abs, errors)), rms=math.sqrt(statistics.mean(e*e for e in errors)))


def ccm_reference(data, boost):
    """理想 CCM，每半周期由预定的 0/24 V 源驱动。直接计算二阶常系数方程闭式解。"""
    inductance, c, r, dt = 500e-6, 220e-6, 20 if boost else 10, 5e-7
    a = 1/(2*r*c)
    w = math.sqrt(1/(inductance*c) - a*a)
    scale, co, si = math.exp(-a*dt), math.cos(w*dt), math.sin(w*dt)/w
    v, i = (48, 4.68) if boost else (12, 1.14)
    dv, di = [], []
    for k, f in enumerate(data):
        if abs(f['time'] - k*dt) > 1e-14 or i < 1:
            raise ValueError('时间轴或 CCM 条件不成立。')
        dv.append(f['values']['V["out","0"]']-v)
        di.append(f['values']['I["L1"]']-i)
        if boost and k % 20 < 10:
            v *= math.exp(-dt/(r*c))
            i += 24*dt/inductance
            continue
        e = 24 if boost or k % 20 < 10 else 0
        x, y = v-e, i-e/r
        v = e + scale*(co*x + si*(-a*x + y/c))
        i = e/r + scale*(co*y + si*(-x/inductance + a*y))
    return dict(voltage=stats(dv), current=stats(di))


def compare(data, other, stride):
    common = list(zip(data[::stride], other, strict=True))
    if any(abs(a['time']-b['time']) > 1e-14 for a, b in common):
        raise ValueError('公共时刻不一致。')
    differences = {key: max(abs(a['values'][key]-b['values'][key]) for a, b in common)
                   for key in data[0]['values']}
    a, b = ([e for f in rows for e in f['events']] for rows in (data, other))
    # 只比较事件来源、边沿方向和时刻，另保留采样值的差异。
    def sequence(events):
        return [(e['source'], e['right'] > e['left']) for e in events]
    ordered = sequence(a) == sequence(b)
    return dict(samples=len(common), maxDiff=differences, ordered=ordered, events=[len(a), len(b)],
                maxTimeDiff=max(abs(i['eventTime']-j['eventTime']) for i, j in zip(a, b)) if ordered else None)


def accuracy(folder, record='run0'):
    def data(name):
        return list(frames(folder/name/record))

    result = {}
    for kind in ('rc', 'rlc'):
        for ns in (1000, 250, 50):
            key = f'{kind}-h{ns}'
            errors = []
            for f in data(key):
                t = f['time']
                if kind == 'rc':
                    ref = 12*(1-math.exp(-t/1e-4))
                else:
                    a = 1/(2*1e-4)
                    w = math.sqrt(1/(1e-4*1e-6) - a*a)
                    ref = 12*(1-math.exp(-a*t)*(math.cos(w*t) + a/w*math.sin(w*t)))
                errors.append(f['values']['V["v1","0"]']-ref)
            result[key] = stats(errors)
    for name in ('ccm', 'ccm-fine', 'boost', 'boost-fine'):
        result[name] = ccm_reference(data(name), name.startswith('boost'))
    for name in ('clamp', 'clamp-fine', 'gate_rc'):
        rows = data(name)
        gate = name == 'gate_rc'
        t = 1e-7*math.log(1.5) if gate else 1e-4*math.log(2)
        source = 'gate.Q1' if gate else 'D1'
        event = next(e for f in rows for e in f['events'] if e['source'] == source)
        result[name] = dict(expected=t, observed=event['eventTime'], error=event['eventTime']-t)
        if not gate:
            result[name]['voltage'] = stats([f['values']['V["v1","0"]'] -
                                            max(0, 24*math.exp(-f['time']/1e-4)-12) for f in rows])
    for name, divisor in [('series-510', 510), ('parallel-1023', 1)]:
        result[name] = stats([next(iter(f['values'].values()))-12/divisor for f in data(name)])
    for n in (1, 2, 4, 8):
        values = [f['values']['V["OUT","0"]'] for f in data(f'phase-{n}')]
        result[f'phase-{n}'] = dict(minV=min(values), maxV=max(values))
    for name, stride in [('buck', 1), ('sparse', 5), ('period', 50)]:
        result[f'tight-{name}'] = compare(data('tight'), data(name), stride)
    result['dense-buck'] = compare(data('dense'), data('buck'), 4)
    for n in (2, 4):
        result[f'device-{n}'] = compare(data(f'phase-{n}'), data(f'switch-{n}'), 1)
    for name in ('buck', 'dense', 'sparse', 'period'):
        rows = data(name)
        gate = [f['values']['G["Q1"]'] for f in rows]
        result[name] = dict(sampledTransitions=sum(a != b for a, b in zip(gate, gate[1:])),
                            gateEvents=sum(e['source'] == 'gate.Q1' for f in rows for e in f['events']))
    result['startup-aliased'] = compare(data('startup'), data('aliased'), 100)
    for name in ('real', 'startup', 'aliased'):
        signal = [(f['values']['V["out","0"]'], f['time']) for f in data(name)]
        result[name] = dict(peak=max(signal), last=signal[-1])
        if name == 'real':
            result[name]['dip'] = min(v for v in signal if v[1] >= 0.05)
            k = max(i for i, (v, t) in enumerate(signal) if t >= 0.05 and abs(v-12) > 0.24)
            result[name]['within2pctSince'] = signal[k+1][1] if k+1 < len(signal) else None
        else:
            cycles = 10 if name == 'aliased' else 1000
            values = [v for v, _ in signal[-cycles-1:]]
            result[name]['last10PeriodsPp'] = max(values)-min(values)
    return result


def summarize(row):
    if 'rejected' in row:
        error = json.loads(row['rejected'])
        return dict(name=row['name'], rejected=error['diagnostics'][0]['message'])
    result = {k: v for k, v in row.items() if k != 'meter'}
    counters = ('rows', 'steps', 'roots', 'edges', 'retries', 'requests', 'hits', 'factorizations')
    result['modes'] = {}
    for mode in dict.fromkeys(v['mode'] for v in row['meter']):
        values = [v for v in row['meter'] if v['mode'] == mode]
        for key in counters:
            if len({v[key] for v in values}) != 1:
                raise ValueError(f"{row['name']} 同模式的计数不一致")
        record = {k: values[0][k] for k in counters}
        record['advanceMs'] = [v['advanceMs'] for v in values]
        record['medianMs'] = statistics.median(record['advanceMs'])
        record['initMs'] = [v['initMs'] for v in values]
        if 'profile' in values[0]:
            record['profileMedian'] = {k: statistics.median(v['profile'][k] for v in values)
                                       for k in values[0]['profile']}
        result['modes'][mode] = record
    result['meterSha256'] = row['meter'][0]['framesSha256']
    return result


def dedicated(folder):
    """按工程的专项入口跑软件对照，数据与通用 L1 分开。"""
    import control_study_acceptance as audit
    report = {'results': {}}
    folder.mkdir(parents=True)
    audit.matrix(folder, CLI, CLI.with_name('ddea_llc.exe'), report)
    write(folder/'summary.json', report)


def dedicated_summary(folder):
    report = read(folder/'summary.json')
    llc = json.loads(subprocess.check_output([
        sys.executable, '-B', ROOT/'tests/g2/llc/check.py', folder/'original-llc.out'
    ]))
    cases = report['results']['cases']
    times = []
    for i in range(3):
        job, duration = call([CLI, 'study', ROOT/'tests/control/unified/study/pfc-warm-160.json',
                              '--out', folder/f'timing-{i}'])
        if job['framesSha256'] != cases['pfc-warm-160']['digest']:
            raise ValueError('PFC 计时工况与专项复算不一致。')
        times.append(duration)
    return dict(checks=report['checks'], boundsNs=report['results']['boundsNs'],
                frames={name: dict(count=v['frames'], sha256=v['digest']) for name, v in cases.items()},
                llc=llc, pfc={k: v['metrics'] for k, v in cases.items() if k.startswith('pfc-')},
                warm160Ms=times, llcBinary=hashlib.sha256(CLI.with_name('ddea_llc.exe').read_bytes()).hexdigest())


def analyze(folder):
    hashes = {f.name: hashlib.sha256(f.read_bytes()).hexdigest() for f in
              (CLI, CLI.with_name('ddea_worker.exe'), METER)}
    summary = dict(system=platform.platform(), cpu=platform.processor(), logicalProcessors=os.cpu_count(),
                   binaries=hashes, accuracy=accuracy(folder),
                   cases=[summarize(read(folder/name/'result.json')) for name, _ in cases()])
    write(folder/'summary.json', summary)
    print('已汇总', len(summary['cases']), '组工况。')



def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('out', type=Path, help='数据目录')
    parser.add_argument('stage', choices=['run', 'profile', 'analyze', 'dedicated', 'timing'])
    parser.add_argument('--only', nargs='+', help='只运行指定工况')
    args = parser.parse_args()
    if args.only:
        unknown = set(args.only) - {name for name, _ in cases()}
        if unknown or args.stage not in ('run', 'profile'):
            parser.error('请仅在运行或分段计时阶段选择已定义的工况。')
    folder = args.out.resolve()
    if args.stage == 'dedicated':
        dedicated(folder)
        return
    if args.stage == 'timing':
        write(folder/'dedicated.json', dedicated_summary(folder))
        return
    if args.stage == 'analyze':
        analyze(folder)
        return
    folder.mkdir(exist_ok=True, parents=True)
    for name, p in cases():
        if args.only and name not in args.only:
            continue
        path = folder / name / 'result.json'
        if args.stage == 'run':
            print('运行', name, flush=True)
            row = measure(folder, name, p)
            print(row.get('medianMs', row.get('rejected')), flush=True)
            write(path, row)
        elif args.stage == 'profile':
            row = read(path)
            print('分段计时', name, flush=True)
            profile(folder, row)
            write(path, row)


if __name__ == '__main__':
    main()

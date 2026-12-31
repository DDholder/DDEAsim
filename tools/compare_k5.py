"""K5 对照。冻结两版程序，区分旧路径配对、全新能力解析解和器件步长收敛。"""
import argparse
from bisect import bisect_left
import cmath
import hashlib
import json
import math
from pathlib import Path
import re
import shutil
from statistics import median
import subprocess
import tempfile

from compare_k1 import timing
from kernel_study import call
from verify_ti import DLL_SHA, ROOT, check
from verify_wired import frames, read, write


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def rejected(command, code):
    p = subprocess.run(command, capture_output=True, cwd=ROOT, timeout=60)
    check(p.returncode and json.loads(p.stdout)['diagnostics'][0]['code'] == code, '基线能力判断不符')
    return code


def paired(rounds, run):
    pairs, expected = [], None
    for i in range(rounds):
        row = {}
        for side in (['after', 'before'] if i % 2 else ['before', 'after']):
            result, ms = run(side, i)
            if expected is None:
                expected = result
            check(result == expected, f'第 {i+1} 对 {side} 的结果不一致')
            row[side] = dict(cli=ms)
        pairs.append(row)
    return dict(cli=timing(pairs, 'cli'), pairs=pairs, result=expected)


def repeat(rounds, run):
    elapsed, first = [], None
    for i in range(rounds):
        result, ms = run(i)
        if first is None:
            first = result
        check(first == result, '重复执行结果不一致')
        elapsed.append(ms)
    return dict(medianMs=median(elapsed), timesMs=elapsed, result=first)


def old_sweep(args, side, i):
    out = args.out / f'injection-{side}-{i}'
    spec = ROOT / 'tests/control/unified/joint/injection.json'
    r, ms = call([args.bins[side], 'sweep', spec, '--out', out])
    check(r['ok'] and r['frames'] > 0, '旧版扫频没有完整记录')
    return {k: r[k] for k in ('frames', 'framesSha256', 'snapshotSha256', 'points')}, ms


def circuit(kind):
    doc = read(ROOT / 'tests/app/fixtures/wired/divider.ddec')
    if kind == 'divider':
        return doc
    # 受控电压源 E1 只作无负载测量。保留原示波器接线，输出节点始终为 b。
    parts = doc['components']
    parts[1]['value'] = 20
    parts[2].update(id='C1', type='C', value=1e-6, initialVoltage=12)
    for connection in doc['experiment']['wiring']['connections']:
        if connection['from']['instanceId'] == 'R2':
            connection['from']['instanceId'] = 'C1'
    if kind == 'RLC':
        parts[1]['n'] = 'mid'
        parts.append(dict(id='L1', type='L', value=100e-6, p='mid', n='b'))
    doc['experiment']['maxStep'] = 0.5e-6
    return doc


def small_signal(args, kind):
    project = args.out / (kind+'.ddec')
    settings = args.out / 'spec.json'
    spec = dict(sourceId='Vin', outputId='V["b","0"]', bias=12., amplitude=0.1,
                frequenciesHz=[2000, 5000, 10000, 20000, 40000],
                warmupCycles=12, measureCycles=3, samplesPerCycle=64)
    write(project, circuit(kind))
    write(settings, spec)
    cmd = ['small-signal', project, '--config', settings]
    baseline = rejected([args.bins['before'], *cmd], 'usage')
    def once(_):
        r, ms = call([args.bins['after'], *cmd])
        check(r['ok'] and r['format'] == 'ddea.small-signal/1', '扫频未完成')
        return r, ms
    report = repeat(args.rounds, once)
    points = report['result']['points']
    check([p['frequencyHz'] for p in points] == spec['frequenciesHz'], '频率不符')
    errors = []
    for p in points:
        check(p['valid'] and not p['diagnostics'], f"{kind} 出现失效点 {p}")
        s = 2j*math.pi*p['frequencyHz']
        ref = 0.5 if kind == 'divider' else 1/(1 + 20*1e-6*s + (100e-6*1e-6*s*s if kind == 'RLC' else 0))
        measured = complex(p['re'], p['im'])
        errors.append(dict(frequencyHz=p['frequencyHz'], reference=[ref.real, ref.imag],
                           relative=abs(measured/ref-1), gainDb=abs(p['gainDb'] - 20*math.log10(abs(ref))),
                           phaseDeg=abs(math.degrees(cmath.phase(measured/ref))),
                           relativeMismatch=p['relativeMismatch']))
    maxima = {k: max(row[k] for row in errors) for k in ('relative', 'gainDb', 'phaseDeg', 'relativeMismatch')}
    check(maxima['gainDb'] < 0.01 and maxima['phaseDeg'] < 0.05 and maxima['relativeMismatch'] < 1e-8,
          f'{kind} 幅相或线性区超差 {maxima}')
    return dict(**report, beforeRejection=baseline, errors=errors, maxima=maxima)


def gated_buck(args):
    doc = read(ROOT / 'tests/app/fixtures/wired/buck_step.ddec')
    next(c for c in doc['components'] if c['id'] == 'PWM1')['p'] = 'drv'
    doc['components'].extend([
        dict(id='Rg', type='R', p='drv', n='g', value=10),
        dict(id='Cge', type='C', p='g', n='sw', value=1e-8, initialVoltage=0)])
    doc['experiment'].update(endTime=25e-6, maxStep=5e-9)
    p = args.out / 'gate.ddec'
    write(p, doc)
    def run(side, i):
        folder = args.out / f'rc-{side}-{i}'
        _, ms = call([args.bins[side], 'run', p, '--out', folder])
        rows = list(frames(folder))
        data = json.dumps(rows, sort_keys=True, allow_nan=False).encode()
        gate = [e['eventTime'] for row in rows for e in row['events'] if e['source'] == 'gate.Q1']
        check(len(gate) == 5 and len(rows) == 126, '门极 RC 样例的事件或帧数不符')
        # 15 V 方波、5 V 阈值。半周期为 50τ，上一半周的残余小于双精度分辨率。
        exact = [i*5e-6 + 1e-7*math.log(3 if i % 2 else 1.5) for i in range(5)]
        error = max(abs(a-b) for a,b in zip(gate, exact, strict=True))
        check(error < 1e-11, 'RC 门极沿相对解析解超差')
        return dict(frames=len(rows), waveSha256=hashlib.sha256(data).hexdigest(),
                    gateSeconds=gate, analyticSeconds=exact, maxTimeErrorS=error), ms
    return paired(args.rounds, run)


def device_cmd(args, side, out, card, replay):
    cmd = [args.bins[side], 'device', card, '--out', out, '--spice', args.dll, '--sha256', DLL_SHA]
    if replay:
        cmd.extend(['--record', args.record, '--window', args.out / 'window.json'])
    return cmd


def check_drive(args, manifest, out, wave):
    r = manifest['replay']
    rows = list(frames(args.record))
    selection = read(args.out / 'window.json')
    check(r['source']['runId'] == read(args.record/'manifest.json')['runId'] and
          r['source']['engine'] == 'circuit-l1/1' and r['openLoop'] and
          all(r[k] == v for k, v in selection.items()), '重放来源或短窗选择不符')
    origin, start, end = (rows[selection[k+'Commit']-1] for k in ('origin', 'start', 'end'))
    for frame, key in ((origin, 'initial'), (start, 'startState')):
        values = frame['values']
        check(r[key]['iL'] == values['I["L1"]'] and r[key]['vout'] == values['V["out","0"]']
              and r[key]['gate'] == values['G["Q1"]'], '提交边界状态与 L1 不一致')
    edges = [e for row in rows for e in row['events'] if e['source'] == 'gate.Q1'
             and origin['time'] < e['eventTime'] <= end['time']]
    net = (out/'input.cir').read_text(encoding='utf8')
    text = re.search(r'Vgate drv sw PWL\(([^)]+)\)', net)[1].replace('\n+', ' ')
    pwl = list(map(float, text.split()))
    check(len(pwl) == 2+4*len(edges) and pwl[:2] == [0, 0], '驱动波形长度或初态错误')
    times, voltage = wave['timeS'], wave['vgsV']
    crossing, before_edges = [], []
    for ev, g, i in zip(edges, r['gates'], range(len(edges)), strict=True):
        t, low, stop, high = pwl[2+4*i:6+4*i]
        check(t == g['time'] == ev['eventTime']-origin['time'] and g['eventTime'] == ev['eventTime']
              and g['left'] == ev['left'] == low/10 and g['right'] == ev['right'] == high/10
              and abs(stop-t-1e-8) < 1e-18, '实际网表的门极沿、左右状态或斜坡时间不符')
        if g['eventTime'] < start['time']:
            continue
        # 在开关前最后一次真实提交处比较两侧的储能状态。仅对 ngspice 自适应时标做插值。
        row = next(row for row in reversed(rows) if row['time'] < g['eventTime'])
        at = row['time']
        j = bisect_left(times, at)
        check(0 < j < len(times) and row['values']['G["Q1"]'] == g['left'], '缺少开关前门极状态')
        ratio = (at-times[j-1])/(times[j]-times[j-1])
        def sample(key):
            return wave[key][j-1] + ratio*(wave[key][j]-wave[key][j-1])
        di = sample('iLA')-row['values']['I["L1"]']
        dv = sample('voutV')-row['values']['V["out","0"]']
        check(abs(di) <= r['tolerances']['iLA'] and abs(dv) <= r['tolerances']['voutV']
              and (sample('vgsV') > 5) == bool(g['left']), '开关前状态超差')
        before_edges.append(dict(commit=row['s'], timeS=at, edgeS=g['eventTime'], vgsV=sample('vgsV'),
                                 deltaCurrentA=di, deltaVoltageV=dv))
        # 记录实际器件 Vgs 穿越 5 V 的延迟，绝不将栅极指令当作实测 Vgs。
        j = next((j for j in range(1,len(times)) if g['eventTime'] <= times[j] < g['eventTime']+1e-6
                  and (voltage[j-1]-5)*(voltage[j]-5) <= 0 and (voltage[j]-voltage[j-1])*(high-low)>0), None)
        check(j is not None, '器件 Vgs 没有在限制时间内完成相应方向的过渡')
        when = times[j-1] + (5-voltage[j-1])*(times[j]-times[j-1])/(voltage[j]-voltage[j-1])
        crossing.append(dict(edgeS=g['eventTime'], vgs5S=when, delayS=when-g['eventTime']))
    check(len(crossing) == 3 and manifest['initialization']['preRunVerified'], '预运行或 Vgs 边沿未通过')
    return dict(edges=r['gates'], pwlMaxTimeErrorS=0, crossing=crossing, beforeEdges=before_edges, initial=r['initial'],
                startState=r['startState'], initialization=manifest['initialization'])


def device(args, side, name, card, replay):
    out = args.out / name
    m, ms = call(device_cmd(args, side, out, card, replay))
    check(m['ok'] and m['openLoop'] == replay and m['model']['origin'] == 'TI SLPM286'
          and m['process']['librarySha256'] == DLL_SHA and not (out / 'solver.log').stat().st_size,
          '器件来源、状态、求解器或警告不符')
    w = read(out/'waves.json')
    channels = {k: v for k,v in w.items() if isinstance(v,list)}
    check(all(len(v) == m['samples'] for v in channels.values()) and len(channels) >= 5, '波形记录不全')
    digest = hashlib.sha256(json.dumps(channels, sort_keys=True, allow_nan=False).encode()).hexdigest()
    result = dict(samples=m['samples'], waveSha256=digest, metrics=m['metrics'],
                  vgsRange=[min(w['vgsV']),max(w['vgsV'])])
    if replay:
        result['drive'] = check_drive(args, m, out, w)
    return result, ms


def study(args, temp):
    card = temp / 'csd18543q3a.json'
    template = read(ROOT/'tests/platform/p4'/card.name)
    check(sha(args.dll) == DLL_SHA and sha(args.model) == template['model']['sha256'], '不是指定的求解器或模型')
    shutil.copyfile(args.model, temp / template['model']['path'])
    write(card, template)
    result = dict(binaries={k:{n:sha(p.with_name(n+'.exe')) for n in ('ddea','ddea_spice','ddea_worker')}
                            for k,p in args.bins.items()}, dllSha256=DLL_SHA, modelSha256=sha(args.model))
    result['sweep'] = {kind:small_signal(args,kind) for kind in ('divider','RC','RLC')}
    result['buck'] = gated_buck(args)
    # 两版读取完全相同的一份 K4 归档。
    args.record = args.out/'rc-before-0'
    write(args.out/'window.json', dict(originCommit=1, startCommit=11, endCommit=101))
    result['beforeWindow'] = rejected(device_cmd(args,'before',args.out/'unsupported',card,True),'window.invalid')
    for label,step in [('normal',1e-9),('fine',0.5e-9)]:
        write(card, dict(template,stepS=step))
        result[label] = repeat(args.rounds,lambda i:device(args,'after',f'{label}-{i}',card,True))
    a,b = (result[k]['result'] for k in ('normal','fine'))
    delta = {k:abs(a['metrics'][k]/b['metrics'][k]-1) for k in ('eOnJ','eOffJ','vdsPeakV')}
    check(max(delta.values()) < 0.02, f'步长减半后能量或峰值变化超过 2% {delta}')
    result['relativeStepDifference'] = delta
    write(card, template)
    result['dpt'] = paired(args.rounds, lambda side,i: device(args,side,f'dpt-{side}-{i}',card,False))
    result['oldSweep'] = paired(args.rounds, lambda side,i: old_sweep(args,side,i))
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for arg in ('before','after','dll','model','out'):
        parser.add_argument('--'+arg, type=Path, required=True)
    parser.add_argument('--rounds',type=int,default=3)
    args = parser.parse_args()
    check(args.rounds >= 1, '轮数须为正')
    args.bins = {k:getattr(args,k).resolve()/'ddea.exe' for k in ('before','after')}
    args.dll = args.dll.resolve()
    args.out = args.out.resolve()
    args.out.mkdir(parents=True, exist_ok=False)
    with tempfile.TemporaryDirectory() as tmp:
        result = study(args, Path(tmp))
    write(args.out/'summary.json',dict(ok=True,rounds=args.rounds,**result))
    print('K5 小信号与器件对照通过，结果写入',args.out)


if __name__ == '__main__':
    main()

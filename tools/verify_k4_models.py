"""用已验签的 TI 子电路做独立直流工作点对照，另用合成温度曲线对照闭式解。"""
import argparse
import hashlib
import math
import shutil
import tempfile
from pathlib import Path

from compare_k1 import SIDES, encoded, timing
from kernel_study import call, passive
from verify_wired import frames, read, write
from verify_ti import DLL_SHA, ROOT, check, single_device_bench


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def reference(args):
    config = read(ROOT / 'tests/platform/p4/csd18543q3a.json')
    check(sha(args.model) == config['model']['sha256'] and sha(args.dll) == DLL_SHA,
          'TI 原件或 ngspice 摘要不符。')
    with tempfile.TemporaryDirectory(dir=args.out) as temp:
        work = Path(temp)
        shutil.copyfile(args.model, work / 'CSD18543Q3A.LIB')
        write(work / 'device.json', config)
        plan, _ = call([args.before / 'ddea.exe', 'device-preview', work / 'device.json'])
        bench = single_device_bench(args, work, plan['netlist'])
        values = {}
        for mode, gate in [('channel', 10), ('body', 0)]:
            for current in (1, 3, 6, 9, 12):
                amps = current if gate else -current
                # 电流源强制偏置。比较两档停止时间的稳态末点，排除尚未稳定的瞬态。
                source = f'Vgate vgs 0 {gate}\nItest 0 n {amps}\nVsense n vds 0'
                x, y = [bench(source, f'1e-9 {stop} 0 1e-9') for stop in ('1e-7', '2e-7')]
                v = y['vdsV'][-1]
                check(math.isclose(y['idsA'][-1], amps, rel_tol=1e-7) and v * amps > 0
                      and math.isclose(v, x['vdsV'][-1], rel_tol=1e-6, abs_tol=1e-9),
                      f'{mode} 偏置 {current} A 尚未稳定。')
                values[f'{mode}-{current}'] = dict(amps=amps, gateV=gate, vdsV=v, deltaV=v-x['vdsV'][-1])
    return dict(modelSha256=sha(args.model), dllSha256=sha(args.dll),
                spiceSha256=sha(args.bin / 'ddea_spice.exe'), temperatureC=25, samples=values)

def circuit(kind, supply, gate, series, **params):
    # 电压探针跨接被测支路，其端子名与模板保持一致。
    p = passive('series', 1)
    vin, gnd, device = p['components']
    vin.update(p='s', value=supply)
    device.pop('value')
    device.update(type=kind, **params)
    p['components'].append(dict(type='R', id='Rs', p='s', n='a', value=series))
    if gate is not None:
        device.update(gate='g')
        p['components'].append(dict(type='Voltage', id='Vg', p='g', n='0', value=gate))
    return p


def simulate(args, name, side, p, card=None):
    folder = args.out / name
    folder.mkdir()
    path = folder / 'study.ddec'
    exe = getattr(args, side) / 'ddea.exe'
    if card is not None:
        write(folder / 'fit.json', card)
        p['resources'] = [dict(relativePath='fit.json')]
    write(path, p)
    plan, _ = call([exe, 'compile', path, '--target', 'L1', '--explain'])
    write(folder / 'plan.json', plan)
    if side == 'after':
        check(any(d['id'] == 'R1' for d in plan['modelAudit']['devices']), '缺少器件模型清单。')
    dest = folder / 'run'
    call([exe, 'run', path, '--out', dest])
    samples = [(f['time'], f['values']['V["a","0"]']) for f in frames(dest)]
    check(len(samples) == plan['samples'] and all(math.isfinite(x) for _, x in samples), '样本不完整。')
    return samples


def semiconductor(args, ref):
    samples = ref['samples']
    ron = samples['channel-12']['vdsV'] / 12
    rb = (samples['body-1']['vdsV'] - samples['body-12']['vdsV']) / 11
    vf = -samples['body-1']['vdsV'] - rb
    params = dict(onResistance=ron, bodyResistance=rb, forwardVoltage=vf, offConductance=0)
    card = dict(switch=dict(onResistance=ron, offConductance=0),
                diode=dict(onResistance=rb, forwardVoltage=vf))
    results = {}
    for mode in ['channel', 'body']:
        rows = []
        for current in [3, 6, 9]:
            key = f'{mode}-{current}'
            point = samples[key]
            # 参考点落在同一条 2 Ω 负载线上，电流由电路求出，不向仿真器输入参考电流。
            target = point['vdsV']
            supply = target + 2 * point['amps']
            config = ('MOSFET', supply, point['gateV'], 2)
            row = dict(currentA=point['amps'], referenceV=target, supplyV=supply)
            for label, side, fields, binding in [
                    ('idealK3', 'before', {}, None), ('idealK4', 'after', {}, None),
                    ('cardK3', 'before', dict(model='fit.json'), card),
                    ('engineeringK4', 'after', dict(modelLevel='engineering', **params), None)]:
                v = simulate(args, key + '-' + label, side, circuit(*config, **fields), binding)[-1][1]
                row[label] = dict(voltageV=v, absErrorV=abs(v-target), currentA=(supply-v)/2)
            check(row['idealK3'] == row['idealK4'] and row['cardK3'] == row['engineeringK4'],
                  '同参数对照失败。')
            rows.append(row)
        results[mode] = dict(samples=rows, maxAbsErrorV={
            k: max(row[k]['absErrorV'] for row in rows)
            for k in ('idealK3', 'idealK4', 'cardK3', 'engineeringK4')})
    return dict(fit=params, holdout=results)


def thermal(args):
    # 合成的线性温度规律，留出 75 ℃ 作为解析核对点。只验证插值及电路方程。
    cases = {
        'IGBT': (dict(saturationVoltage=1.5, onResistance=0.02),
                 dict(saturationVoltage=1.1, onResistance=0.04)),
        'L': (dict(dcr=0.1), dict(dcr=0.18)),
    }
    result = {}
    for kind, (cold, hot) in cases.items():
        curve = [dict(temperatureC=25, **cold), dict(temperatureC=125, **hot)]
        # 固定 12 V 与 2 Ω 负载，电感端口电压包括 DCR 的压降。
        def project(**values):
            p = circuit(kind, 12, 10 if kind == 'IGBT' else None, 2, modelLevel='engineering', **values)
            if kind == 'L':
                p['components'][2].update(value=100e-6, initialCurrent=0)
                p['experiment'].update(endTime=200e-6, samplePeriod=1e-6, maxStep=100e-9)
            return p

        def reference_v(t):
            if kind == 'IGBT':
                return 12 - 2 * (12-1.3) / (2+0.03)
            return 12 - 2 * (12/2.14) * (1-math.exp(-t*2.14/100e-6))

        at_work = {k: cold[k] + (hot[k]-cold[k]) * 0.5 for k in cold}
        traces = {}
        for name, side, values in [('nominalK3', 'before', cold), ('nominalK4', 'after', cold),
                                    ('manualK3', 'before', at_work),
                                    ('curveK4', 'after', dict(temperatureC=75, temperatureCurve=curve, **cold))]:
            traces[name] = simulate(args, kind + '-' + name, side, project(**values))
        check(traces['nominalK3'] == traces['nominalK4'] and traces['manualK3'] == traces['curveK4'],
              '温度工作点与手工设置的等效参数不符。')
        peak = {k: max(abs(v-reference_v(t)) for t, v in trace) for k, trace in traces.items()}
        check(peak['curveK4'] < (1e-11 if kind == 'IGBT' else 2e-6), '解析电压误差越界。')
        result[kind] = dict(temperatureC=75, curve=curve, expected=at_work,
                            frames=len(traces['curveK4']), maxAbsErrorV=peak)
    return result


def high_side(args):
    """K3 手填常量、K4 温度表，电路和有效参数相同。"""
    folder = args.out / 'high-side'
    folder.mkdir()
    demo = ROOT / 'examples/K4器件温度对照/高边IGBT.ddec'
    before = read(demo)
    q = next(c for c in before['components'] if c['id'] == 'Q1')
    del q['temperatureC'], q['temperatureCurve']
    q.update(saturationVoltage=1.5, onResistance=0.25)
    write(folder / 'manual.ddec', before)
    projects = dict(before=folder / 'manual.ddec', after=demo)
    plans = {}
    for side in SIDES:
        plan, _ = call([getattr(args, side) / 'ddea.exe', 'compile', projects[side], '--target', 'L1', '--explain'])
        plans[side] = plan['planDigest']
        write(folder / (side + '-plan.json'), plan)
    pairs = []
    reference = None
    for index in range(1, args.rounds + 1):
        order = SIDES if index % 2 else SIDES[::-1]
        pair = dict(round=index, order=order, before={}, after={})
        for side in order:
            root = getattr(args, side)
            record = folder / f'{index}-{side}'
            _, pair[side]['runMs'] = call([root / 'ddea.exe', 'run', projects[side], '--out', record])
            meter, _ = call([root / 'kernel_study.exe', projects[side], 'normal'])
            for field in ['advanceMs', 'initMs']:
                pair[side][field] = meter.pop(field)
            rows = list(frames(record))
            check(len(rows) == 401 and meter.pop('planDigest') == plans[side] and
                  rows[0].pop('planDigest') == plans[side], '示例帧数或计划摘要不一致。')
            gate = 'G["Q1"]'
            current = 'I["Q1"]'
            peak = max(abs(v[current] - v[gate] * (10.5/12.25)) for v in (r['values'] for r in rows))
            check(peak < 1e-10 and {r['values'][gate] for r in rows} == {0, 1}, '示例电流超出解析误差。')
            audit = dict(meter=meter, maxAbsErrorA=peak, frameSha256=hashlib.sha256(encoded(rows)).hexdigest(),
                         eventsSha256=sha(record / 'events.jsonl'))
            if reference is None:
                reference = audit
            check(audit == reference, '显式常量与温度表的输出、事件或步数不一致。')
        pairs.append(pair)
    return dict(plans=plans, rounds=args.rounds, pairs=pairs, audit=reference, cli=timing(pairs, 'runMs'),
                init=timing(pairs, 'initMs'), advance=timing(pairs, 'advanceMs'))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--before', type=Path, required=True, help='K3 运行程序目录')
    parser.add_argument('--after', type=Path, required=True, help='K4 运行程序目录')
    parser.add_argument('--out', type=Path, required=True, help='新建的结果目录')
    parser.add_argument('--bin', type=Path, default=ROOT / 'target/release', help='本机 ddea_spice.exe 的目录')
    parser.add_argument('--model', type=Path, required=True, help='本机已授权的 SLPM286 原件')
    parser.add_argument('--dll', type=Path, required=True, help='本机已授权的 ngspice 46 DLL')
    parser.add_argument('--rounds', type=int, default=20, help='高边 IGBT 配对轮数')
    args = parser.parse_args()
    if args.rounds < 1:
        parser.error('配对轮数必须为正。')
    for name, path in vars(args).items():
        if isinstance(path, Path):
            setattr(args, name, path.resolve())
    args.out.mkdir(parents=True, exist_ok=False)
    ref = reference(args)
    report = dict(binaries={side: {exe: sha(getattr(args, side) / exe) for exe in ('ddea.exe', 'ddea_worker.exe')}
                            for side in ('before', 'after')}, reference=ref)
    report['semiconductor'] = semiconductor(args, ref)
    report['thermal'] = thermal(args)
    report['highSide'] = high_side(args)
    report['ok'] = True
    write(args.out / 'summary.json', report)
    print('器件留出工况与温度解析对照通过。')


if __name__ == '__main__':
    main()

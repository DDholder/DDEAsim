"""用本机已授权的 Win46 和 SLPM286 复核单管、双脉冲及同一 L1 的开关窗口。"""
import argparse
import hashlib
import json
import math
import os
from pathlib import Path
import shutil
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[1]
DLL_SHA = 'e5ef5b70cfd08a63cdfdb40fa2b610735921f624c53848363f33b20d05169576'


def check(ok, reason):
    if not ok:
        raise ValueError(reason)


def read(path):
    return json.loads(path.read_bytes())


def run(command, cwd, **kwargs):
    p = subprocess.run(command, cwd=cwd, capture_output=True, timeout=90, **kwargs)
    check(p.returncode == 0 and not p.stderr, p.stderr.decode('utf8', errors='replace'))
    return p.stdout


def single_device_bench(args, work, deck):
    # 截取与器件仿真完全相同的已验证子电路，不另拟合模型参数。
    pre, marker, _ = deck.partition('\nXfree ')
    check(marker and pre.lower().rstrip().endswith('.ends csd18543q3a'), '缺少器件子电路')

    def bench(sources, tran='1e-9 1e-7 0 1e-9'):
        net = '\n'.join([pre, 'Xq vds vgs 0 CSD18543Q3A', sources, '.temp 25',
                         '.options method=gear maxord=2 reltol=1e-5',
                         '.save v(vds) i(vsense) v(vgs)', '.tran ' + tran, '.end']).encode()
        with tempfile.TemporaryDirectory(dir=work) as folder:
            path = Path(folder)
            (path / 'input.cir').write_bytes(net)
            run([args.bin / 'ddea_spice.exe', args.dll, 'input.cir', 'raw.json', DLL_SHA,
                 hashlib.sha256(net).hexdigest()], path, env={'SystemRoot': os.environ['SystemRoot'],
                 'HOME': '.', 'USERPROFILE': '.', 'SPICE_SCRIPTS': '.', 'SPICE_USERINIT_DIR': '.',
                 'SPICE_LIB_DIR': '.', 'OMP_NUM_THREADS': '1'})
            return read(path / 'raw.json')

    return bench


def characterize(args, work, deck):
    bench = single_device_bench(args, work, deck)
    out = {}
    for v, upper in [(4.5, 15.6), (10, 9.9)]:
        w = bench(f'Vgate vgs 0 {v}\nItest 0 n 12\nVsense n vds 0')
        r = w['vdsV'][-1] * 1000 / w['idsA'][-1]
        out[f'Rds{v}V_mOhm'] = r
        check(0 < r <= upper, f'{v} V 导通电阻超出范围：{r}')
    out['Vth_V'] = bench('Itest 0 vds 250u\nVsense vds vgs 0')['vdsV'][-1]
    out['Vsd_V'] = -bench('Vgate vgs 0 0\nItest n 0 12\nVsense n vds 0')['vdsV'][-1]
    check(1.5 <= out['Vth_V'] <= 2.7 and 0 < out['Vsd_V'] <= 1, f'静态工作点偏差：{out}')
    ramp = bench('Vd n 0 PWL(0 0 30u 30)\nVsense n vds 0\nVg vgs 0 0', '5e-9 30e-6 0 5e-9')
    trace = list(zip(ramp['timeS'], ramp['idsA']))
    out['Qoss_nC'] = 5e8 * sum((b-a)*(u+v) for (a, u), (b, v) in zip(trace, trace[1:]))
    # 在 30 V 偏置上施加 10 mV 正弦；对最后两周期的电流取正交分量。
    # 使用实际非等距步长，避免把直流泄漏或相位内的电导计作等效电容。
    for name, sources in {
        'Coss': 'Vd n 0 SIN(30 0.01 1Meg)\nVsense n vds 0\nVg vgs 0 0',
        'Crss': 'Vd vds 0 SIN(30 0.01 1Meg)\nVsense vgs 0 0',
        'Ciss': 'Vd vds 0 30\nVg n 0 SIN(0 0.01 1Meg)\nVsense n vgs 0',
    }.items():
        w = bench(sources, '1e-9 4e-6 0 1e-9')
        omega = math.tau * 1e6
        pairs = [(t, i * math.cos(t * omega)) for t, i in zip(w['timeS'], w['idsA']) if t >= 2e-6]
        q = sum((b-a)*(u+v) for (a, u), (b, v) in zip(pairs, pairs[1:]))
        out[name + '_pF'] = 1e12 * q / (0.01 * omega * (pairs[-1][0] - pairs[0][0]))
    out['aboveDatasheetMax'] = [k for k, limit in {'Ciss_pF': 1150, 'Coss_pF': 218, 'Crss_pF': 6.2}.items()
                                if out[k] > limit]
    check(all(v > 0 for k, v in out.items() if k.endswith(('_pF', '_nC'))), '电荷或电容量无效')
    return out


def transient(args, work, path, name, short):
    folder = work / name
    command = [args.bin / 'ddea.exe', 'device', path, '--out', folder, '--spice', args.dll, '--sha256', DLL_SHA]
    if short:
        command.extend(['--record', args.record, '--window', work / 'window.json'])
    m = json.loads(run(command, work))
    w = read(folder / 'waves.json')
    check(m['ok'] and m['model']['origin'] == 'TI SLPM286' and m['model']['calibration'] == 'unverified'
          and m['diff']['probes']['Vsw'] == 'SW-0' and m['openLoop'] == short, '原厂模型或测点不符')
    check(not (folder / 'solver.log').stat().st_size, '求解器产生了警告')
    if short:
        check(m['initialization']['preRunVerified'] and m['replay']['source']['runId'] ==
              read(args.record / 'manifest.json')['runId'], '短窗来源或预运行不符')
    sw = w['vswV']
    check(len(sw) == m['samples'] and max(sw) - min(sw) > 20, '开关电压未完成换流')
    return dict(samples=len(sw), swMin=min(sw), swMax=max(sw), vdsMax=max(w['vdsV']),
                freeMax=max(sw) if short else 24 - min(sw), idMax=max(w['idsA']), idMin=min(w['idsA']),
                eOn_nJ=m['metrics']['eOnJ'] * 1e9, eOff_nJ=m['metrics']['eOffJ'] * 1e9)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--bin', type=Path, default=ROOT / 'target/release', help='本机可执行目录')
    parser.add_argument('--dll', required=True, type=Path, help='已授权的 ngspice 46 DLL')
    parser.add_argument('--model', required=True, type=Path, help='SLPM286 中的原件')
    parser.add_argument('--record', required=True, type=Path, help='标准 Buck 的 L1 运行目录')
    args = parser.parse_args()
    args.bin, args.dll, args.record = args.bin.resolve(), args.dll.resolve(), args.record.resolve()
    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp)
        shutil.copyfile(args.model, work / 'CSD18543Q3A.LIB')
        (work / 'window.json').write_text('{"startTick":99990,"endTick":100085,"preRunTicks":20}')
        card = work / 'device.json'
        report = {}
        for suffix in ['', '-fast']:
            config = read(ROOT / f'tests/platform/p4/csd18543q3a{suffix}.json')
            for factor in (1, 0.5):
                config['stepS'] = 1e-9 * factor
                card.write_text(json.dumps(config))
                if not report:
                    plan = json.loads(run([args.bin / 'ddea.exe', 'device-preview', card], work))
                    report['static'] = characterize(args, work, plan['netlist'])
                for kind in ('dpt', 'buck'):
                    key = kind + suffix
                    r = transient(args, work, card, f'{key}-{factor}', kind == 'buck')
                    report.setdefault(key, []).append(r)
                    check((r['freeMax'] >= 60) == bool(suffix), f'{key} 对管过压判定变化：{r}')
                    if factor == 0.5:
                        for prop in ('vdsMax', 'freeMax', 'idMax', 'eOn_nJ', 'eOff_nJ'):
                            check(math.isclose(r[prop], report[key][0][prop], rel_tol=0.02),
                                  f'{key} {prop} 减半步长变化超过 2%：{report[key]}')
        print(json.dumps(report, indent=2))


if __name__ == '__main__':
    main()

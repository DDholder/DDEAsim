"""G3 首轮软件联调：闭环记录独立复算、P4 求解与桌面消费；不代表工程验收放行。"""
import argparse
import json
import math
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

from recalc_a2 import compute_thd
from verify_p4 import CLI, ROOT, TESTS, check, digest, read, verify as verify_devices


def invoke(work, name, *args, expected=0):
    path = work / (name + '.json')
    with path.open('xb') as out:
        result = subprocess.run([CLI, *args], cwd=ROOT, stdout=out, timeout=180)
    check(result.returncode == expected, f'{name} 退出码 {result.returncode}，请检查 {path}')
    data = read(path)
    check(data['ok'] is (expected == 0), f'{name} 状态与退出码矛盾')
    return data


def check_spectrum(trace, spectrum):
    # 周期积分均值已经是 50 kHz 的单元平均，不能再对相邻均值作线性插值。
    samples = [(i / 50000, 'continuous', r['mean_current_a']) for i, r in enumerate(trace)]
    samples.append((0.2, 'continuous', samples[-1][2]))
    ref = compute_thd('current_a', 'discrete', samples, {
        'fundamentalHz': 50, 'cycleCount': 10, 'minHarmonic': 2, 'maxHarmonic': 40,
        'resampleRateHz': 50000, 'antialiasStrategy': 'cell_average_boxcar',
    })
    peaks = [ref['fundamentalAmplitude']] + [math.sqrt(2) * ref['harmonicRms'][str(i)] for i in range(2, 41)]
    actual = [spectrum['fundamental_peak_a'], *spectrum['harmonic_peaks_a']]
    error = max(abs(x - y) for x, y in zip(peaks, actual, strict=True))
    check(error < 1e-9 and abs(ref['thdRatio'] - spectrum['ratio']) < 1e-10, '谐波复算不一致')
    return {'thdPercent': ref['thdPercent'], 'fundamentalPeakA': peaks[0], 'maxPeakErrorA': error,
            'harmonicRmsA': ref['harmonicRms'], 'resampleRateHz': ref['resampleRateHz']}


def check_trace(data, case):
    rows = data['trace']
    check(len(rows) == data['periods'] == 10000 and data['duration_ns'] == 200000000, '记录长度错误')
    check(data['replay']['identical'] and data['pwm'] == {'period_ns': 20000, 'dead_time_ns': 200},
          '续算或调制配置错误')
    last_on = {}
    blocked = []
    for i, row in enumerate(rows):
        s, gates, control = row['sample'], row['gates'], row['control']
        tick = data['first_tick'] + i
        check(s['tick'] == tick == control['current_tick'], f'第 {i} 拍时钟错位')
        if i:
            prev = rows[i - 1]['end']
            check(s['current_a'] == prev['current_a'] and s['vdc_v'] == prev['bus_v'], f'第 {i} 拍未使用功率级反馈')
        check(gates['input']['boost_duty'] == control['duty'] and
              gates['blocked'] == (s['fault'] or not row['pll']['locked']), f'第 {i} 拍控制与调制不一致')
        if gates['blocked']:
            blocked.append(i)
        now = tick * 20000
        for seg in gates['segments']:
            check(seg['start_ns'] == now < seg['end_ns'], f'第 {i} 拍门极区间不连续')
            for arm in ('fast', 'line'):
                hi, lo = seg[arm + '_high'], seg[arm + '_low']
                check(not (hi and lo) and not (gates['blocked'] and (hi or lo)), f'第 {i} 拍直通或封波失败')
                if hi or lo:
                    if arm in last_on and last_on[arm][0] != hi:
                        check(now - last_on[arm][1] >= 200, f'第 {i} 拍死区不足 200 ns')
                    last_on[arm] = hi, seg['end_ns']
            now = seg['end_ns']
        check(now == (tick + 1) * 20000, f'第 {i} 拍门极未覆盖整拍')

    energy = data['energy']
    for key in ('input_j', 'output_j', 'loss_j', 'stored_delta_j'):
        check(abs(math.fsum(r[key] for r in rows) - energy[key]) < 1e-8, f'{key} 汇总不一致')
    a, b = rows[0]['sample'], rows[-1]['end']
    stored = 0.5 * (1e-3 * (b['current_a']**2 - a['current_a']**2) + 680e-6 * (b['bus_v']**2 - a['vdc_v']**2))
    check(abs(stored - energy['stored_delta_j']) < 1e-8 and
          abs(energy['input_j'] - energy['output_j'] - energy['loss_j'] - stored) < 1e-4, '能量平衡超差')
    check(len(blocked) == data['blocked_periods'], '封波统计不一致')
    result = {k: data[k] for k in ('first_tick', 'periods', 'locked_periods', 'blocked_periods', 'energy', 'solver', 'replay')}
    if case == 'warm':
        check(not blocked and data['zero_crossings'] == 20 and data['first_tick'] > 0, '暖态未连续锁定或换向错误')
        # 不依赖程序返回的 stable 标志：按每个工频周期首尾和均值独立核对。
        for i in range(0, len(rows), 1000):
            line = rows[i:i + 1000]
            start, end = line[0]['sample'], line[-1]['end']
            check(abs(end['current_a'] - start['current_a']) <= 0.005 and
                  abs(end['bus_v'] - start['vdc_v']) <= 0.02 and
                  abs(math.fsum(r['sample']['vdc_v'] for r in line) / 1000 - 400) <= 0.5,
                  f'第 {i // 1000 + 1} 个工频周期不满足稳态条件')
        result['spectrum'] = check_spectrum(rows, data['thd'])
        result['meanBusV'] = math.fsum(r['sample']['vdc_v'] for r in rows) / len(rows)
    elif case == 'cold':
        check(data['thd'] is None and a['tick'] == a['current_a'] == a['vdc_v'] == 0 and
              0 < len(blocked) < len(rows) and blocked == list(range(len(blocked))), '零态启动或锁相顺序错误')
    else:
        check(data['thd'] is None and blocked == list(range(4497, 4503)) and
              rows[4503]['gates']['fault_cleared'], '跨零封波或恢复不一致')
    return result


def check_desktop(work, sweep):
    sys.path.insert(0, str(ROOT / 'crates/desktop/tests'))
    from webview2_a4 import A3_FIXTURES, HOST, serve_and_run
    check(HOST.samefile(CLI.with_name('desktop_host.exe')), '必须验证本次构建的桌面宿主')
    project = work / 'project'
    shutil.copytree(A3_FIXTURES / 'v06_buck_coupled', project)
    summary = work / 'batch/summary.json'
    comparison = work / 'comparison.json'
    limited_config = work / 'limited-input.json'
    limited_config.write_text(json.dumps(dict(read(TESTS / 'control/c4/sweep.json'), output_limit=0.025)), encoding='utf-8')
    limited = invoke(work, 'limited', 'sweep', limited_config)
    limited_report = work / 'limited-report.json'
    failed = work / 'failed-window'
    failed.mkdir()
    bad = read(work / 'single-window/manifest.json')
    bad.update(ok=False, status='failed')
    (failed / 'manifest.json').write_text(json.dumps(bad), encoding='utf-8')
    shutil.copyfile(work / 'single-window/waves.json', failed / 'waves.json')
    ui = serve_and_run(project / 'buck_coupled.ddec', {
        'scenario': 'g3', 'summaryPath': str(summary), 'failedPath': str(failed),
        'sweepText': json.dumps(sweep), 'reportPath': str(comparison),
        'limitedText': json.dumps(limited), 'limitedPath': str(limited_report),
    })
    exported = read(comparison)
    source = {r['caseId']: r for r in read(summary)['cases']}
    check(ui['ids'] == sorted(source) == ['buck', 'pulse', 'window'], '工况顺序错误')
    for batch in (ui['batch'], exported['batchSummary']):
        check(batch['allPassed'] and [r['caseId'] for r in batch['cases']] == ui['ids'], '批次导入或导出不一致')
        for r in batch['cases']:
            raw = source[r['caseId']]
            check(r['status'] == 'completed' and r['runId'] == raw['runId'] and
                  math.isclose(r['elapsedMs'], raw['elapsedMs'], rel_tol=1e-12), '调度标识或耗时不一致')
            if r['caseId'] != 'buck':
                check(r['peakMemoryBytes'] == raw['result']['process']['peakWorkerBytes'], '工作进程峰值不一致')
    for name in ('pulse', 'window'):
        actual, ref = ui[name], source[name]['result']
        check(actual['source'] == 'p4' and actual['runId'] == ref['runId'] and actual['openLoopReplay'] == ref['openLoop'],
              f'{name} 求解来源错误')
        check(set(actual['samples']) == {ref['samples']}, f'{name} 波形长度不一致')
        for key in ('vdsPeakV', 'eOnJ', 'eOffJ'):
            check(math.isclose(actual['metrics'][key], ref['metrics'][key], rel_tol=1e-10), f'{name} {key} 不一致')
    check(ui['originRunId'] == source['window']['result']['replay']['source']['runId'], '短窗叠加到了不同的 L1 记录')
    check(all('开环重放（不向 L1 反馈）' in ui[k] for k in ('banner', 'independentBanner')), '缺少永久开环标记')
    f = ui['failed']
    check(f['status'] == 'failed' and f['diagnostic'] and f['metrics'] is None and f['signals'] == 0 and
          not f['canOverlay'] and not f['staleWave'], '失败记录不得沿用成功结果')
    for overlay in (ui['overlay'], exported['sweepOverlay']):
        curves = {c['sourceKind']: c for c in overlay['curves']}
        check(overlay['ok'] and len(overlay['curves']) == 2 and set(curves) == {'L0_analytical', 'software'}, '软件来源误标')
        for source_kind, key in [('L0_analytical', 'l0'), ('software', 'injected')]:
            curve = curves[source_kind]
            origin = curve['operatingCondition']['c4']
            check(origin['hardwareStatus'] == 'pending' and
                  origin['original']['source_id'] == sweep[key]['original']['source_id'], '曲线来源或实测状态丢失')
            for point, raw in zip(curve['validPoints'], sweep[key]['original']['points'], strict=True):
                check(abs(point['freqHz'] * math.tau - raw['frequency']) < 1e-8 and
                      abs(point['magDb'] - raw['gain']) < 1e-8 and abs(point['phaseDeg'] - raw['phase']) < 1e-8,
                      f'{key} 扫频幅相或单位错误')
            check(any(abs((x.get('phaseMarginDeg') or 0) - 120) < 0.01 for x in curve['crossovers']), '参考对象相位裕度错误')
    curves = read(limited_report)['sweepOverlay']['curves']
    injected, = (c for c in curves if c['sourceKind'] == 'software')
    missing = [t['omega_rad_s'] for t in limited['trials'] if t['response'] is None]
    check(missing and injected['missingBands'] and [p['omegaRadS'] for p in injected['invalidPoints']] == missing and
          all(p['magDb'] is None and p['phaseDeg'] is None for p in injected['invalidPoints']), '限幅缺口被填补')
    return {'caseIds': ui['ids'], 'failedRecord': f, 'banner': ui['banner'], 'sweepPoints': len(sweep['trials']),
            'limitedRadS': missing,
            'comparisonSha256': digest(comparison), 'hostSha256': digest(HOST)}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--spice', type=Path, default=os.getenv('DDEA_NGSPICE'))
    parser.add_argument('--sha256', default=os.getenv('DDEA_NGSPICE_SHA256'))
    parser.add_argument('--pfc-only', action='store_true', help='仅检查闭环，不运行器件与桌面')
    args = parser.parse_args()
    if not args.pfc_only and not (args.spice and args.sha256):
        parser.error('请指定已授权的 --spice、--sha256 或仅运行 --pfc-only')
    base = ROOT / 'target/acceptance'
    base.mkdir(parents=True, exist_ok=True)
    work = Path(tempfile.mkdtemp(prefix='g3-', dir=base))
    print('联调证据：', work, flush=True)
    report = {'ok': False, 'scope': 'pfc' if args.pfc_only else 'g3-software-integration',
              'g3Accepted': False, 'hardwareStatus': 'pending', 'cliSha256': digest(CLI), 'pfc': {}}
    try:
        for case in ('warm', 'cold', 'fault'):
            data = invoke(work, case, 'g3-pfc', TESTS / f'g3/pfc/{case}.json')
            report['pfc'][case] = check_trace(data, case)
            del data
        bad = invoke(work, 'invalid', 'g3-pfc', TESTS / 'control/c4/pfc.json', expected=2)
        check('trace' not in bad and bad['diagnostics'][0]['code'] == 'pfc.closed_loop', '不可误用固定回放配置')
        if not args.pfc_only:
            sweep = invoke(work, 'sweep', 'sweep', TESTS / 'control/c4/sweep.json')
            check(sweep['hardware_status'] == 'pending', '无样机数据不得标记为实测')
            report['devices'] = verify_devices(work, ['--spice', args.spice.resolve(), '--sha256', args.sha256], 0)
            report['desktop'] = check_desktop(work, sweep)
        check(report['cliSha256'] == digest(CLI), '验证中途程序已发生变更')
        report['ok'] = True
    except Exception as error:
        report['failure'] = str(error)
        raise
    finally:
        (work / 'report.json').write_text(json.dumps(report, ensure_ascii=False, indent=2, allow_nan=False), encoding='utf-8')
    print('通过：', report['scope'], '（不代表 G3 放行）')


if __name__ == '__main__':
    main()

"""UC26 独立核对。电感真实边界、锁存样本和用于谐波分析的单元均值分别处理。"""
import math

from verify_g3 import check, check_trace


def _close(x, y, field, tol=1e-10):
    check(abs(x - y) < tol, f'PFC {field} 复算不符，实际 {x}，预期 {y}')


def _storage(i, v):
    return (0.001 * i * i + 680e-6 * v * v) / 2


def _stable(line):
    return (abs(line['delta_a']) <= 0.005 and abs(line['delta_v']) <= 0.02
            and abs(line['mean_bus_v'] - 400) <= 0.5)


def _stability(rows, data):
    history = data['stability']
    warm = history['warmup']
    check(history['consecutive_lines'] == 3 and history['max_delta_a'] == 0.005
          and history['max_delta_v'] == 0.02 and history['max_mean_error_v'] == 0.5,
          'PFC 稳态判据改变')
    n = len(warm)
    check(n * 1000 == data['first_tick'] and n * 20_000_000 == data['warmup_ns'],
          'PFC 预热时间与记录窗口不符')
    prev = data['warmup_last']
    if data['design']['start'] == 'cold':
        check(n == 0 and prev is None, '冷启动不得继承预热状态')
    else:
        check(3 <= n <= 80 and prev['sample']['tick'] == n * 1000 - 1
              and not prev['gates']['blocked'], 'PFC 缺少完整预热末拍')
        stable = 0
        for i, line in enumerate(warm):
            check(line['first_tick'] == i * 1000 and (not line['stable'] or _stable(line)),
                  f'PFC 预热第 {i + 1} 周期稳态判断有误')
            stable = stable + 1 if line['stable'] else 0
            check((stable == 3) == (i == n - 1), 'PFC 未在首次连续三个稳定周期后截窗')
        for change, key in [('delta_a', 'current_a'), ('delta_v', 'bus_v')]:
            _close(math.fsum(line[change] for line in warm), prev['end'][key], '预热末态 ' + key)
    check(len(history['window']) == 10, 'PFC 记录窗口不足十个工频周期')
    for i, line in enumerate(history['window']):
        cycle = rows[i * 1000:(i + 1) * 1000]
        first, end = cycle[0], cycle[-1]['end']
        check(first['sample']['tick'] == line['first_tick'], '工频周期首拍错位')
        _close(line['delta_a'], end['current_a'] - first['boundary_current_a'], '同相位电流差')
        _close(line['delta_v'], end['bus_v'] - first['sample']['vdc_v'], '同相位母线差')
        _close(line['mean_bus_v'], math.fsum(x['sample']['vdc_v'] for x in cycle) / 1000, '周期均压')
        check(line['stable'] == (_stable(line) and not any(r['gates']['blocked'] for r in cycle)),
              'PFC 记录窗口稳定判据不一致')


def _gates(row, last, fault):
    sample, gates, control = row['sample'], row['gates'], row['control']
    tick = sample['tick']
    t = tick * 20_000
    positive = tick % 1000 < 500
    cross = tick != 0 and tick % 500 == 0
    active = row['pll']['locked'] and not fault
    ac = 230 * math.sqrt(2) * math.sin(math.tau * (tick % 1000) / 1000)
    _close(sample['vac_v'], ac, '交流侧电压')
    check((math.copysign(1, sample['vac_v']) > 0) == positive, f'第 {tick} 拍电压极性错误')
    check(gates['zero_crossing'] == cross and sample['fault'] == control['fault'] == fault
          and gates['blocked'] == (not active) and control['enabled'] == active
          and gates['fault_cleared'] == bool(last and last['sample']['fault'] and not fault)
          and gates['input']['start_ns'] == t and gates['input']['enabled'] == active
          and gates['input']['polarity'] == ('Positive' if positive else 'Negative')
          and gates['input']['fault'] == fault, f'第 {tick} 拍保护或极性有误')
    # 占空比限制在 2% 至 98%，两个指令区间均大于 200 ns 死区。
    if active:
        compare = t + math.floor(control['duty'] * 20_000 + 0.5)
        charge = (not positive, positive)
        blank = cross or last is None or last['gates']['blocked']
        expected = [(t + 200, False, False, *( (False, False) if blank else charge)),
                    (compare, *charge, *charge),
                    (compare + 200, False, False, *charge),
                    (t + 20_000, *reversed(charge), *charge)]
    else:
        expected = [(t + 20_000, False, False, False, False)]
    actual = [(s['end_ns'], s['fast_high'], s['fast_low'], s['line_high'], s['line_low'])
              for s in gates['segments']]
    check(expected == actual, f'第 {tick} 拍四路实际门极与占空比、换向或死区不符')


def _pi(row, last, loops):
    sample, control = row['sample'], row['control']
    old = last['control'] if last is not None else {}
    tick = sample['tick']
    enabled = not row['gates']['blocked']
    outer = enabled and tick % 50 == 0
    peak = old.get('published_peak_a', 6.1899837546)
    check(control['outer_updated'] == outer and control['peak_a'] == peak
          and control['peak_tick'] == old.get('outer_tick')
          and control['outer_tick'] == (tick if outer else old.get('outer_tick')),
          f'第 {tick} 拍外环采样或同拍发布有误')

    def step(name, fire, bias, error, dt, lower, upper, held):
        integral = old.get(name + '_integral', 0.)
        output, limited, frozen = held, False, not enabled
        if fire:
            change = loops[name + '_ki'] * dt * error
            base = bias + loops[name + '_kp'] * error
            trial = base + integral + change
            frozen = (trial > upper and change > 0) or (trial < lower and change < 0)
            if not frozen:
                integral += change
            output = min(upper, max(lower, base + integral))
            limited = output != base + integral
        _close(control[name + '_integral'], integral, f'第 {tick} 拍 {name} 积分')
        check(control[name + '_frozen'] == frozen and control[name + '_limited'] == limited,
              f'第 {tick} 拍 {name} 抗饱和或限幅错误')
        return output, limited

    published, v_limited = step('voltage', outer, 6.1899837546, 400 - sample['vdc_v'],
                                0.001, 0, 20, peak)
    reference = peak * math.sin(row['pll']['phase_rad']) if enabled else 0
    error = reference - sample['current_a'] if enabled else 0
    boost = error if tick % 1000 < 500 else -error
    bias = 1 - abs(sample['vac_v']) / sample['vdc_v'] if enabled else 0
    duty, i_limited = step('current', enabled, bias, boost, 1 / 50000, 0.02, 0.98, 0)
    for key, expected in [('published_peak_a', published), ('reference_a', reference),
                          ('error_a', error), ('boost_error_a', boost), ('feedforward', bias),
                          ('duty', duty)]:
        _close(control[key], expected, f'第 {tick} 拍 {key}')
    return v_limited, i_limited


def _reference(rows, summary, case, original):
    design = summary['design']
    check(original['solver']['method'] == 'segmented_rk4'
          and all(design.get(k) == original['design'].get(k) for k in ('load_ohm', 'start', 'fault'))
          and all(original[k] == summary[k] for k in ('loops', 'pwm', 'pll')),
          '原分段 RK4 对照工况或控制参数不一致')
    ref = check_trace(original, case)
    trace = original['trace']
    gates = [i for i, (a, b) in enumerate(zip(rows, trace, strict=True))
             if a['gates']['segments'] != b['gates']['segments']]
    return {
        'method': original['solver']['method'], 'firstDifferentGate': next(iter(gates), None),
        'differentGatePeriods': len(gates),
        'meanBusDeltaV': summary['mean_bus_v'] - math.fsum(r['sample']['vdc_v'] for r in trace) / len(trace),
        'thdDeltaPoints': (summary['thd']['ratio'] * 100 - ref['spectrum']['thdPercent']
                           if case == 'warm' else None),
        'peakDeltaA': summary['peak_abs_current_a'] - max(r['peak_abs_current_a'] for r in trace),
        'warmupDeltaNs': summary['warmup_ns'] - original['first_tick'] * 20_000,
        'maxCurrentDeltaA': max(abs(a['boundary_current_a'] - b['sample']['current_a'])
                                for a, b in zip(rows, trace, strict=True)),
        'maxBusDeltaV': max(abs(a['sample']['vdc_v'] - b['sample']['vdc_v'])
                            for a, b in zip(rows, trace, strict=True)),
        'energyDeltaJ': {k: summary['energy'][k] - value for k, value in ref['energy'].items()},
    }


def audit(rows, summary, replay, original=None) -> dict:
    """核验正式窗口与重放结果；原 RK4 仅用于基准差异报告。"""
    check(len(rows) == 10_000 and replay['identical'] is True, 'PFC 正式窗口或重放不完整')
    design = summary['design']
    mode = design.get('currentSource', 'boundary')
    case = 'fault' if design.get('fault') else design['start']
    check(mode in ('boundary', 'previousMean', 'previousTimed'), 'PFC 电流反馈模式无效')
    check(case != 'fault' or design['fault'] == [4497, 4503], 'PFC 跨零故障窗口不符')
    check(summary['loops'] == {
        'sample_hz': 50000, 'line_hz': 50, 'outer_divider': 50, 'use_new_peak': False,
        'target_v': 400, 'initial_peak_a': 6.1899837546, 'min_peak_a': 0, 'max_peak_a': 20,
        'voltage_kp': design.get('voltageKp', 0.1), 'voltage_ki': design.get('voltageKi', 2),
        'current_kp': 0.02, 'current_ki': 20, 'min_duty': 0.02, 'max_duty': 0.98,
    }, 'PFC 生效增益或调度频率与工况不一致')
    check(summary['solver']['method'] == 'segmented_gauss_legendre4'
          and summary['solver']['max_step_ns'] == 500, 'PFC 未采用联合四阶求解器')
    _stability(rows, summary)

    # G3 复算口径要求 sample.current_a 是瞬时状态，仅传入该口径的浅副本。
    # 原始行保留真正进入控制器的锁存样本，由下面的逐拍 PI 和历史对照单独验证。
    physical = [dict(row, sample=dict(row['sample'], current_a=row['boundary_current_a']))
                for row in rows]
    g3 = check_trace(dict(summary, trace=physical, replay=replay), case)
    last = summary['warmup_last']
    voltage_clips = current_clips = 0
    for i, row in enumerate(rows):
        s = row['sample']
        if last is None:
            check(s['current_a'] == row['boundary_current_a'] == s['vdc_v'] == 0, '冷启动初态有误')
        else:
            check(last['end']['current_a'] == row['boundary_current_a']
                  and last['end']['bus_v'] == s['vdc_v'], f'第 {i} 拍物理边界不连续')
            feedback = {'previousMean': last['mean_current_a'],
                        'previousTimed': last['timed_current_a'],
                        'boundary': last['end']['current_a']}[mode]
            check(s['current_a'] == feedback and math.isfinite(feedback), f'第 {i} 拍输入未取自指定历史')
        check((row['timed_current_a'] is not None) == (mode == 'previousTimed'),
              f'第 {i} 拍定时锁存模式不一致')
        _gates(row, last, case == 'fault' and 4497 <= i < 4503)
        v, a = _pi(row, last, summary['loops'])
        voltage_clips += v
        current_clips += a
        stored = (_storage(row['end']['current_a'], row['end']['bus_v'])
                  - _storage(row['boundary_current_a'], s['vdc_v']))
        _close(row['stored_delta_j'], stored, f'第 {i} 拍储能', 1e-8)
        check(row['peak_abs_current_a'] >= max(abs(row['boundary_current_a']), abs(row['end']['current_a'])),
              f'第 {i} 拍峰值低于边界电流')
        last = row

    bus = math.fsum(r['sample']['vdc_v'] for r in rows) / len(rows)
    peak = max(r['peak_abs_current_a'] for r in rows)
    _close(summary['mean_bus_v'], bus, '平均母线电压')
    _close(summary['peak_abs_current_a'], peak, '电流峰值')
    check(voltage_clips == summary['voltage_limited_periods']
          and current_clips == summary['current_limited_periods'], 'PFC 限幅次数不一致')
    check(sum(r['pll']['locked'] for r in rows) == summary['locked_periods']
          and sum(r['gates']['zero_crossing'] for r in rows) == summary['zero_crossings'],
          'PFC 锁相或过零次数不一致')
    for key in ('commutations', 'zero_crossings', 'accepted', 'rejected', 'roots', 'requests', 'factorizations'):
        check(sum(r[key] for r in rows) == summary['solver'][key], f'PFC 求解统计 {key} 不一致')
    energy = g3['energy']
    stored = (_storage(rows[-1]['end']['current_a'], rows[-1]['end']['bus_v'])
              - _storage(rows[0]['boundary_current_a'], rows[0]['sample']['vdc_v']))
    _close(energy['imbalance_j'], energy['input_j'] - energy['output_j'] - energy['loss_j'] - stored,
           '首尾储能与平衡差', 1e-8)
    # check_trace 的暖态分支调用 check_spectrum，按单元均值独立复算基波和 2 至 40 次谐波。
    spectrum = g3.get('spectrum', {})
    percent = spectrum.get('thdPercent')
    if case == 'warm' and design['load_ohm'] == 160 and mode == 'boundary' and (
            summary['loops']['voltage_kp'], summary['loops']['voltage_ki']) == (0.1, 2):
        check(abs(bus - 399.9991) <= 0.001 and abs(percent - 6.80465) <= 0.001,
              '160 Ω 标称暖态均压或 THD 偏离基准')
    return {
        'periods': len(rows), 'solver': summary['solver']['method'], 'meanBusV': bus,
        'peakAbsCurrentA': peak, 'thdPercent': percent, 'fundamentalPeakA': spectrum.get('fundamentalPeakA'),
        'maxPeakErrorA': spectrum.get('maxPeakErrorA'), 'warmupNs': summary['warmup_ns'],
        'blockedPeriods': summary['blocked_periods'], 'lockedPeriods': summary['locked_periods'],
        'voltageLimitedPeriods': voltage_clips, 'currentLimitedPeriods': current_clips, 'energy': energy,
        'reference': _reference(rows, summary, case, original) if original is not None else None,
    }

"""Check the fixed-card V08 report from ddea_llc (stdout or a saved JSON)."""
import json
import math
import sys
from pathlib import Path


def check(report):
    assert report['schema'] == 'ddea.llc/1' and report['synthetic'] is True
    assert report['passed'] is True
    assert [report[f'{k}_step_ns'] for k in ('coarse', 'fine', 'reference')] == [50, 25, 0.5]
    assert [report[f'{k}_dead_subdivisions'] for k in ('coarse', 'fine')] == [10, 20]
    assert [(b['kind'], b['lower_ns'], b['upper_ns']) for b in report['boundaries']] == [
        ('failed_to_critical', 143, 144), ('first_clamp', 145.1, 145.2),
        ('critical_to_established', 155, 156)]
    grid = {(f, r, 200) for f in (90000, 100000, 120000) for r in (5, 10, 20)}
    grid.update((100000, 10, d) for d in (50, 143, 144, 145.1, 145.2, 150, 155, 156))
    grid.add((90000, 5, 500))
    maxima = {}
    for point in report['points']:
        key = tuple(point[k] for k in ('requested_hz', 'load_ohm', 'dead_time_ns'))
        grid.remove(key)
        assert point['passed'] and point['settled'], key
        assert point['accepted_steps']['fine'] > point['accepted_steps']['coarse'] > 0
        period = 2 * round(5e9 / point['requested_hz'])
        assert point['period_ticks'] == period and point['actual_hz'] == 1e10 / period
        for field, left, right, limit in [('step_error', 'coarse', 'fine', 'step_limits'),
                                          ('reference_error', 'fine', 'reference', 'reference_limits'),
                                          ('coarse_reference_error', 'coarse', 'reference', 'reference_limits')]:
            for side in ('high', 'low'):
                a, b = point[left][side], point[right][side]
                assert a['verdict'] == b['verdict'] and point[field][side]['verdict_match']
                assert (a['clamp_ns'] > 0) == (b['clamp_ns'] > 0)
                assert math.isclose(a['margin_ns'], a['clamp_ns'] - 5., abs_tol=1e-12)
                for k in ('gain', 'phase_deg', 'vds_v', 'clamp_ns', 'margin_ns', 'available_nc', 'required_nc', 'current_a'):
                    x, y, err = (point[q] if k in ('gain', 'phase_deg') else point[q][side]
                                 for q in (left, right, field))
                    assert abs(x[k] - y[k]) == err[k] <= report[limit][k], (key, side, field, k)
                    peak = maxima.setdefault(field, {})
                    peak[k] = max(peak.get(k, 0), err[k])
                if key == (90000, 5, 500):
                    assert a['available_nc'] > a['required_nc'] and a['current_a'] < 0
                    assert a['verdict'] == 'Failed' and a['vds_v'] > 14 and a['clamp_ns'] == 0
    assert not grid, grid

    # Check the actual old-shadow load and every observed edge, including the
    # all-off edges. Each row ends one accepted interval; the right gate drives
    # the next interval, but not the pre-turn-on measurement on this row.
    loads, trace = report['loads'], report['waveform']
    assert report['tick_s'] == 1e-10 and len(loads) == 65
    assert loads[4]['write_hz'] == 120000 and loads[4]['active_write_tick'] is None
    assert loads[4]['actual_hz'] == 100000 and loads[4]['shadow_hz'] == loads[5]['actual_hz']
    assert loads[5]['active_write_tick'] == loads[4]['load_tick'] == 400000
    assert loads[5]['load_tick'] == 500000 and loads[5]['actual_hz'] == 1e10 / 83334
    assert trace[0]['time_s'] == loads[2]['time_s'] and trace[-1]['time_s'] == loads[9]['time_s']
    expected, probes = [], {}
    for load in loads[2:9]:
        start, high, off, low = (load[k] for k in ('load_tick', 'high_tick', 'high_off_tick', 'low_tick'))
        assert high - start == low - off == 2000 and off - start == load['period_ticks'] // 2
        expected.extend([(start, 0, 0), (high, 1, 0), (off, 0, 0), (low, 0, 1)])
        for tick, side in ((high, 'high'), (low, 'low')):
            probes[tick] = (side, load['measurement'][side])
    expected.append((loads[9]['load_tick'], 0, 0))
    observed = []
    previous = (0, 1)
    t = 0
    dwell_ns = 0
    for row in trace:
        assert row['time_s'] > t and (row['high_left'], row['low_left']) == previous
        if previous == (0, 0) and row['clamp']:
            dwell_ns += (row['time_s'] - t) * 1e9
        else:
            dwell_ns = 0
        t = row['time_s']
        gates = (row['high'], row['low'])
        assert gates != (1, 1) and row['clamp'] in (-1, 0, 1)
        if gates != previous:
            observed.append((t * 1e10, *gates))
            if any(gates):
                side, probe = probes.pop(round(t * 1e10))
                assert previous == (0, 0)
                assert row[f'vds_{side}_v'] == probe['vds_v']
                assert row['ir_a'] * (-1 if side == 'high' else 1) == probe['current_a']
                rail = 1 if side == 'high' else -1
                assert math.isclose(dwell_ns if row['clamp'] == rail else 0,
                                    probe['clamp_ns'], abs_tol=1e-8)
        previous = gates
        assert row['vds_low_v'] == row['switch_v']
        assert math.isclose(row['switch_v'], 100 - row['vds_high_v'], abs_tol=1e-12)
        assert math.isclose(row['primary_v'], 40 * (row['ir_a'] - row['im_a']), abs_tol=1e-8)
        assert row['frequency_hz'] == loads[4 if t < loads[5]['time_s'] else 5]['actual_hz']
    assert not probes and len(expected) == len(observed)
    for (tick, h, l), (actual, ah, al) in zip(expected, observed):
        assert abs(tick - actual) < 1e-8 and (h, l) == (ah, al)
    print(json.dumps({'points': len(report['points']), 'waveform': len(trace), 'edges': len(observed),
                      'max_errors': maxima}, indent=2))


if __name__ == '__main__':
    if not __debug__:
        sys.exit('Run without -O: assertions are required')
    check(json.loads(Path(sys.argv[1]).read_text(encoding='utf-8-sig')) if sys.argv[1:] else json.load(sys.stdin))

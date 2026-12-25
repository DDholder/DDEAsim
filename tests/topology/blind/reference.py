"""按盲样的支路方程和 KCL 直接解有理数线性方程，独立于候选求解器。"""
from fractions import Fraction as F
from harness import ensure


def solve(parts, latched):
    nodes = sorted({node for _, a, b, *_ in parts for node in (a, b)} - {'0'})
    count = len(nodes) + len(parts)
    matrix = [[F(0)] * (count + 1) for _ in range(count)]
    for j, (kind, p, n, *param) in enumerate(parts):
        col = len(nodes) + j
        row = matrix[col]
        for name, sign in [(p, 1), (n, -1)]:
            if name != '0':
                node = nodes.index(name)
                matrix[node][col] += sign
                if kind != 'Current' and (kind != 'Switch' or latched[j]):
                    row[node] += sign
        if kind == 'R':
            row[col] = -F(param[0])
        elif kind == 'Current':
            row[col], row[-1] = F(1), F(param[0])
        elif kind == 'Voltage':
            row[-1] = F(param[0])
        elif kind == 'Switch' and not latched[j]:
            row[col] = F(1)
    for j in range(count):
        k = next(i for i in range(j, count) if matrix[i][j])
        matrix[j], matrix[k] = matrix[k], matrix[j]
        pivot = matrix[j][j]
        matrix[j] = [x / pivot for x in matrix[j]]
        for i in range(count):
            if i != j and matrix[i][j]:
                matrix[i] = [x - matrix[i][j] * y for x, y in zip(matrix[i], matrix[j])]
    values = [row[-1] for row in matrix]
    return {'0': F(0), **dict(zip(nodes, values))}, values[len(nodes):]


def expected(case):
    parts = [list(item) for item in case['parts']]
    if case.get('child'):
        parts.extend(row.split() for row in case['child'].split(','))
    previous = [F(0)] * len(parts)
    duty = {}
    samples = {}
    for tick in range(81):
        # V07 约定预约触发为半开区间。终止样本仍须逐通道核对，保持末次锁存值。
        if tick == 80:
            yield tick, v, previous, gates, dict(samples)
            continue
        if case.get('step'):
            index, t, step = case['step']
            if tick == round(t * 2_000_000):
                parts[index][3] = str(step)
        if 'sense' in case:
            if tick % 4 == 0:
                samples['ctrl1'] = F('0.6') - F('0.2') * previous[case['sense']]
            if tick % 10 == 0:
                samples['ctrl2'] = samples['ctrl1']
        gates = {}
        for index, frequency, source in case.get('drives', []):
            period = 2_000_000 // frequency
            if tick % period == 0:
                duty[index] = samples[source] if isinstance(source, str) else F(str(source))
            gates[index] = tick % period < period * duty[index]
        v, previous = solve(parts, gates)
        yield tick, v, previous, gates, dict(samples)


def check(case, build, manifest, frames, detail):
    ensure(manifest['recordComplete'] and manifest['simulated'] and manifest['status'] == 'completed',
           '记录未证实仿真成功。')
    ensure(len(frames) == manifest['D'] == manifest['S'] == 81, '原始帧数不符。')
    local = {}
    ids = build['ids']
    for part, (_, p, n, *_) in zip(ids, case['parts']):
        local.setdefault(p, set()).add(part + '.p')
        local.setdefault(n, set()).add(part + '.n')
    mapping = {}
    for node, ends in build['nodes'].items():
        if len(ends) == 1 and ends[0] in [ids[k] + '.drive' for k, *_ in case.get('drives', [])]:
            continue  # 驱动引脚单独按门极时序校验。
        actual = {x for x in ends if not x.endswith('.gnd')}
        key = next((name for name, group in local.items() if group == actual), None)
        ensure(key is not None and key not in mapping.values(), '界面网络与独立端子表不匹配。')
        mapping[node] = key
    ensure(mapping['0'] == '0' and len(mapping) == len(local), '参考端或网络数不符。')
    channels = manifest['worker']['channels']
    currents = [c for c in channels if c['kind'] == 'current']
    voltages = [c for c in channels if c['kind'] == 'voltage']
    full = ids.copy()
    parts = case['parts'].copy()
    if case.get('child'):
        parts.extend(row.split() for row in case['child'].split(','))
        full.extend(sorted(c['component'] for c in currents if c['component'] not in ids))
    ensure(len(full) == len(parts) == len(currents) and set(full) == {c['component'] for c in currents},
           '支路记录与预设拓扑不一致。')
    for channel in currents:
        _, p, n, *_ = parts[full.index(channel['component'])]
        for actual, ref in [(channel['p'], p), (channel['n'], n)]:
            if actual not in mapping:
                ensure(ref not in mapping.values() and ref not in local, '子电路节点重复。')
                mapping[actual] = ref
            ensure(mapping[actual] == ref, '支路端序或层次端口关系与独立拓扑不符。')
    ensure(len(voltages) == len(mapping) - 1 and {c['p'] for c in voltages} == set(mapping) - {'0'},
           '缺少节点电压。')
    stats = detail['reference'] = dict(method='有理数支路方程与 KCL', nodes=mapping, count=0,
                                      interval='按《05_验收规范》V07 在 [0, 40 µs) 预约触发，记录包含终点。',
                                      maxError=0, maxKcl=0, gates=[], errors=[])
    last = {}
    events = []
    visible = []
    for frame, (tick, v, i, gates, signals) in zip(frames, expected(case)):
        ensure(abs(frame['time'] - tick / 2_000_000) < 1e-15, '原始帧时刻不符。')
        values = frame['values']
        sums = {node: 0. for node in mapping}
        norms = sums.copy()
        if gates and (not stats['gates'] or stats['gates'][-1][1] != gates):
            stats['gates'].append([tick, gates])
        for j, (k, *_) in enumerate(case.get('drives', []), start=1):
            gate = 'gate' + str(j)
            name = 'G["' + gate + '"]'
            if last.get(k, False) != gates[k]:
                events.append((tick, 'gate.' + gate, int(last.get(k, False)), int(gates[k])))
            if values[name] != int(gates[k]) and len(stats['errors']) < 12:
                stats['errors'].append(dict(tick=tick, channel=name, expected=int(gates[k]), actual=values[name]))
        for event in frame['events']:
            if event['source'].startswith('gate.'):
                event_tick = round(event['eventTime'] * 2_000_000)
                ensure(abs(event['eventTime'] - event_tick / 2_000_000) < 1e-15, '门极事件不在预定时刻。')
                visible.append((event_tick, event['source'], event['left'], event['right']))
        last = gates
        for block, y in signals.items():
            name = 'Y["' + block + '"]'
            if abs(values[name] - float(y)) > 1e-12 and len(stats['errors']) < 12:
                stats['errors'].append(dict(tick=tick, channel=name, expected=float(y), actual=values[name]))
        for channel in currents + voltages:
            name = channel['id']
            p, n = channel['p'], channel['n']
            if channel['kind'] == 'current':
                idx = full.index(channel['component'])
                ref = float(i[idx])
                for node, sign in [(p, 1), (n, -1)]:
                    sums[node] += sign * values[name]
                    norms[node] += abs(values[name])
            else:
                ref = float(v[mapping[p]] - v[mapping[n]])
            err = abs(values[name] - ref)
            stats['count'] += 1
            stats['maxError'] = max(stats['maxError'], err)
            if not err <= 1e-6 + 1e-5 * abs(ref) and len(stats['errors']) < 12:
                stats['errors'].append(dict(tick=tick, channel=name, expected=ref, actual=values[name]))
        for node in sums:
            stats['maxKcl'] = max(stats['maxKcl'], abs(sums[node]))
            ensure(abs(sums[node]) <= 1e-6 + 1e-5 * norms[node], '支路电流不满足 KCL。')
    stats.update(expectedEvents=events, observedEvents=visible)
    ensure(not stats['errors'], '独立参考逐帧比对失败。')
    ensure(events == visible, '门极事件时刻、次序或左右值不符。')

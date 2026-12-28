"""由预注册的电路方程推导的独立参考，时间以秒计，电压以 V 计。"""
import hashlib
import json
import math
from pathlib import Path
import sys


def continuous(t):
    v = -2 * math.expm1(-t / 230e-6)
    return v, 3.4 - 0.7 * v


def multirate(t):
    v, u = 0, 2.7
    period = 78e-6
    n = int(math.floor(t / period + 1e-10))
    for _ in range(n):
        v = u + (v - u) * math.exp(-period / 520e-6)
        u = 2.7 - 0.35 * v
    return u + (v - u) * math.exp(-(t - n * period) / 520e-6), u


ROOT = -341e-6 * math.log1p(-1.7 / 4.8)


def protection(t):
    return -4.8 * math.expm1(-t / 341e-6), int(t < ROOT)


def twins(t):
    return 1.25 * 1.6, 3.75 * 1.6


def switched(t):
    """8 个载波区间，右端点 624 µs 为终止点，不开启新周期。"""
    v = 0.
    for k in range(8):
        start = k * 78e-6
        dt = min(78e-6, max(0., t - start))
        duty = (2.7 - 0.35 * v) / 4
        on = duty * 78e-6
        v = 2 + (v - 2) * math.exp(-min(dt, on) / 260e-6)
        v *= math.exp(-max(0., dt - on) / 520e-6)
        if t < start + 78e-6 - 1e-14 or k == 7:
            return v, duty, int(dt < on)


def read(path):
    return json.loads(path.read_text(encoding='utf-8-sig'))


def frames(folder):
    paths = sorted((folder / 'waves').glob('*.json'), key=lambda p: int(p.name.split('.')[0]))
    return [f for p in paths if p.stem.isdigit() for f in read(p)['frames']]


def audit(folder):
    case = folder.name
    result = {'pass': True, 'firstDifference': None, 'maxError': {}, 'checks': {}}

    def check(field, actual, expected, tolerance=0, t=None):
        error = abs(actual - expected) if isinstance(actual, (float, int)) and isinstance(expected, (float, int)) else int(actual != expected)
        if not math.isfinite(error) or error > tolerance:
            result['pass'] = False
            if result['firstDifference'] is None:
                result['firstDifference'] = dict(field=field, time=t, actual=actual, expected=expected, tolerance=tolerance)
        result['maxError'][field] = max(result['maxError'].get(field, 0), error)
        result['checks'][field] = result['checks'].get(field, 0) + 1

    circuit = read(folder / 'circuit.json')
    template = read(folder / 'template.json')
    check('空白控制图起步', ['点击', 'new-control'] in template['actions'], True)
    check('空白电路图起步', ['点击', 'new-circuit'] in circuit['actions'], True)
    check('界面模板导出', ['点击', 'control-template-apply'] in template['actions'], True)
    check('界面保存', ['点击', 'save-project-btn'] in circuit['actions'], True)
    if case == 'copper':
        detail = circuit.get('failure', '')
        result['diagnostic'] = detail
        for token in ('control.input', '/ports/0/portId', 'pilot', 'sense'):
            check('诊断包含' + token, token in detail, True)
        check('未产生仿真', bool(circuit.get('records') or circuit.get('jobs') or (folder / 'plant.ddec').exists()), False)
        return result

    project = read(folder / 'plant.ddec')
    reopened = read(folder / 'reopen.json')
    check('界面运行', ['点击', 'job-run-btn'] in reopened['actions'], True)
    check('已重开电路', any(s and s.endswith('plant.ddec') for s in reopened['loads']), True)
    run = folder / '.ddea_runs' / reopened['records'][-1]['runId']
    replay = folder / 'cli'
    desktop, cli = frames(run), frames(replay)
    check('桌面帧数', len(desktop), 625)
    check('重放帧数', len(cli), 625)
    for label, src in [('桌面', run), ('重放', replay)]:
        manifest = read(src / 'manifest.json')
        check(label + '记录完整', manifest['recordComplete'] and manifest['simulated'], True)
        check(label + '状态', manifest['status'], 'completed')
    check('CLI 校验退出码', read(folder / 'validate.json')['status'], 0)
    check('CLI 重放退出码', read(folder / 'replay.json')['status'], 0)
    result['runId'] = run.name
    events = [e for f in desktop for e in f['events']]
    if case == 'mountain':
        driver = project['experiment']['coupling']['drivers'][0]
        result['latched'] = driver['protection']['latched']
        check('锁存保护', result['latched'], True)
        gates = [e for e in events if e['source'] == 'gate.gate1']
        roots = [e for e in events if e['source'] == 'protection.gate1']
        check('保护触发次数', len(roots), 1)
        check('门极依次开启和关断', [e['right'] for e in gates], [1, 0])
        if roots and gates:
            result['trip'] = dict(actual=roots[0]['eventTime'], expected=ROOT)
            check('保护时刻', roots[0]['eventTime'], ROOT, 1e-6)
            check('门极切断时刻', gates[-1]['eventTime'], ROOT, 1e-6)
            check('保护和关断同刻', gates[-1]['eventTime'], roots[0]['eventTime'])
    if case == 'cedar':
        check('实例及模板', [(i['instanceId'], i['relativePath']) for i in project['instances']],
              [('pilot', 'unit.ddea'), ('partner', 'unit.ddea')])
        def edge(endpoint):
            return endpoint['instanceId'], endpoint['portId']
        links = [(edge(link['from']), edge(link['to'])) for link in project['connections']]
        for prefix, who in [('first', 'pilot'), ('second', 'partner')]:
            check('输入接线', (('self', prefix+'sense'), (who, 'sense')) in links, True)
            check('输出接线', ((who, 'drive'), ('self', prefix+'drive')) in links, True)
    if case == 'maple':
        for source, count, period in [('Gain_1.out', 24, 26e-6), ('Sum_2.out', 8, 78e-6), ('pwm.load', 8, 78e-6)]:
            selected = [e for e in events if e['source'] == source]
            check(source + ' 次数', len(selected), count)
            for n, e in enumerate(selected):
                check(source + ' 时刻', e['eventTime'], n * period, 1e-6)
        gates = [e for e in events if e['source'] == 'gate.gate1']
        check('门极边沿数', len(gates), 16)
        for i, event in enumerate(gates):
            t = (i // 2) * 78e-6
            expect = t + (switched(t)[1] * 78e-6 if i % 2 else 0)
            check('门极边沿时刻', event['eventTime'], expect, 1e-6)
            check('门极边沿方向', event['right'], 1 - i % 2)
    for i, (a, b) in enumerate(zip(desktop, cli)):
        t, values = i * 1e-6, a['values']
        check('采样时刻', a['time'], t, 1e-14, t)
        check('重放时刻', b['time'], a['time'], 0, t)
        check('重放事件', b['events'], a['events'], 0, t)
        check('重放信号及单位', b['units'], a['units'], 0, t)
        check('重放信号集合', sorted(b['values']), sorted(values), 0, t)
        for k, v in values.items():
            check('重放逐点值', b['values'][k], v, 0, t)

        def voltage(node):
            return values[f'V["node_{node}","0"]']
        if case == 'turquoise':
            v, u = continuous(t)
            check('储能电压', voltage(2), v, 0.01, t)
            check('驱动电压', voltage(1), u, 0.01, t)
            check('瞬时比例关系', voltage(1), 3.4 - 0.7 * voltage(2), 1e-7, t)
        elif case == 'cedar':
            for n, target in enumerate(twins(t), 1):
                check(f'第{n}路电压', voltage(2*n), target, 1e-7, t)
        elif case == 'mountain':
            v, state = protection(t)
            check('储能电压', voltage(2), v, 0.01, t)
            check('门极状态', values['G["gate1"]'], state, 0, t)
            check('负载电压', voltage(3), state * 4.8, 1e-7, t)
            check('支路电流', values['I["R_6"]'], state * 0.48, 1e-7, t)
        elif case == 'maple':
            v, duty, state = switched(t)
            check('储能电压', voltage(3), v, 0.01, t)
            check('门极状态', values['G["gate1"]'], state, 0, t)
            actual = values['Y["drive"]']
            check('等效驱动电压', 4 * actual, 4 * duty, 0.01, t)
            idx = min(7, i // 78) * 78
            sample = desktop[idx]['values']['V["node_3","0"]']
            check('离散比例及保持', 4 * actual, 2.7 - 0.35 * sample, 1e-7, t)
    return result


def report(folder):
    results = {}
    before, after = read(folder / 'before.json'), read(folder / 'after.json')
    for name in ('zip', 'manifest', 'spec', 'count'):
        if before[name] != after[name]:
            raise ValueError('测前测后指纹不一致，字段为 ' + name)
    if before['differences'] or after['differences']:
        raise ValueError('解压目录与清单不一致。')
    summary = {'before': before, 'after': after, 'cases': {}}
    for case in ('turquoise', 'maple', 'mountain', 'cedar', 'copper'):
        try:
            results[case] = audit(folder / case)
        except (KeyError, OSError, ValueError, IndexError) as exc:
            results[case] = {'pass': False, 'firstDifference': f'记录读取失败，{exc}'}
        print(case, '通过' if results[case]['pass'] else '失败', results[case]['firstDifference'])
        current = summary['cases'][case] = {'audit': results[case], 'actions': {}, 'sha256': {}}
        for name in ('template.json', 'circuit.json', 'reopen.json', 'unit.ddea', 'plant.ddec', 'cli/manifest.json'):
            path = folder / case / name
            if path.is_file():
                current['sha256'][name] = hashlib.sha256(path.read_bytes()).hexdigest()
                if name in ('template.json', 'circuit.json', 'reopen.json'):
                    current['actions'][name] = read(path)['actions']
    path = folder / 'audit.json'
    path.write_text(json.dumps(results, ensure_ascii=False, indent=2), encoding='utf8')
    (folder / 'summary.json').write_text(json.dumps(summary, ensure_ascii=False, indent=2), encoding='utf8')
    return all(r['pass'] for r in results.values())


if __name__ == '__main__':
    sys.exit(0 if report(Path(sys.argv[1])) else 1)

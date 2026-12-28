"""U0 同机短窗基线。每个样本单独启动示例与正式 CLI，保留输入、原帧与完整记录。"""
import hashlib
import json
import platform
import shutil
import statistics
import subprocess
import time
from copy import deepcopy
from pathlib import Path

if __package__:
    from .topology_scale import peak
    from .verify_rust import frames
else:
    from topology_scale import peak
    from verify_rust import frames


def _write(path, obj):
    path.write_text(json.dumps(obj, ensure_ascii=False, indent=2, allow_nan=False) + '\n', encoding='utf8')


def _fixtures(root, case, folder):
    folder.mkdir()
    if case == 'V06':
        source = root / 'tests/app/fixtures/a3/v06_buck_coupled'
        for name in ('buck_pi.ddea', 'buck-model.json'):
            shutil.copyfile(source / name, folder / name)
        model = json.loads((source / 'buck_coupled.ddec').read_bytes())
        # 沿用 Q11 反馈改接。仅取首 1 ms，排除 5 ms 负载阶跃。
        exp = model['experiment']
        exp.pop('step')
        exp['workload']['kind'] = 'circuit-l1'
        exp.update(endTime=0.001, samplePeriod=1e-5, feedback=dict(p='node_1', n='0'),
                   observations=dict(version=1, pairs=[dict(p='out', n='node_1')]))
        model['components'].extend([
            dict(id='C_11', type='C', p='node_1', n='0', initialVoltage=0, value=1e-5),
            dict(id='Rf', type='R', p='out', n='node_1', value=10),
        ])
        parameter, rewire = deepcopy(model), deepcopy(model)
        parameter['components'][-1]['value'] = 20
        rewire['experiment']['feedback']['p'] = 'out'
    else:
        model = json.loads((root / 'tests/control/unified/legacy/C.ddec').read_bytes())
        parameter, rewire = deepcopy(model), deepcopy(model)
        for doc, change in [(parameter, dict(gain=2)), (rewire, dict(inputs=['value']))]:
            next(c for c in doc['experiment']['controls'] if c['id'] == 'fast').update(change)
    _write(folder / 'model.ddec', model)
    _write(folder / 'parameter.ddec', parameter)
    _write(folder / 'rewire.ddec', rewire)


def _execute(root, folder, key, *args):
    command = [str(a) for a in args]
    start = time.perf_counter()
    with subprocess.Popen(command, cwd=root, stdout=subprocess.PIPE, stderr=subprocess.PIPE) as proc:
        try:
            stdout, stderr = proc.communicate(timeout=120)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.communicate()
            raise
        elapsed = time.perf_counter() - start
        memory = peak(proc)
    (folder / f'{key}.json').write_bytes(stdout)
    (folder / f'{key}.stderr').write_bytes(stderr)
    _write(folder / f'{key}.command.json', dict(command=command, exitCode=proc.returncode,
                                                wallSeconds=elapsed, peakWorkingSetBytes=memory))
    if proc.returncode:
        raise RuntimeError(f'{folder.name} 的 {key} 退出码为 {proc.returncode}，详见 {folder}')
    if not memory:
        raise RuntimeError('工作集峰值不可用，需要 Windows 进程计数器。')
    return json.loads(stdout), elapsed, memory


def _check(folder, case, report, trace):
    manifest = json.loads((folder / 'run/manifest.json').read_bytes())
    channels = report['channels']
    if not (manifest['status'] == 'completed' and manifest['recordComplete'] is True
            and manifest['S'] == manifest['D'] == report['samples'] == len(trace) == 101
            and manifest['digest'] == report['digest'] and manifest['engine'] == 'circuit-l1/1'
            and manifest['worker']['planDigest'] == report['planDigest']
            and manifest['worker']['channels'] == channels):
        raise ValueError(f'{folder} 正式记录不完整或计划不一致。')
    units = {c['id']: c['unit'] for c in channels}
    for sample, actual in zip(trace, frames(folder / 'run'), strict=True):
        values = dict(zip(units, sample['values'], strict=True))
        if (actual['s'] != sample['seq'] or actual['microstep'] != 0 or actual['units'] != units
                or actual['time'] != sample['time'] or actual['values'] != values
                or actual['events'] != sample['events']):
            raise ValueError(f"{folder} 进程内轨迹与正式记录首次差异在第 {sample['seq']} 帧。")
        if case == 'C':
            expected = float(sample['seq'] >= 21)
            if actual['events'] or not values['Y["slow"]'] == values['Y["fast"]'] == expected:
                raise ValueError(f"{folder} 多速率旧语义与第 {sample['seq']} 帧不一致。")
    if case == 'V06':
        events = [e for sample in trace for e in sample['events']]
        duty = [e['right'] for e in events if e['source'] == 'isr.write']
        if (len(duty) != 100 or abs(duty[0] - 0.6212) > 1e-10
                or sum(e['source'] == 'pwm.load' for e in events) != 100):
            raise ValueError(f'{folder} 同步 PI 首拍命令或写入、装载次数有误。')


def _sample(root, cli, helper, case, source, folder):
    folder.mkdir()
    raw = folder / 'trace.jsonl'
    report, _, native_peak = _execute(root, folder, 'native', helper, source, raw)
    job, record, cli_peak = _execute(root, folder, 'record', cli, 'run',
                                     source / 'model.ddec', '--out', folder / 'run')
    replay, _, _ = _execute(root, folder, 'replayed', cli, 'replay', folder / 'run',
                            '--out', folder / 'replay')
    if job['planDigest'] != report['planDigest'] or not (replay['match'] and replay['simulated']):
        raise ValueError(f'{folder} 工作进程计划或正式重放结果不一致。')
    data = raw.read_bytes()
    _check(folder, case, report, [json.loads(line) for line in data.splitlines()])
    size = sum(p.stat().st_size for p in (folder / 'run').rglob('*') if p.is_file())
    return dict(report, traceSha256=hashlib.sha256(data).hexdigest(), recordSeconds=record,
                recordBytes=size, nativePeakBytes=native_peak, cliPeakBytes=cli_peak)


def run(root: Path, cli: Path, out: Path) -> dict:
    helper = cli.parent / 'examples/control_baseline.exe'
    summary = dict(
        system=platform.platform(), cpu=platform.processor(), warmup=1, iterations=5,
        scope='U0 旧通用 L1 短窗对照，各 1 ms，含终帧。V06 取 Q11 前 100 拍，多速率取 C 原配置。',
        method=[
            '每轮单独启动进程。编译包含读取、冻结和结构计划。改参和改线从原件分别全量重编，未清空系统文件缓存。',
            '初始化从冻结快照调用 CircuitRun::start，含再次构建结构计划及零时刻处理。首帧从同一起点计至第一帧返回，包含初始化。',
            '推进累计其余 100 次 step，含控制、积分、寻根及构造帧。序列化单计全部帧写入内存 JSON 行，不含原帧证据写盘。',
            '正式记录为 CLI 启动到退出的实测墙钟时间，含编译、工作进程、求解、通信和记录写盘。重放另测，数值与事件逐帧核对。',
            '峰值分别为示例进程和 CLI 主进程的 Windows 工作集，示例含原帧缓冲。CLI 不含其子进程，磁盘量只计正式运行目录。',
        ],
        cases={},
    )
    for case in ('V06', 'C'):
        base = out / case
        base.mkdir()
        source = base / 'input'
        _fixtures(root, case, source)
        warm = _sample(root, cli, helper, case, source, base / 'warmup')
        rows = []
        for n in range(1, summary['iterations'] + 1):
            row = _sample(root, cli, helper, case, source, base / str(n))
            for key in ('traceSha256', 'digest', 'planDigest', 'parameterDigest', 'rewireDigest'):
                if row[key] != warm[key]:
                    raise ValueError(f'{case} 第 {n} 次测量与预热的 {key} 不一致。')
            rows.append(row)
        _write(base / 'samples.json', dict(warmup=warm, samples=rows))
        metrics = {k: statistics.median(r[k] for r in rows) for k, v in warm.items()
                   if isinstance(v, (int, float))}
        summary['cases'][case] = dict(median=metrics, peakBytes=max(r['nativePeakBytes'] for r in rows),
                                      planDigest=warm['planDigest'], traceSha256=warm['traceSha256'],
                                      raw=f'{case}/samples.json', match=True)
    _write(out / 'summary.json', summary)
    return summary

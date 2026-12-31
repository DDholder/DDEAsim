"""交替测量两版 Windows L1 作业、首块索引可见时间和记录大小，核对完整帧与事件。"""
import argparse
import ctypes
import hashlib
import os
from pathlib import Path
import shutil
from statistics import median
import subprocess
import time

from compare_k1 import REFUSED, SIDES, audit, compare, projects, timing
from kernel_study import REAL, ROOT, call
from verify_wired import peak, read, write

DEFAULT = ['divider', 'period', 'sparse', 'buck', 'dense', 'eka-buck-2phase']


def record_bytes(record, blocks):
    """忽略容器分块，逐块拼回原始帧数组内容。保留全部浮点数字、字段次序和事件。"""
    digest = hashlib.sha256()
    for i in range(1, blocks + 1):
        wave = (record / 'waves' / f'{i}.json').read_bytes()
        _, head, body = wave.partition(b'"frames":[')
        frames, tail, _ = body.rpartition(b'],"signals":')
        if not head or not tail or not frames:
            raise ValueError(f'{record.name} 第 {i} 块缺少规范帧数组。')
        if i > 1:
            digest.update(b',')
        digest.update(frames)
    return dict(frameBytesSha256=digest.hexdigest(),
                eventBytesSha256=hashlib.sha256((record / 'events.jsonl').read_bytes()).hexdigest(),
                metricsSha256=hashlib.sha256((record / 'metrics.json').read_bytes()).hexdigest())


def audit_scan(folder):
    """为 compare_k1.py --accuracy 的完整对照附加跨分块字节校验。"""
    report = read(folder / 'summary.json')
    if not report['ok'] or 'accuracy' not in report:
        raise ValueError('请先完成带 --accuracy 的工况对照。')
    for name, row in report['cases'].items():
        dest = folder / name
        row['blocks'] = {}
        for index in range(1, report['rounds'] + 1):
            for side in SIDES:
                record = dest / f'{index}-{side}'
                blocks = sum(1 for _ in (record / 'waves').glob('*.index.json'))
                raw = record_bytes(record, blocks)
                compare(dest, '完整工况原始字节摘要', row.setdefault('raw', raw), raw)
                first = read(record / 'waves' / '1.index.json')
                compare(dest, '首块末帧', min(row['frames'], 64), first['last'])
                if index == 1:
                    row['blocks'][side] = blocks
    write(folder / 'verified.json', report)
    print(f"原始帧、事件与指标字节核对通过，共 {len(report['cases'])} 组。")


def run(cli, project, record):
    """等待进程退出或文件名变化，首块可见后只等进程退出。"""
    from ctypes import wintypes as win

    api = ctypes.WinDLL('kernel32', use_last_error=True)
    api.FindFirstChangeNotificationW.argtypes = (win.LPCWSTR, win.BOOL, win.DWORD)
    api.FindFirstChangeNotificationW.restype = win.HANDLE
    api.FindNextChangeNotification.argtypes = (win.HANDLE,)
    api.FindCloseChangeNotification.argtypes = (win.HANDLE,)
    api.WaitForMultipleObjects.argtypes = (win.DWORD, ctypes.POINTER(win.HANDLE), win.BOOL, win.DWORD)
    api.WaitForMultipleObjects.restype = win.DWORD
    # 在启动前订阅父目录的整个子树。记录目录由 CLI 自行创建。
    block = record / 'waves' / '1.index.json'
    output = record.with_suffix('.json')
    log = record.with_suffix('.log')
    first = None
    with output.open('wb') as out, log.open('wb') as err:
        watch = api.FindFirstChangeNotificationW(str(record.parent), True, 0x1 | 0x2)
        if watch == win.HANDLE(-1).value:
            raise ctypes.WinError(ctypes.get_last_error())
        try:
            args = [cli, 'run', project, '--out', record]
            start = time.perf_counter()
            with subprocess.Popen(args, cwd=ROOT, stdout=out, stderr=err) as proc:
                try:
                    handles = (win.HANDLE * 2)(int(proc._handle), watch)
                    while first is None:
                        remaining = 180 - (time.perf_counter() - start)
                        if remaining <= 0:
                            raise subprocess.TimeoutExpired(args, 180)
                        signal = api.WaitForMultipleObjects(2, handles, False, int(remaining * 1000))
                        if signal == 0:  # 退出时尚未观察到首块，另行标记为上界。
                            break
                        if signal == 258:
                            raise subprocess.TimeoutExpired(args, 180)
                        if signal != 1 or not api.FindNextChangeNotification(watch):
                            raise ctypes.WinError(ctypes.get_last_error())
                        if block.exists():
                            first = time.perf_counter() - start
                    proc.wait(timeout=max(0, 180 - (time.perf_counter() - start)))
                    elapsed = time.perf_counter() - start
                    memory = peak(proc)
                except BaseException:
                    proc.kill()
                    raise
        finally:
            api.FindCloseChangeNotification(watch)
    if proc.returncode or not block.is_file():
        raise ValueError(f'{record.name} 运行失败或缺少首块索引。'
                         f'{log.read_text("utf8", errors="replace")[:500]}'
                         f'{output.read_text("utf8", errors="replace")[:600]}')
    return dict(runMs=elapsed * 1000, firstBlockMs=(elapsed if first is None else first) * 1000,
                firstBlockUpperBound=first is None, cliPeakBytes=memory)


def run_case(args, bins, name, model):
    dest = args.out / name
    dest.mkdir()
    project = dest / 'study.ddec'
    write(project, model)
    if name in ('real', 'startup', 'aliased'):
        shutil.copyfile(REAL / 'buck-model.json', dest / 'buck-model.json')
    plans = {}
    for side in SIDES:
        plans[side], _ = call([bins[side] / 'ddea.exe', 'compile', project, '--target', 'L1', '--explain'])
        write(dest / f'{side}-plan.json', plans[side])
    plan = plans['before']
    compare(dest, '编译计划', plan, plans['after'])
    pairs = []
    summary = dict(planDigest=plan['planDigest'], frames=plan['samples'], pairs=pairs)
    reference = None
    for index in range(1, args.rounds + 1):
        order = SIDES if index % 2 else SIDES[::-1]
        print(f'{name} 第 {index}/{args.rounds} 轮', flush=True)
        pair = dict(round=index, order=order)
        for side in order:
            pair[side] = run(bins[side] / 'ddea.exe', project, dest / f'{index}-{side}')
        # 每对两次进程均退出后才读取内容和统计字节，避免核对过程计入另一侧。
        for side in order:
            record = dest / f'{index}-{side}'
            data = audit(dest, record, reference, plan, read(record.with_suffix('.json')))
            blocks = sum(p.stem.isdigit() for p in (record / 'waves').glob('*.json'))
            raw = record_bytes(record, blocks)
            compare(dest, '波形、事件与指标的原始字节摘要', summary.setdefault('raw', raw), raw)
            if reference is None:
                reference = dict(path=record, **data)
                summary.update(data)
            # 两个文件都通过临时文件重命名发布。最后写入时间差只作阶段估计。
            stamp = (record / 'waves' / f'{blocks}.index.json').stat().st_mtime_ns
            tail_ms = ((record / 'manifest.json').stat().st_mtime_ns - stamp) / 1e6
            pair[side].update(recordBytes=sum(p.stat().st_size for p in record.rglob('*') if p.is_file()),
                              blocks=blocks, tailMs=tail_ms)
        pairs.append(pair)
        write(dest / 'pairs.json', pairs)
    if args.cross_replay:
        summary['crossReplay'] = {}
        for reader, writer in zip(SIDES, reversed(SIDES)):
            # 优先给旧版读取合并最多的一轮。重放不计入运行时间。
            source = min(pairs, key=lambda p: p[writer]['blocks'])
            original = dest / f"{source['round']}-{writer}"
            replay = dest / f'replay-{reader}'
            job, _ = call([bins[reader] / 'ddea.exe', 'replay', original, '--out', replay])
            write(dest / f'replay-{reader}.json', job)
            compare(dest, '跨版本重放结果', True, job['match'])
            audit(dest, replay, reference, plan, job)
            count = sum(p.stem.isdigit() for p in (replay / 'waves').glob('*.json'))
            compare(dest, '跨版本重放原始数据', summary['raw'], record_bytes(replay, count))
            summary['crossReplay'][reader] = dict(source=original.name, match=True,
                                                  sourceBlocks=source[writer]['blocks'], replayBlocks=count)
    summary['cli'] = timing(pairs, 'runMs')
    summary['firstBlock'] = timing(pairs, 'firstBlockMs')
    for key in ('recordBytes', 'blocks', 'tailMs'):
        summary[key] = {s: median(p[s][key] for p in pairs) for s in SIDES}
    if all(p[s]['cliPeakBytes'] is not None for p in pairs for s in SIDES):
        summary['cliPeakBytes'] = {s: max(p[s]['cliPeakBytes'] for p in pairs) for s in SIDES}
    summary['upperBoundCount'] = {s: sum(p[s]['firstBlockUpperBound'] for p in pairs) for s in SIDES}
    summary['pairs'] = [dict(round=p['round'], first=p['order'][0],
                             beforeMs=p['before']['runMs'], afterMs=p['after']['runMs'],
                             beforeFirstBlockMs=p['before']['firstBlockMs'],
                             afterFirstBlockMs=p['after']['firstBlockMs'],
                             beforeBlocks=p['before']['blocks'], afterBlocks=p['after']['blocks'],
                             beforeTailMs=p['before']['tailMs'], afterTailMs=p['after']['tailMs'])
                        for p in pairs]
    return summary


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--audit-scan', type=Path, help='仅核对已有完整精度对照的原始字节')
    parser.add_argument('--before', type=Path, help='基线程序目录')
    parser.add_argument('--after', type=Path, help='候选程序目录')
    parser.add_argument('--out', type=Path, help='新的结果目录')
    parser.add_argument('--rounds', type=int, default=20, help='每组配对轮数')
    parser.add_argument('--cases', nargs='+', default=DEFAULT, help='工况名，以空格或逗号分隔')
    parser.add_argument('--cross-replay', action='store_true', help='附加两版相互读取记录的完整重放')
    args = parser.parse_args()
    if args.audit_scan:
        return audit_scan(args.audit_scan)
    if not (args.before and args.after and args.out):
        parser.error('计时需要同时提供 --before、--after 和 --out。')
    if os.name != 'nt':
        parser.error('首块可见时间依赖 Windows 目录通知。')
    if args.rounds <= 0:
        parser.error('轮数必须为正整数。')
    inputs = projects()
    names = [n for group in args.cases for n in group.split(',')]
    allowed = set(inputs) - set(REFUSED)
    if len(names) != len(set(names)) or set(names) - allowed:
        parser.error('工况重复或不可运行。可选工况包括 ' + '、'.join(sorted(allowed)))
    args.out = args.out.resolve()
    args.out.mkdir(exist_ok=False, parents=True)
    temp = args.out / 'tmp'
    temp.mkdir()
    os.environ.update(TEMP=str(temp), TMP=str(temp), TMPDIR=str(temp))
    bins = {s: getattr(args, s).resolve() for s in SIDES}
    report = dict(ok=False, rounds=args.rounds, firstBlockPath='waves/1.index.json', binaries={}, cases={})
    output = args.out / 'summary.json'
    try:
        for side, folder in bins.items():
            report['binaries'][side] = {f: hashlib.sha256((folder / f).read_bytes()).hexdigest()
                                       for f in ('ddea.exe', 'ddea_worker.exe')}
        for name in names:
            report['current'] = name
            write(output, report)
            report['cases'][name] = run_case(args, bins, name, inputs[name])
        report.pop('current')
        report['ok'] = True
    except Exception as error:
        report['error'] = str(error)
        raise
    finally:
        write(output, report)
    print(f'对照通过，共 {len(names)} 组。结果保存在 {output}', flush=True)


if __name__ == '__main__':
    main()

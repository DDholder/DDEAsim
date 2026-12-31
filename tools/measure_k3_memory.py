"""交错运行两版进程内仿真，读取 Windows 记录的单进程峰值工作集，单位为字节。"""
import argparse
import ctypes
from ctypes import wintypes
import hashlib
import json
from pathlib import Path
import statistics
import subprocess
import sys


class ProcessMemoryCounters(ctypes.Structure):
    # PROCESS_MEMORY_COUNTERS 后六项为池及分页文件计数，不计入工作集。
    _fields_ = [
        ('cb', wintypes.DWORD),
        ('PageFaultCount', wintypes.DWORD),
        ('PeakWorkingSetSize', ctypes.c_size_t),
        ('WorkingSetSize', ctypes.c_size_t),
        ('remaining', ctypes.c_size_t * 6),
    ]


SIDES = ('before', 'after')
FIELDS = ('planDigest', 'framesSha256', 'frames', 'rows', 'steps', 'roots', 'edges',
          'retries', 'requests', 'hits', 'factorizations')


def measure(exe, project, get_memory):
    with subprocess.Popen([exe, project, 'normal'], stdout=subprocess.PIPE, stderr=subprocess.PIPE) as process:
        output, error = process.communicate()
        if process.returncode:
            raise ValueError(f'{exe} 运行失败，退出码 {process.returncode}。{error.decode("utf8", "replace")}')
        # 保留 CPython 创建的原进程句柄。退出后当前工作集已释放，峰值仍由系统保存。
        # 不按 PID 重新打开进程，也不用定时采样，短作业同样能取到整个生命周期的峰值。
        counters = ProcessMemoryCounters()
        if not get_memory(int(process._handle), ctypes.byref(counters), ctypes.sizeof(counters)):
            raise ctypes.WinError(ctypes.get_last_error())
        peak = counters.PeakWorkingSetSize
        if not peak or peak < counters.WorkingSetSize:
            raise ValueError('系统返回的进程峰值工作集无效。')
    result = json.loads(output)
    return peak, {k: result[k] for k in FIELDS}


def run_case(name, project, binaries, rounds, get_memory):
    reference = None
    pairs = []
    for index in range(1, rounds + 1):
        order = SIDES if index % 2 else SIDES[::-1]
        pair = dict(round=index, first=order[0])
        for side in order:
            pair[side], actual = measure(binaries[side], project, get_memory)
            if reference is None:
                reference = actual
            different = [key for key in FIELDS if reference[key] != actual[key]]
            if different:
                raise ValueError(f'{name} 第 {index} 轮 {side} 与首次基线不同，差异字段为 {"、".join(different)}。')
        pairs.append(pair)
    median = {s: statistics.median(p[s] for p in pairs) for s in SIDES}
    maximum = {s: max(p[s] for p in pairs) for s in SIDES}
    print(f'{name} 峰值工作集中位数为 {median["before"] / 2**20:.2f} → {median["after"] / 2**20:.2f} MiB',
          flush=True)
    return dict(reference, medianBytes=median, maxBytes=maximum, pairs=pairs)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--before', type=Path, required=True, help='基线程序目录')
    parser.add_argument('--after', type=Path, required=True, help='候选程序目录')
    parser.add_argument('--projects', type=Path, required=True, help='已有对照目录，各工况下应有 study.ddec')
    parser.add_argument('--cases', nargs='+', required=True, help='工况名，空格或逗号分隔')
    parser.add_argument('--rounds', type=int, default=3, help='每组配对轮数')
    parser.add_argument('--out', type=Path, required=True, help='新的 JSON 结果文件')
    args = parser.parse_args()
    if sys.platform != 'win32' or sys.implementation.name != 'cpython':
        parser.error('需要在 Windows 上使用 CPython 读取进程工作集。')
    names = [name for group in args.cases for name in group.split(',')]
    if len(set(names)) != len(names) or any(not n or n != Path(n).name or n == '..' for n in names):
        parser.error('工况名应唯一且不能包含路径。')
    if args.rounds < 1 or args.out.exists():
        parser.error('配对轮数必须为正，输出路径必须是新文件。')
    get_memory = ctypes.WinDLL('kernel32', use_last_error=True).K32GetProcessMemoryInfo
    get_memory.argtypes = (wintypes.HANDLE, ctypes.POINTER(ProcessMemoryCounters), wintypes.DWORD)
    get_memory.restype = wintypes.BOOL
    binaries = {s: getattr(args, s).resolve() / 'kernel_study.exe' for s in SIDES}
    hashes = {s: {exe.name: hashlib.sha256(exe.read_bytes()).hexdigest()} for s, exe in binaries.items()}
    cases = {n: run_case(n, args.projects / n / 'study.ddec', binaries, args.rounds, get_memory) for n in names}
    report = dict(ok=True, metric='PeakWorkingSetSize', unit='B', mode='normal', rounds=args.rounds,
                  binaries=hashes, cases=cases)
    args.out.parent.mkdir(parents=True, exist_ok=True)
    with args.out.open('x', encoding='utf8') as file:
        json.dump(report, file, ensure_ascii=False, allow_nan=False, indent=2)
        file.write('\n')


if __name__ == '__main__':
    main()

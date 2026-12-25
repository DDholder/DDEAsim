"""Q17 独立子进程测量，保留原始样本，超限不作为运行成功。"""
from pathlib import Path
import ctypes
import json
import os
import platform
import statistics
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]


def peak(process):
    if os.name != 'nt':
        return None

    class Counters(ctypes.Structure):
        _fields_ = [('cb', ctypes.c_uint32), ('faults', ctypes.c_uint32),
                    ('peak', ctypes.c_size_t), ('rest', ctypes.c_size_t * 7)]

    info = Counters()
    info.cb = ctypes.sizeof(info)
    if not ctypes.windll.psapi.GetProcessMemoryInfo(
            ctypes.c_void_p(int(process._handle)), ctypes.byref(info), info.cb):
        raise ctypes.WinError()
    return info.peak


def summarize(rows):
    result = {}
    for key, item in rows[0].items():
        values = [row[key] for row in rows]
        if isinstance(item, dict):
            result[key] = summarize(values)
        elif isinstance(item, (int, float)):
            result[key] = {'median': statistics.median(values), 'p95': sorted(values)[18]}
        else:
            result[key] = item
    return result


def measure(folder):
    folder.mkdir(parents=True, exist_ok=True)
    binary = ROOT / os.getenv('CARGO_TARGET_DIR', 'target') / 'release/examples/topology_scale'
    summary = {'system': platform.platform(), 'cpu': platform.processor(), 'threads': 1,
               'iterations': 20, 'warmup': 1, 'maxStep': 1e-7, 'endTime': 1e-6,
               'samplePeriod': 5e-7, 'seed': 1, 'profile': 'release'}
    if os.name == 'nt':
        class MemoryStatus(ctypes.Structure):
            _fields_ = [('length', ctypes.c_uint32), ('load', ctypes.c_uint32),
                        ('physical', ctypes.c_uint64), ('other', ctypes.c_uint64 * 6)]
        status = MemoryStatus()
        status.length = ctypes.sizeof(status)
        if not ctypes.windll.kernel32.GlobalMemoryStatusEx(ctypes.byref(status)):
            raise ctypes.WinError()
        summary['physicalMemoryBytes'] = status.physical
    for case in ['10', '100', '1000', 'pwm']:
        with subprocess.Popen([str(binary), case], cwd=ROOT, stdout=subprocess.PIPE,
                              stderr=subprocess.PIPE) as proc:
            try:
                out, err = proc.communicate(timeout=600)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.communicate()
                raise
            if proc.returncode:
                raise RuntimeError(err.decode('utf8', errors='replace'))
            result = json.loads(out)
            result['peakWorkingSetBytes'] = peak(proc)
        samples = result['samples']
        expected = 'resource_limit' if case == '1000' else 'executed'
        if len(samples) != 20 or result['status'] != expected:
            raise ValueError('规模测试缺少证据或发生意外拒绝')
        for row in samples:
            for name in ('run', 'uncached'):
                if name in row:
                    row[name]['bytesPerSecond'] = row[name]['bytes'] / row[name]['total']
        (folder / f'scale-{case}.json').write_text(json.dumps(result, ensure_ascii=False), encoding='utf8')
        summary[case] = dict(status=expected, peakWorkingSetBytes=result['peakWorkingSetBytes'],
                             metrics=summarize(samples))
        print(f'完成 {case} 组，{len(samples)} 次，状态 {expected}', flush=True)
    (folder / 'scale.json').write_text(json.dumps(summary, ensure_ascii=False, indent=2), encoding='utf8')
    return summary


if __name__ == '__main__':
    measure(Path(sys.argv[1]) if len(sys.argv) > 1 else ROOT / 'target/acceptance/topology-scale')

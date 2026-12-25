"""通过已验证的通用 L1 目标批量试算独立电路参数并逐项重放。"""
import argparse
import json
import math
import os
from pathlib import Path
import subprocess

from verify_rust import frames

ROOT = Path(__file__).resolve().parents[1]
EXE = ROOT / os.getenv('CARGO_TARGET_DIR', 'target') / 'release/ddea.exe'


def invoke(*args):
    result = subprocess.run([EXE, *args], cwd=ROOT, capture_output=True, timeout=300)
    report = json.loads(result.stdout)
    if not report.get('ok') or result.returncode:
        raise ValueError(report.get('diagnostics', '试算失败'))
    return report


def scan(source, output, element, values, channel):
    if not (1 <= len(values) <= 128 and all(math.isfinite(v) for v in values)):
        raise ValueError('每批应提供 1 至 128 个有限数值。')
    # 先让原始解析器拒绝重复键、非法参数和越权资源。
    original = source.read_bytes()
    doc = json.loads(original)
    if (doc.get('instances') or doc.get('resources') or doc.get('experimentRoot')
            or doc.get('experiment', {}).get('workload', {}).get('kind') != 'circuit-l1'):
        raise ValueError('仅支持已切换到通用 L1 的独立无外部资源电路。')
    baseline = invoke('compile', source, '--target', 'L1', '--explain')
    if source.read_bytes() != original:
        raise ValueError('读取期间源工程发生变化。')
    part, = [p for p in doc['components'] if p['id'] == element and 'value' in p]
    if channel not in [x['id'] for x in baseline['channels']]:
        raise ValueError('请从编译报告中选择现有通道。')
    output.mkdir(parents=True, exist_ok=False)
    rows = []
    for i, value in enumerate(values):
        folder = output / str(i)
        folder.mkdir()
        part['value'] = value
        entry = folder / 'model.ddec'
        entry.write_text(json.dumps(doc, ensure_ascii=False, allow_nan=False), encoding='utf8')
        plan = invoke('compile', entry, '--target', 'L1', '--explain')
        job = invoke('run', entry, '--out', folder / 'run')
        replay = invoke('replay', folder / 'run', '--out', folder / 'replay')
        if not (job['planDigest'] == plan['planDigest'] and replay['match'] and replay['simulated']):
            raise ValueError('冻结版本或重放结果不一致。')
        trace = [f['values'][channel] for f in frames(folder / 'run')]
        if len(trace) != plan['samples']:
            raise ValueError('记录未完成。')
        rows.append(dict(value=value, planDigest=job['planDigest'], samples=len(trace),
                         minimum=min(trace), maximum=max(trace), last=trace[-1],
                         delta=trace[-1]-rows[0]['last'] if rows else 0.0))
    report = dict(sourceDigest=baseline['digest'], component=element, channel=channel, results=rows)
    (output / 'comparison.json').write_text(json.dumps(report, ensure_ascii=False, indent=2), encoding='utf8')
    return rows


if __name__ == '__main__':
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument('source', type=Path, help='独立电路工程')
    ap.add_argument('--component', required=True, help='元件标识')
    ap.add_argument('--values', type=float, nargs='+', required=True, help='试算参数，采用国际单位制')
    ap.add_argument('--channel', required=True, help='从编译报告取得的完整通道标识')
    ap.add_argument('--out', type=Path, required=True, help='不存在的输出目录')
    args = ap.parse_args()
    result = scan(args.source.resolve(), args.out.resolve(), args.component, args.values, args.channel)
    print(f'完成 {len(result)} 次仿真与重放，结果已写入 {args.out}。')

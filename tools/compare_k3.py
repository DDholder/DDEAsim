"""交错运行两版矩阵基准。逐次核对输入、解和全部数值诊断，统计进程内各阶段耗时。"""
import argparse
import hashlib
import json
from pathlib import Path
import re

from compare_k1 import SIDES, encoded, timing
from kernel_study import call
from verify_wired import write

DEFAULT = [f'{kind}-{n}' for kind in ('band', 'pivot', 'dense') for n in (16, 32, 64, 128, 256, 512)]
PHASES = ('cold', 'cached', 'stage', 'factor', 'condition', 'solve')
FIELDS = ('kind', 'n', 'rhs', 'inputSha256', 'inputNnz', 'factorNnz', 'factorizations', 'hits', 'accuracy')
RHS = 8


def run_case(args, bins, name):
    kind, size = name.split('-')
    reference = None
    peaks = dict.fromkeys(SIDES, 0)
    raw, pairs = [], []
    for index in range(1, args.rounds + 1):
        order = SIDES if index % 2 else SIDES[::-1]
        pair = {}
        row = [index, order[0]]
        for side in order:
            result, _ = call([bins[side], kind, size, str(RHS)])
            actual = {field: result[field] for field in FIELDS}
            if reference is None:
                reference = dict(actual, kind=kind, n=int(size), rhs=RHS, factorizations=1, hits=RHS - 1)
            if encoded(actual) != encoded(reference):
                write(args.out / 'first-difference.json', dict(
                    case=name, round=index, side=side, expected=reference, actual=actual))
                raise ValueError(f'{name} 第 {index} 轮 {side} 的输入、分解计数或数值结果不同，已保存首差。')
            peaks[side] = max(peaks[side], result['peakFactorBytes'])
            pair[side] = result['timing']
        # 原始时间固定按基线、候选排列。cached 为其余七次命中之和，stage 为独立重放。
        row.extend(pair[side][p + 'Ns'] for side in SIDES for p in PHASES)
        raw.append(row)
        pairs.append({s: {p: pair[s][p + 'Ns'] / 1e6 for p in PHASES} for s in SIDES})
    return dict(reference, peakFactorBytes=peaks, timing={p: timing(pairs, p) for p in PHASES}, rawNs=raw)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--before', type=Path, required=True, help='基线程序目录')
    parser.add_argument('--after', type=Path, required=True, help='候选程序目录')
    parser.add_argument('--out', type=Path, required=True, help='新的结果目录')
    parser.add_argument('--rounds', type=int, default=20, help='每个工况的配对轮数')
    parser.add_argument('--cases', nargs='+', default=DEFAULT, help='形如 band-32 pivot-128 dense-256')
    args = parser.parse_args()
    names = [name for group in args.cases for name in group.split(',')]
    if args.rounds < 1:
        parser.error('配对轮数必须为正。')
    if len(set(names)) != len(names) or not all(
        re.fullmatch(r'(band|pivot|dense)-[1-9][0-9]{0,2}', name) and 8 <= int(name.split('-')[1]) <= 512
        for name in names
    ):
        parser.error('工况必须唯一，类型限 band、pivot、dense，阶数为 8～512。')
    args.out = args.out.resolve()
    args.out.mkdir(parents=True, exist_ok=False)
    bins = {s: getattr(args, s).resolve() / 'matrix_study.exe' for s in SIDES}
    columns = ['round', 'first'] + [f'{s}.{p}Ns' for s in SIDES for p in PHASES]
    report = dict(ok=False, rounds=args.rounds, binaries={}, rawColumns=columns, cases={})
    output = args.out / 'summary.json'

    def save():
        output.write_text(json.dumps(report, ensure_ascii=False, allow_nan=False, separators=(',', ':')) + '\n',
                          encoding='utf8')

    try:
        for side, path in bins.items():
            report['binaries'][side] = {path.name: hashlib.sha256(path.read_bytes()).hexdigest()}
        for name in names:
            print(f'正在对照 {name}，共 {args.rounds} 对。', flush=True)
            report['current'] = name
            save()
            report['cases'][name] = run_case(args, bins, name)
        report.pop('current')
        report['ok'] = True
    except Exception as error:
        report['error'] = str(error)
        raise
    finally:
        save()
    print(f'矩阵对照通过，共 {len(names)} 组。结果保存在 {output}', flush=True)


if __name__ == '__main__':
    main()

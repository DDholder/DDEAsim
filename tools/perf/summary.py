"""Summarize a completed run. Does not execute measured programs."""
import argparse
import csv
import json
import math
from pathlib import Path
from statistics import median
import sys

from run import CASES, MODES


def stats(values):
    if not values or not all(math.isfinite(x) and x > 0 for x in values):
        raise ValueError(f'Invalid measurements: {values}')
    return {'median': median(values), 'min': min(values), 'max': max(values)}


def summarize(path, pairs):
    rows = json.loads(path.read_bytes())
    langs = ['cpp', 'rust']
    by_id = {(r['case'], r['pair'], r['lang']): r for r in rows}
    if pairs < 2 or pairs % 2 or len(rows) != len(by_id) or len(rows) != len(CASES) * 2 * (pairs + 1):
        raise ValueError('Missing or duplicate runs; supply the exact --pairs used for run.py')
    result = {'pairs': pairs, 'cases': {}, 'build': {}}
    for case in CASES:
        if case in MODES:
            hashes = {by_id[case, n, lang]['sha256'] for n in range(pairs+1) for lang in langs}
            if len(hashes) != 1:
                raise ValueError(f'Mismatched evidence: {case}')
        metric = 'inner' if case in ('kernel', 'feedback') else 'wall'
        entry = result['cases'][case] = {'timeField': metric}
        values = {}
        for lang in langs:
            samples = [by_id[case, n, lang] for n in range(1, pairs+1)]
            entry[lang] = {k: stats([r[k] for r in samples]) for k in (metric, 'cpu', 'peakMiB')}
            values[lang] = [r[metric] for r in samples]
        entry['speedup'] = median(values['cpp']) / median(values['rust'])
        entry['pairedSpeedups'] = stats([a/b for a,b in zip(values['cpp'],values['rust'], strict=True)])
        entry['memoryRatio'] = entry['rust']['peakMiB']['median'] / entry['cpp']['peakMiB']['median']
    builds = json.loads((path.parent.parent/'build.json').read_bytes())['runs']
    for stage, keys in [('clean', ['clean']), ('compile', ['compile']), ('edit', ['edit1','edit2']),
                        ('noop', ['noop1','noop2'])]:
        result['build'][stage] = {lang: stats([r[key] for r in builds if r['name'].startswith(lang)
                                              for key in keys]) for lang in langs}
    return result


def report(summary):
    lines = ['| 场景 | C++ 秒（中位数及范围） | Rust 秒（中位数及范围） | 加速比 | C++ MiB | Rust MiB | 内存变化 |',
             '|---|---:|---:|---:|---:|---:|---:|']
    for case, row in summary['cases'].items():
        def timing(lang):
            t = row[lang][row['timeField']]
            return '{median:.3f} [{min:.3f}, {max:.3f}]'.format(**t)
        mem = [row[lang]['peakMiB']['median'] for lang in ('cpp','rust')]
        lines.append(f"| {case} | {timing('cpp')} | {timing('rust')} | {row['speedup']:.2f}× | "
                     f"{mem[0]:.2f} | {mem[1]:.2f} | {100*(row['memoryRatio']-1):+.1f}% |")
    lines += ['', '| 构建 | C++ 秒 | Rust 秒 | 耗时变化 |', '|---|---:|---:|---:|']
    for stage, row in summary['build'].items():
        a,b = (row[lang]['median'] for lang in ('cpp','rust'))
        lines.append(f'| {stage} | {a:.3f} | {b:.3f} | {100*(b/a-1):+.1f}% |')
    return '\n'.join(lines)


def export(path, dest):
    """Portable evidence without local paths. Pair zero is warm-up, not a measurement."""
    runs = json.loads(path.read_bytes())
    memory = json.loads(path.with_name('memory.json').read_bytes())
    builds = json.loads((path.parent.parent/'build.json').read_bytes())['runs']
    fields = ['suite', 'case', 'lang', 'pair', 'wall', 'inner', 'cpu', 'peakMiB', 'processes', 'sha256']
    with dest.open('x', newline='', encoding='utf8') as f:
        writer = csv.DictWriter(f, fieldnames=fields, lineterminator='\n')
        writer.writeheader()
        for r in builds:
            for name, seconds in r.items():
                if name != 'name':
                    writer.writerow(dict(suite='build', case=name, lang=r['name'][:-1],
                                         pair=r['name'][-1], wall=seconds))
        for suite, group in [('run', runs), ('memory', memory)]:
            for r in group:
                writer.writerow(dict(suite=suite, **r))


if __name__ == '__main__':
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('raw', type=Path)
    p.add_argument('--pairs', type=int, default=6)
    p.add_argument('--csv', type=Path, help='Export combined results to a new file after memory.py')
    args = p.parse_args()
    summary = summarize(args.raw, args.pairs)
    args.raw.with_name('summary.json').write_text(json.dumps(summary, indent=2), encoding='utf8')
    if args.csv:
        export(args.raw, args.csv)
    sys.stdout.reconfigure(encoding='utf-8')
    print(report(summary))

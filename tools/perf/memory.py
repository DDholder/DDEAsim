"""Control experiment: scan identical blocks with and without retaining parsed frames."""
import argparse
import json
from pathlib import Path
from statistics import median

from run import build_probes
from windows_job import run


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('raw', type=Path)
    args = p.parse_args()
    out = args.raw.resolve().parent
    base = out.parent
    build_probes(base)
    programs = {'cpp': base / 'cpp2/g1_probe.exe', 'rust': base / 'rust2/release/g1_probe.exe'}
    record = out / '0-cpp-hardware'
    results = []
    for n in range(7):
        for i, mode in enumerate(('stream', 'retain')):
            for lang in (list(programs) if (n+i) % 2 else list(reversed(programs))):
                text, counters = run([programs[lang], mode, record])
                if int(text) != 2001:
                    raise ValueError('Wrong number of frames')
                results.append(dict(pair=n, case=mode, lang=lang, **counters))
    (out/'memory.json').write_text(json.dumps(results, indent=2), encoding='utf8')
    for lang in programs:
        for mode in ('stream', 'retain'):
            peaks = [r['peakMiB'] for r in results if r['pair'] and r['case'] == mode and r['lang'] == lang]
            print(lang, mode, median(peaks), 'MiB', min(peaks), max(peaks))


if __name__ == '__main__':
    main()

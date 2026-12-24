"""Time G1 in alternating pairs, checking data outside each measured interval."""
import argparse
from hashlib import sha256
import json
from pathlib import Path
import shutil
import subprocess
import tempfile

from build import ROOT
from windows_job import run

HERE = Path(__file__).resolve().parent
MODES = ['open', 'pi', 'native', 'hardware', 'native-hardware']
CASES = [*MODES, 'kernel', 'feedback', 'metrics']


def build_probes(base):
    # Only extend the scratch copy produced by build.py, after product builds.
    if base.parent != ROOT / 'target' or not base.name.startswith('perf-'):
        raise ValueError('Expected output of build.py')
    src = base / 'src'
    config = json.loads((base / 'build.json').read_bytes())
    if len(config['runs']) != 4 or not all('edit2' in r for r in config['runs']):
        raise ValueError('Finish build.py first')
    jobs = str(config['jobs'])
    cmake = src / 'CMakeLists.txt'
    if 'add_executable(g1_probe ' not in cmake.read_text(encoding='utf8'):
        with cmake.open('a', encoding='utf8') as f:
            f.write('\nadd_executable(g1_probe probe.cpp)\n'
                    'target_link_libraries(g1_probe PRIVATE ddea_g1 ddea_kernel_project)\n'
                    'target_compile_options(g1_probe PRIVATE /utf-8)\n')
    shutil.copyfile(HERE / 'probe.cpp', src / 'probe.cpp')
    shutil.copyfile(HERE / 'probe.rs', src / 'crates/g1/src/bin/g1_probe.rs')
    subprocess.run(['cmake','--build',base/'cpp2','--parallel',jobs,'--target','g1_probe'], cwd=src, check=True)
    subprocess.run(['cargo','build','--locked','--offline','--release','-j',jobs,'--target-dir',base/'rust2',
                    '-p','ddea-g1','--no-default-features','--bin','g1_probe'], cwd=src, check=True)


def fingerprint(record):
    digest = sha256()
    for i in range(1, 33):
        for ext in ('.json', '.index.json'):
            digest.update((record / 'waves' / f'{i}{ext}').read_bytes())
    for name in ('events.jsonl', 'metrics.json'):
        digest.update((record / name).read_bytes())
    last = json.loads((record / 'waves/32.json').read_bytes())['frames'][-1]['values']
    return digest.hexdigest(), (last['vout'], last['iL'])


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('build', type=Path)
    p.add_argument('--pairs', type=int, default=6)
    args = p.parse_args()
    if args.pairs < 2 or args.pairs % 2:
        p.error('Use a positive even number of measured pairs')
    base = args.build.resolve()
    build_probes(base)
    out = Path(tempfile.mkdtemp(dir=base, prefix='run-'))
    print(out, flush=True)
    rust = base / 'rust2/release'
    cpp = base / 'cpp2'
    cli = {'cpp': cpp/'libs/platform/ddea.exe', 'rust': rust/'ddea.exe'}
    diff = {'cpp': cpp/'apps/ddea_diff/ddea_diff.exe', 'rust': rust/'ddea_diff.exe'}
    probe = {'cpp': cpp/'g1_probe.exe', 'rust': rust/'g1_probe.exe'}
    fixture = ROOT / 'tests/g1/acceptance'
    shutil.copyfile(fixture/'model.json', out/'model.json')
    model = json.loads((fixture/'buck.ddec').read_bytes())
    for mode in MODES:
        model['experiment']['workload']['mode'] = mode
        (out/f'{mode}.ddec').write_text(json.dumps(model), encoding='utf8')
    expected, endpoints = {}, {}
    rows = []
    for n in range(args.pairs + 1):
        # Round zero warms both builds. Rotate cases and reverse each pair's
        # order every round, so each implementation goes first equally often.
        offset = n % len(CASES)
        for case in CASES[offset:] + CASES[:offset]:
            order = ['cpp', 'rust'] if (n + CASES.index(case)) % 2 == 0 else ['rust', 'cpp']
            for lang in order:
                if case in MODES:
                    record = out / f'{n}-{lang}-{case}'
                    cmd = [cli[lang], 'run', out/f'{case}.ddec', '--out', record]
                elif case == 'metrics':
                    cmd = [diff[lang], '--metrics', out/'0-cpp-hardware', '--check-metrics', '--json']
                else:
                    source = 'open' if case == 'kernel' else 'hardware'
                    cmd = [probe[lang], case, out/f'{source}.ddec']
                text, counters = run(cmd)
                result = json.loads(text)
                if case in MODES:
                    if not (result['ok'] and result['D'] == result['S'] == 2001 and
                            result['mode'] == case and counters['processes'] >= 2):
                        raise RuntimeError(result)
                    digest, endpoint = fingerprint(record)
                    endpoints.setdefault(case, endpoint)
                    if expected.setdefault(case, digest) != digest:
                        raise RuntimeError(f'Trajectory changed: {record}')
                    counters['sha256'] = digest
                elif case == 'metrics':
                    if not result['passed'] or result['signals']['vout']['sampleCount'] != 200001:
                        raise RuntimeError(result)
                else:
                    if (result['v'], result['i']) != endpoints[source]:
                        raise RuntimeError(f'Probe endpoint mismatch: {result}, {endpoints[source]}')
                    counters['inner'] = result['seconds']
                rows.append(dict(pair=n, case=case, lang=lang, **counters))
                (out/'raw.json').write_text(json.dumps(rows, indent=2), encoding='utf8')
                print(n, case, lang, round(counters.get('inner', counters['wall']), 4),
                      round(counters['peakMiB'], 3), flush=True)
    print('PASS:', out / 'raw.json')


if __name__ == '__main__':
    main()

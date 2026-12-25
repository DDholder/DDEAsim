"""Windows P4 acceptance: real ngspice, not a replacement for the G3 PFC benchmark."""
import argparse
import bisect
import hashlib
import json
import math
import os
from pathlib import Path
import platform
import shutil
import statistics
import subprocess
import tempfile
import time


ROOT = Path(__file__).resolve().parents[1]
CLI = ROOT / os.environ.get('CARGO_TARGET_DIR', 'target') / 'release/ddea.exe'
TESTS = ROOT / 'tests'
CARD = TESTS / 'platform/p4/double.json'
SELECTION = CARD.with_name('window.json')
SPEC = TESTS / 'p4-batch.json'


def check(value, message):
    if not value:
        raise AssertionError(message)


def read(path):
    return json.loads(path.read_bytes())


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def run(*args, code=0):
    p = subprocess.run([CLI, *args], cwd=ROOT, capture_output=True, timeout=180)
    check(p.returncode == code, f'{args}: exit {p.returncode}, {p.stdout!r}, {p.stderr!r}')
    result = json.loads(p.stdout)
    check(result['ok'] == (code == 0), f'inconsistent exit and JSON: {result}')
    return result


def energies(wave, metrics):
    # Independent integration: insert both boundary samples into the cut trace.
    t, v, i = (wave[name] for name in ('timeS', 'vdsV', 'idsA'))
    check(all(a < b for a, b in zip(t, t[1:])), 'non-increasing SPICE time')
    check(max(v) == metrics['vdsPeakV'], 'Vds peak mismatch')

    def power(x):
        j = bisect.bisect_left(t, x)
        if t[j] == x:
            return v[j] * i[j]
        check(j > 0, 'metric window starts before first sample')
        r = (x - t[j - 1]) / (t[j] - t[j - 1])
        return math.prod((1 - r) * a[j - 1] + r * a[j] for a in (v, i))

    for w in metrics['windows']:
        a, b = w['startS'], w['endS']
        times = [a] + t[bisect.bisect_right(t, a):bisect.bisect_left(t, b)] + [b]
        values = list(map(power, times))
        total = math.fsum((times[j] - times[j-1]) * (values[j-1] + values[j]) / 2
                          for j in range(1, len(times)))
        check(math.isclose(total, w['energyJ'], rel_tol=1e-10, abs_tol=1e-16), 'switching energy mismatch')
    check({w['kind'] for w in metrics['windows']} == {'on', 'off'}, 'missing complete edges')


def cancel_case(work, grant, whole_batch):
    name = 'cancel-batch' if whole_batch else 'cancel-one'
    out = work / name
    spec = work / (name + '.json')
    spec.write_text(json.dumps(dict(maxParallel=1, memoryMiB=256, cases=[
        dict(caseId=case, device=CARD.name, seed=1, memoryMiB=256) for case in ('active', 'queued')
    ])), encoding='utf-8')
    with subprocess.Popen([CLI, 'batch', spec, '--out', out, *grant], cwd=ROOT,
                          stdout=subprocess.PIPE, stderr=subprocess.PIPE) as proc:
        deadline = time.monotonic() + 30
        while proc.poll() is None and time.monotonic() < deadline:
            log = next(out.glob('*/solver.log'), None)
            if log:
                (out if whole_batch else log.parent).joinpath('CANCEL').touch()
                break
            time.sleep(.01)
        stdout, stderr = proc.communicate(timeout=120)
    check(proc.returncode == 6, f'{name}: {stdout!r} {stderr!r}')
    rows = json.loads(stdout)['cases']
    expected = ['cancelled', 'cancelled' if whole_batch else 'succeeded']
    check([r['status'] for r in rows] == expected, f'{name}: {rows}')
    if whole_batch:
        check('runDir' not in rows[1], 'dispatched queued case after cancellation')
    return expected


def repetitions(work, grant, count, reference):
    """Measure one fixed full-record workload, not a no-output or UI profile."""
    spec = work / 'repeat.json'
    spec.write_text(json.dumps(dict(maxParallel=2, memoryMiB=512, cases=[
        dict(caseId=f'pulse-{i:04d}', device=CARD.name, seed=1, memoryMiB=256)
        for i in range(count)
    ])), encoding='utf-8')
    result = run('batch', spec, '--out', work / 'repeat', *grant)
    rows = result['cases']
    check(len(rows) == count, 'missing repetitions')
    for row in rows:
        check(digest(Path(row['runDir']) / 'raw.json') == reference, row['caseId'])
    times = sorted(row['elapsedMs'] for row in rows)
    return dict(profile='double-pulse/full-record', count=count, medianMs=statistics.median(times),
                p95Ms=times[math.ceil(.95 * count)-1], peakParallel=result['peakParallel'],
                peakWorkerBytes=max(r['result']['process']['peakWorkerBytes'] for r in rows),
                outputBytes=result['outputBytes'], batchMs=result['elapsedMs'])


def verify(work, grant, repeat):
    l1 = work / 'single-buck'
    source = run('run', TESTS / 'g1/acceptance/buck.ddec', '--out', l1)
    check(source['S'] == source['D'] == 2001 and source['simulated'], 'incomplete L1 record')
    before = {p.relative_to(l1): digest(p) for p in l1.rglob('*') if p.is_file()}
    report = {'os': platform.platform(), 'cpu': platform.processor(), 'cliSha256': digest(CLI),
              'solverWorkerSha256': digest(CLI.with_name('ddea_spice.exe')), 'cases': {}}
    batch = run('batch', SPEC, '--out', work / 'batch', *grant)
    rows = {r['caseId']: r for r in batch['cases']}
    check(list(rows) == ['buck', 'pulse', 'window'] and batch['peakParallel'] == 2
          and batch['peakReservedMiB'] <= batch['memoryMiB'], 'invalid scheduling')
    check(len({r['runDir'] for r in rows.values()}) == 3, 'shared case directory')
    record = Path(rows['buck']['runDir']) / 'record'
    for rel, sha in before.items():
        if rel.parts[0] == 'waves' or rel.name in ('events.jsonl', 'metrics.json'):
            check(digest(record / rel) == sha, f'batch mismatch: {rel}')
    check(rows['window']['result']['replay']['source']['runId'] == rows['buck']['result']['runId'],
          'window not linked to completed L1 case')
    report['batch'] = {k: batch[k] for k in ('peakParallel', 'peakReservedMiB', 'elapsedMs', 'outputBytes')}
    for case in ('pulse', 'window'):
        replay = case == 'window'
        args = ['--record', l1, '--window', SELECTION] if replay else []
        out = work / ('single-' + case)
        single = run('device', CARD, '--out', out, *grant, *args)
        row = rows[case]
        check(single['openLoop'] == replay and single['model']['calibration'] == 'unverified'
              and single['model']['convergence'] == 'converged', 'invalid solver status')
        check(single['process']['peakWorkerBytes'] > 0 and single['process']['solverMs'] > 0, 'missing resources')
        check(single['metrics'] == row['result']['metrics'] and
              digest(out / 'raw.json') == digest(Path(row['runDir']) / 'raw.json'), f'{case}: single/batch mismatch')
        wave = read(out / 'waves.json')
        energies(wave, single['metrics'])
        if replay:
            w = single['replay']
            check(single['initialization']['preRunVerified'] and wave['timeBase'] == 'L1'
                  and [e['tick'] for e in w['gates']] == [100000, 100052]
                  and math.isclose(wave['timeS'][0], w['startSeconds'], abs_tol=1e-15)
                  and math.isclose(wave['timeS'][-1], w['endSeconds'], abs_tol=1e-15), 'window timing or pre-run')
        report['cases'][case] = {k: single[k] for k in ('samples', 'solver', 'process', 'metrics', 'initialization')}
    check(before == {p.relative_to(l1): digest(p) for p in l1.rglob('*') if p.is_file()}, 'L2 modified source')
    # Incomplete source must not consume a solver process or create output.
    broken = work / 'broken'
    shutil.copytree(l1, broken)
    manifest = read(broken / 'manifest.json')
    manifest['D'] -= 1
    (broken / 'manifest.json').write_text(json.dumps(manifest), encoding='utf-8')
    run('device', CARD, '--record', broken, '--window', SELECTION, '--out', work / 'never', *grant, code=3)
    check(not (work / 'never').exists(), 'started from uncommitted L1 data')
    for path in (CARD, CARD.with_name('demo.lib')):
        shutil.copy(path, work)
    report['cancelBatch'] = cancel_case(work, grant, True)
    report['cancelOne'] = cancel_case(work, grant, False)
    if repeat:
        report['repeat'] = repetitions(work, grant, repeat, digest(work / 'single-pulse/raw.json'))
    report['ok'] = True
    return report


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--spice', type=Path, default=os.getenv('DDEA_NGSPICE'))
    parser.add_argument('--sha256', default=os.getenv('DDEA_NGSPICE_SHA256'))
    parser.add_argument('--repeat', type=int, default=0, help='extra full-record pulse runs (0..100)')
    options = parser.parse_args()
    if not 0 <= options.repeat <= 100:
        parser.error('--repeat must be in 0..100')
    if not options.spice or not options.sha256:
        parser.error('Supply both --spice and --sha256 for an authorized ngspice installation')
    root = ROOT / 'target/acceptance'
    root.mkdir(exist_ok=True, parents=True)
    work = Path(tempfile.mkdtemp(dir=root, prefix='p4-'))
    print('Evidence:', work, flush=True)
    result = verify(work, ['--spice', options.spice.resolve(), '--sha256', options.sha256], options.repeat)
    (work / 'report.json').write_text(json.dumps(result, indent=2), encoding='utf-8')
    print('PASS: P4 platform checks (not G3)')

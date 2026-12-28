"""Ordered G1 acceptance. Each invocation keeps a fresh evidence directory."""

import argparse
import json
import math
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile


HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
MODES = ('open', 'pi', 'native', 'hardware', 'native-hardware')


def check(ok, message):
    if not ok:
        raise RuntimeError(message)


def read(path):
    return json.loads(path.read_bytes())


def invoke(*cmd, expected=0):
    print('>', subprocess.list2cmdline(cmd), flush=True)
    result = subprocess.run(cmd, capture_output=True, timeout=150)
    if result.returncode != expected:
        raise RuntimeError(f'exit {result.returncode}: {result.stdout[-2048:]!r} {result.stderr[-2048:]!r}')
    return json.loads(result.stdout) if result.stdout.strip() else None


def frames(run):
    files = sorted((p for p in (run/'waves').glob('*.json') if p.stem.isdecimal()),
                   key=lambda p: int(p.stem))
    for i, path in enumerate(files, 1):
        check(int(path.stem) == i, 'gap in wave blocks')
        yield from read(path)['frames']


def verify_events(run, mode):
    hardware = 'hardware' in mode
    timings = {'pwm.load': 0}
    if mode != 'open':
        timings.update({'adc.latch': 1 if hardware else 0, 'adc.ready': 3 if hardware else 0,
                        'isr.write': 11 if hardware else 0})
    counts = dict.fromkeys(timings, 0)
    loads = []
    active = shadow = 50
    duty = 0.5
    gate = 0
    last_tick = -1
    for i, frame in enumerate(frames(run)):
        check(frame['s'] == i + 1 and len(frame['trace']) == (100 if i else 1), 'commit/trace gap')
        edges = []
        for t, _, _, level in frame['trace']:
            n = round(t / 1e-7)
            compare_value = shadow if n % 100 == 0 and n < 200000 else active
            check(level == int(n < 200000 and n % 100 < compare_value), f'wrong gate at tick {n}')
            if gate != level:
                edges.append((n, gate, level))
                gate = level
        recorded = []
        for event in frame['events']:
            source, tick = event['source'], event['tick']
            check(last_tick <= tick <= i * 100 and tick < 200000, 'event order or extra final tick')
            last_tick = tick
            if source in timings:
                check(tick == counts[source] * 100 + timings[source], f'{source} timing at {tick}')
                counts[source] += 1
                if source == 'pwm.load':
                    check((event['left'], event['right']) == (active, shadow), 'wrong PWM load sides')
                    active = shadow
                elif source == 'isr.write':
                    check(event['left'] == duty and 0.05 <= event['right'] <= 0.95, 'invalid ISR write')
                    duty = event['right']
                    shadow = math.floor(duty * 100 + 0.5)
            elif source == 'load':
                loads.append((tick, event['left'], event['right']))
            else:
                check(source == 'gate', f'unexpected event {source}')
                recorded.append((tick, event['left'], event['right']))
        check(edges == recorded, 'gate event does not match physical trace')
        signals = frame['values']
        check((signals['active'], signals['shadow'], signals['duty']) == (active, shadow, duty),
              'wrong committed registers')
    check(loads == [(50000, 12, 6)], 'load change not applied exactly once')
    check(all(v == 2000 for v in counts.values()), f'trigger counts: {counts}')
    check(frame['values']['calls'] == (0 if mode == 'open' else 2000), 'controller call count')


def compare(first, second):
    for i, (a, b) in enumerate(zip(frames(first), frames(second), strict=True)):
        check(a == b, f'first different commit: {i+1} ({first.name} vs {second.name})')


def history_inputs(cli, work):
    """旧格式在用户入口必须被拒绝。台架只为五个固定工况生成历史记录。"""
    for mode in MODES:
        doc = read(HERE/'buck.ddec')
        doc['experiment']['workload']['mode'] = mode
        project = work/(mode + '.ddec')
        project.write_text(json.dumps(doc), encoding='utf-8')
        before = project.read_bytes()
        refused = work/('refused-' + mode)
        for op in [('validate', project), ('compile', project, '--target', 'L1'), ('run', project, '--out', refused)]:
            result = invoke(cli, *op, expected=2)
            check(result['diagnostics'][0]['code'] == 'circuit.wiring_version'
                  and not refused.exists() and project.read_bytes() == before, f'{mode} 旧版输入未正确拒绝')
    archives = work/'test-archives'
    # 只构建独立的测试目标，不重链接待验 CLI、工作进程或变体程序。
    cmd = ['cargo', 'test', '--release', '--locked', '-p', 'ddea-g1', '--no-default-features',
           '--target-dir', ROOT/'target', '--test', 'fixed_archive', '--', 'fixed_g1_archives', '--exact']
    print('>', subprocess.list2cmdline(cmd), flush=True)
    subprocess.run(cmd, cwd=ROOT, env=dict(os.environ, DDEA_G1_TEST_ARCHIVES=str(archives)),
                   check=True, timeout=600)
    check((archives/'model.json').read_bytes() == (work/'model.json').read_bytes(), '历史模型与参考模型不一致')
    return archives


def main():
    parser = argparse.ArgumentParser()
    for key in ('cli', 'diff', 'variants', 'host', 'ui'):
        parser.add_argument('--' + key, type=Path, required=key not in ('host', 'ui'))
    args = parser.parse_args()
    work = Path(tempfile.mkdtemp(prefix='g1-', dir=Path.cwd())).resolve()
    print('Evidence:', work, flush=True)
    shutil.copyfile(HERE/'model.json', work/'model.json')
    archives = history_inputs(args.cli, work)
    report = {}
    for mode in MODES:
        archive, run = archives/mode, work/mode
        frozen = read(archive/'snapshot/input.json')
        manifest = read(archive/'manifest.json')
        check(frozen['model'] == read(work/(mode + '.ddec')) and manifest['digest'] == frozen['digest']
              and manifest['recordComplete'] and manifest['D'] == manifest['S'] == 2001,
              f'{mode} 的历史记录未绑定完整固定工况')
        response = invoke(args.cli, 'replay', archive, '--out', run)
        check(response['executor'] == 'worker' and response['match'] and response['workload'] == 'buck-g1'
              and response['simulated'] and response['digest'] == frozen['digest'] and response['mode'] == mode
              and response['D'] == response['S'] == 2001, 'wrong workload, snapshot or prefix')
        compare(archive, run)
        verify_events(run, mode)
        if mode.startswith('native'):
            compare(work/('pi' if mode == 'native' else 'hardware'), run)
        proof = invoke(sys.executable, '-B', HERE.parent/'reference'/'verify.py', run)
        check(proof['ok'], 'independent reference failed')
        if mode != 'open':
            check(abs(proof['measured']['voutMeanLast1ms'] - 12) <= 0.06, 'closed loop missed target')
        report[mode] = dict(response, proof=proof)
        print(mode, proof['measured'], flush=True)

    delta = invoke(args.diff, work/'pi', work/'hardware', '--json', expected=3)['firstDivergence']
    check(delta['found'] and delta['baselineEvent']['tick'] == 0 and
          delta['baselineEvent']['source'] == 'adc.latch' and
          delta['candidateEvent']['stateChanges'] == {'left': 0, 'right': 1}, 'wrong first divergence')
    report['firstDivergence'] = delta
    measured = invoke(args.diff, '--metrics', run, '--json', '--check-metrics')
    check(measured['passed'] and measured['isComplete'] and measured['simulated'] and
          measured['verifiedPrefixD'] == measured['lastCommitS'] == 2001, 'A2 readback failed')
    check(measured['signals']['vout']['sampleCount'] == 200001 and
          math.isclose(measured['signals']['vout']['rms'], proof['onlineVoutRms'], rel_tol=1e-4),
          'RMS mismatch or decimated input')
    report['metrics'] = measured
    if args.host:
        smoke = work/'desktop.json'
        invoke(args.host, '--smoke', '--ui-dir', args.ui, '--run-dir', run,
               '--smoke-timeout-ms', '60000', '--smoke-report', smoke)
        ui = read(smoke)
        check(ui['ok'] and ui['scopeRendered'] and ui['sharedBufferReceived'] and ui['isComplete'],
              'desktop did not render a complete run')
        report['desktop'] = ui

    report['variants'] = invoke(args.variants, work/'hardware', work, work/'small-queue')
    check(report['variants']['ok'], 'variant comparison failed')
    replay = work/'replay'
    check(invoke(args.cli, 'replay', run, '--out', replay)['match'], 'replay differed')
    compare(run, replay)
    invoke(args.diff, run, replay, '--json', '--check-metrics')

    # Only damage disposable copies. Keep all accepted runs and their model intact.
    damaged = work/'damaged'
    shutil.copytree(run, damaged, ignore=shutil.ignore_patterns('2.index.json'))
    prefix = invoke(args.cli, 'recover', damaged)
    check(prefix['D'] == 64 and not prefix['resumable'], 'recovery skipped the missing block')
    partial = invoke(args.diff, '--metrics', damaged, '--json', expected=3)
    check(not partial['passed'] and not partial['isComplete'] and partial['verifiedPrefixD'] == 64 and
          partial['signals']['vout']['sampleCount'] == 6301, 'A2 accepted a gap or discarded the prefix')
    if args.host:
        smoke = work/'incomplete.json'
        invoke(args.host, '--smoke', '--ui-dir', args.ui, '--run-dir', damaged,
               '--smoke-timeout-ms', '60000', '--smoke-report', smoke)
        ui = read(smoke)
        check(ui['ok'] and ui['scopeRendered'] and not ui['isComplete'] and ui['verifiedPrefixD'] == 64
              and ui['incompleteBannerRendered'], 'missing damaged-record warning')
        report['incompleteDesktop'] = ui
    invoke(args.cli, 'replay', damaged, '--out', work/'gap-output', expected=3)
    stale = work/'changed-resource'
    shutil.copytree(run, stale)
    manifest = read(stale/'manifest.json')
    manifest['projectRoot'] = str(stale)
    (stale/'manifest.json').write_text(json.dumps(manifest), encoding='utf-8')
    (stale/'model.json').write_text('{}', encoding='utf-8')
    failure = invoke(args.cli, 'replay', stale, '--out', work/'stale-output', expected=3)
    check(any(d['code'] == 'resource.changed' for d in failure['diagnostics']), 'missing model difference')
    check(not (work/'gap-output').exists() and not (work/'stale-output').exists(), 'invalid replay wrote output')
    report.update(ok=True, recoveredPrefix=prefix['D'], replayMatch=True)
    (work/'report.json').write_text(json.dumps(report, indent=2), encoding='utf-8')
    print('PASS:', work/'report.json', flush=True)


if __name__ == '__main__':
    main()

"""从保留的原始 UI、宿主与重放证据复核判定。不得改写原始证据。"""
import sys
import json
from pathlib import Path

from accept import CASES, rejection
from harness import REPORT, ROUND2, digest, ensure, read, recorded_frames, verify, write
from reference import check


def evaluate(folder, case, detail):
    build = read(folder / 'build.json')
    ensure(not build.get('failure'), build.get('failure'))
    if not case['valid']:
        return rejection(build, case, detail)
    project = folder / 'boot/blind.ddec'
    ensure(any(s.get('path') and Path(s['path']).resolve() == project.resolve()
               for s in build['saves']), '缺少真实另存回执。')
    reopened = read(folder / 'reopen.json')
    ensure(not reopened.get('failure'), reopened.get('failure'))
    ensure(Path(reopened['loads'][0]).resolve() == project.resolve(), '未重开原工程。')
    original = read(folder / 'evidence.json')
    ensure(digest(project) == original.get('saved'), '工程指纹已变化。')
    record = Path(reopened['outDir'])
    ensure(record.resolve().is_relative_to(REPORT.resolve()), '记录目录未隔离。')
    manifest = read(record / 'manifest.json')
    replay = read(folder / 'replay.json')
    ensure(replay['match'] and replay['simulated'] and manifest == read(folder / 'manifest.json'),
           '重放不匹配或原始证据已改变。')
    detail.update(replay=True, saved=digest(project), record=record.relative_to(REPORT).as_posix())
    check(case, build, manifest, list(recorded_frames(record)), detail)


def score(candidate):
    verify(candidate)
    rows = []
    regression = []
    for case in CASES:
        case_id = case['id']
        folders = sorted((p.parent for p in REPORT.glob(case_id + '*/evidence.json')),
                         key=lambda p: 1 if p.name == case_id else int(p.name.rsplit('-', 1)[-1]))
        ensure(folders, '缺少盲样原始证据 ' + case_id)
        folder = folders[-1]
        detail = dict(candidate=candidate, case=case, attempts=[p.name for p in folders])
        if (folder / 'verification-closed-interval.json').is_file():
            detail['initialReview'] = '首次按闭区间预约，终点差异见 verification-closed-interval.json。按 V07 半开区间复核。'
        evidence = folder / 'verification.json'
        try:
            source = read(folder / 'evidence.json')
            ensure(source['candidate'] == candidate and source['case'] == json.loads(json.dumps(case)),
                   '原始样例定义或候选身份有误。')
            if source.get('error'):
                detail.update(initial=source['error'], original='evidence.json')
            evaluate(folder, case, detail)
            detail['ok'] = True
        except Exception as error:
            detail.update(ok=False, error=str(error))
        write(evidence, detail)
        target = regression if ROUND2 and case_id == 'B09' else rows
        target.append(dict(id=case_id, valid=case['valid'], coverage=case['coverage'], ok=detail['ok'],
                           evidence=evidence.relative_to(REPORT).as_posix()))
        print(case_id, '通过' if detail['ok'] else '失败', detail.get('error', ''))
    verify(candidate)
    passed = all(r['ok'] for r in rows)
    write(REPORT / 'report.json', dict(candidate=candidate, reviewer='独立代理，非人工验收',
                                      cases=rows, regression=regression, ok=passed))
    return passed and all(r['ok'] for r in regression)


if __name__ == '__main__':
    sys.exit(0 if score(sys.argv[1]) else 1)

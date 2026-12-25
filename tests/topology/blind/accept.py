"""使用冻结版 DDEAsim 运行独立盲测。"""
import json
import sys
from harness import HERE, ROUND2, run, digest, ensure
from samples import CASES
if ROUND2:
    from round2 import CASES as NEW
    CASES = [*NEW, next(c for c in CASES if c['id'] == 'B09')]


def rejection(build, case, detail):
    code, index = case['bad']
    ensure(build.get('blocked') and not build['jobs'] and not build['saves'], '拒绝未生效或产生副作用。')
    selected = build.get('selection', [])
    diagnostics = build['diagnostics']
    matching = [d for d in diagnostics if d['code'] == code]
    detail.update(diagnostics=diagnostics, selection=selected, expected=code, blocked=True)
    ensure(matching, '未见预定机器码。')
    if case.get('bad_pin'):
        pin = build['ids'][index] + '.' + case['bad_pin']
        ensure(any(pin in d['message'] for d in matching), '未定位指定端子。')
    if code == 'circuit.missing_ground':
        # 整张图无地时没有可选中的接地器件，指针应指向元件集合。
        ensure(any('/components' in d['suggestions'] and '接地' in d['message'] for d in matching),
               '缺少全电路接地诊断。')
    else:
        ensure(any(d.get('target') in selected for d in matching) and build['ids'][index] in selected,
               '诊断未定位预期对象。')
    ensure(all(d['message'] and any(s.startswith('/') for s in d['suggestions']) for d in matching),
           '缺少原因或指针。')
    ensure(any('请' in d['text'] for d in diagnostics), '缺少修复建议。')


def execute(session, case, detail):
    script = 'const spec = ' + json.dumps(case) + ';\n' + (HERE / 'build.js').read_text(encoding='utf8')
    build = session.ui('build', script)
    if not case['valid']:
        return rejection(build, case, detail)
    detail['saved'] = session.built(build)
    result = session.ui('reopen', 'await simulate();', reopen=True)
    ensure(digest(session.project) == detail['saved'], '重开后工程内容发生变化。')
    manifest, frames = session.replay(result)
    detail['replay'] = True
    from reference import check
    check(case, build, manifest, frames, detail)


if __name__ == '__main__':
    cases = [case for case in CASES if len(sys.argv) == 2 or case['id'] in sys.argv[2:]]
    sys.exit(0 if run(sys.argv[1], cases, execute) else 1)

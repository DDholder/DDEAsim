"""在已核对的 UC32 包上操作两个工作台入口，保留完整桌面记录供异机复核。"""
import argparse
import os
from pathlib import Path
import shutil
import sys

ROOT = Path(__file__).resolve().parents[3]
TESTS = ROOT / 'crates/desktop/tests'
sys.path[:0] = [str(ROOT / 'tools'), str(TESTS)]

import control_portable_check as portable


def capture(archive, expected, evidence, dest):
    check = portable.check
    report = portable.read(evidence / 'report.json')
    check(report['ok'] and report['sha256'] == expected == portable.sha(archive),
          '请提供已完成自动检查的同一候选。')
    dest.mkdir(parents=True, exist_ok=False)
    bundle = portable.extract(archive, dest, expected)
    original = portable.read(evidence / 'files.json')
    check(portable.tree(bundle) == original, '解压程序与自动检查使用的包不同。')
    portable.layout(bundle)
    for key in list(os.environ):
        if key.upper().startswith(('DDEA', 'WEBVIEW2_', 'CARGO_', 'RUST', 'NODE_')):
            del os.environ[key]
    system = Path(os.environ['SystemRoot'])
    scratch = dest / 'temp'
    scratch.mkdir()
    os.environ.update(PATH=os.pathsep.join((str(system / 'System32'), str(system))),
                      TEMP=str(scratch), TMP=str(scratch), DDEA_DESKTOP_HOST=str(bundle / 'DDEAsim.exe'))
    from webview2_g2 import exercise
    os.chdir(scratch)
    results = {}
    for label, entry, action in [('circuit', 'm2.ddec', 'pi'), ('control', 'm2-control.ddea', 'alias')]:
        folder = dest / label
        folder.mkdir()
        for name in portable.INPUTS:
            shutil.copyfile(bundle / 'fixtures/unified/joint' / name, folder / name)
        inputs = portable.tree(folder)
        check(inputs == portable.tree(evidence / 'inputs'), '工作台输入与命令行输入不同。')
        reply, _ = exercise(folder / entry, editor=action, driver=TESTS / 'webview2_joint.js',
                            ui_dir=bundle / 'ui')
        portable.write(folder / 'desktop.json', reply)
        check(Path(reply['entry']).samefile(folder / entry) and
              Path(reply['root']).samefile(folder / 'm2.ddec'), '实际入口或根工程路径错误。')
        job = reply['completed']
        run = Path(job['outDir']).resolve(strict=True)
        check(run.parent == folder / '.ddea_runs' and run.name == job['runId']
              and job['status'] == 'completed', '运行目录、标识或状态不一致。')
        model = portable.read(run / 'manifest.json')
        check(model['runId'] == job['runId'] and model['worker']['planDigest'] == reply['plan']
              and reply['plan'] == reply['original'] and reply['control'] == report[label]['controlPlanDigest'],
              '工作台实际执行计划与编译计划或原控制计划不符。')
        check(all(portable.sha(folder / k) == v for k,v in inputs.items()), '测试改变了输入工程。')
        check([e['sequence'] for e in reply['events']] == [0,501,1999], '未逐一定位工作台控制事件。')
        results[label] = dict(runId=run.name, plan=reply['plan'], digest=model['digest'],
                              eventCount=reply['count'], entry=entry)
        print(f"{entry} 运行完成，{run.name}，{reply['count']} 条事件。", flush=True)
    check(portable.tree(bundle) == original and portable.sha(archive) == expected, '受测程序发生变化。')
    portable.write(dest / 'capture.json', dict(sha256=expected, results=results))


if __name__ == '__main__':
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('--archive', type=Path, required=True)
    p.add_argument('--sha256', required=True)
    p.add_argument('--evidence', type=Path, required=True)
    p.add_argument('--out', type=Path, required=True)
    a = p.parse_args()
    capture(a.archive.resolve(), a.sha256.lower(), a.evidence.resolve(), a.out.resolve())

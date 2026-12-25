"""Q18 独立代理验收。只使用已冻结的生产包、冒烟宿主和同版本命令行。"""

from datetime import datetime, timezone
from hashlib import sha256
import json
import os
from pathlib import Path
import shutil
import sys
import traceback


HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
ROUND = os.environ.get('DDEA_BLIND_ROUND', '2')
if ROUND not in ('1', '2'):
    raise ValueError('DDEA_BLIND_ROUND 只接受 1 或 2。')
ROUND2 = ROUND == '2'
FROZEN = (ROOT / os.environ.get('DDEA_BLIND_FROZEN', 'target/topology-final' if ROUND2
                                else 'target/topology-blind')).resolve()
REPORT = (ROOT / os.environ.get('DDEA_BLIND_REPORT', 'target/acceptance/topology-blind-v2' if ROUND2
                                else 'target/acceptance/topology-blind')).resolve()
BOOT = ROOT / 'tests/app/fixtures/a3/v06_buck_coupled'
sys.path.insert(0, str(ROOT / 'tools'))
sys.path.insert(0, str(ROOT / 'crates/desktop/tests'))
os.environ['DDEA_DESKTOP_HOST'] = str(FROZEN / 'release/desktop_host.exe')
from topology_candidate import identity
from webview2_g2 import cli, exercise, read, recorded_frames


def ensure(condition, message):
    if not condition:
        raise AssertionError(message)


def write(path, value):
    path.write_text(json.dumps(value, ensure_ascii=False, indent=2, allow_nan=False), encoding='utf8')


def digest(path):
    return sha256(path.read_bytes()).hexdigest()


def verify(candidate):
    frozen = read(FROZEN / 'candidate.json')
    ensure(frozen['candidate'] == candidate, '指定指纹与冻结清单不一致。')
    actual = identity(FROZEN / 'release', FROZEN / 'ui', FROZEN / 'capabilities.json')
    ensure(actual == frozen, '冻结程序、生产工作台或能力目录发生变化。')


class Session:
    def __init__(self, folder):
        self.folder = folder
        self.boot = folder / 'boot'
        self.actions = []
        shutil.copytree(BOOT, self.boot)
        self.entry = self.boot / 'buck_coupled.ddec'
        self.project = self.boot / 'blind.ddec'
        self.template = self.boot / 'part.ddec'
        ensure(not self.project.exists() and not self.template.exists(), '另存路径已占用。')

    def ui(self, name, script, *, reopen=False):
        entry = self.project if reopen else self.entry
        ensure(entry.is_file(), '界面打开路径不存在。')
        driver = self.folder / (name + '.js')
        source = (HERE / 'driver.js').read_text(encoding='utf8')
        driver.write_text(source.replace('/* 执行盲测动作 */', script), encoding='utf8')
        os.environ.update(DDEA_SMOKE_SAVE_CIRCUIT=self.project.name,
                          DDEA_SMOKE_SAVE_TEMPLATE=self.template.name,
                          TEMP=str(REPORT), TMP=str(REPORT))
        self.actions.append(name)
        result, _ = exercise(entry, ui_dir=FROZEN / 'ui', driver=driver)
        write(self.folder / (name + '.json'), result)
        shutil.copy2(entry.parent / 'smoke.json', self.folder / (name + '-host.json'))
        ensure(not result.get('failure'), result.get('failure'))
        if reopen:
            ensure(Path(result['loads'][0]).resolve() == entry.resolve(), '重开路径与保存工程不符。')
        return result

    def built(self, result):
        ensure(self.project.is_file() and self.project.stat().st_size, '宿主未写出工程。')
        ensure(any(s.get('path') and Path(s['path']).resolve() == self.project.resolve()
                   for s in result['saves']), '缺少宿主对该路径的保存回执。')
        return digest(self.project)

    def replay(self, result):
        record = Path(result['outDir']).resolve()
        ensure(record.is_dir() and record.is_relative_to(REPORT.resolve()), '作业记录未写入隔离目录。')
        manifest = read(record / 'manifest.json')
        write(self.folder / 'manifest.json', manifest)
        replay = cli('replay', record, '--out', self.folder / 'replay')
        write(self.folder / 'replay.json', replay)
        ensure(replay['match'] and replay['simulated'], '命令行重放未匹配。')
        frames = list(recorded_frames(record))
        ensure(frames, '缺少原始记录帧。')
        return manifest, frames


def run(candidate, cases, execute):
    verify(candidate)
    ensure(len({c['id'] for c in cases}) == len(cases), '盲样编号重复。')
    REPORT.mkdir(parents=True, exist_ok=True)
    report = dict(candidate=candidate, reviewer='独立代理，非人工验收',
                  started=datetime.now(timezone.utc).isoformat(), cases=[], regression=[])
    for case in cases:
        case_id = case['id']
        ensure(case_id.isalnum(), '盲样编号只允许字母和数字。')
        folder = REPORT / case_id
        attempt = 1
        while folder.exists():
            attempt += 1
            folder = REPORT / f'{case_id}-ui-{attempt}'
        folder.mkdir(exist_ok=False)
        evidence = folder / 'evidence.json'
        row = dict(id=case_id, valid=case['valid'], coverage=case['coverage'], ok=False,
                   evidence=evidence.relative_to(REPORT).as_posix())
        detail = dict(candidate=candidate, case=case)
        try:
            verify(candidate)
            session = Session(folder)
            detail['actions'] = session.actions
            execute(session, case, detail)
            verify(candidate)
            row['ok'] = True
        except Exception as error:
            detail.update(error=str(error), trace=traceback.format_exc())
        detail['ok'] = row['ok']
        write(evidence, detail)
        report['regression' if ROUND2 and case_id == 'B09' else 'cases'].append(row)
        write(REPORT / 'execution.json', report)
        print(case_id, '通过' if row['ok'] else '失败', detail.get('error', ''), flush=True)
    verify(candidate)
    report['finished'] = datetime.now(timezone.utc).isoformat()
    write(REPORT / 'execution.json', report)
    return all(row['ok'] for row in report['cases'] + report['regression'])

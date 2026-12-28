"""本机联合工况跨包回归。用新包完整重放冻结 C 留存记录的副本，逐帧、逐事件核对。"""
import argparse
from collections import Counter
import hashlib
import json
from pathlib import Path
import shutil
import sys
import tempfile
import zipfile

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / "tools"))
sys.path.insert(0, str(Path(__file__).resolve().parent))
from control_evidence import check, digest, invoke, read, write
from control_portable_compare import register
from equivalence import EXCLUDED, _identical, _manifest, _same


BASE = ROOT / "target/acceptance"
CATALOG = ROOT / "docs/控制联合仿真候选C验收索引.json"


def programs(bundle, expected):
    archive = bundle.with_suffix(".zip")
    check(digest(archive) == expected, "发布包摘要不一致。")
    result = {}
    with zipfile.ZipFile(archive) as z:
        for name in ("runtime/ddea.exe", "runtime/ddea_worker.exe"):
            item, = [f for f in z.infolist() if f.filename.replace("\\", "/") == bundle.name + "/" + name]
            with z.open(item) as stream:
                result[name] = hashlib.file_digest(stream, "sha256").hexdigest()
            check(result[name] == digest(bundle / name), f"{name} 与归档程序不符。")
    return result


def references(index, report):
    """先核对归档时登记的清单和用例报告，再按原报告的计划、编号或清单摘要定位记录。"""
    hashes = index["证据文件SHA256"]

    def evidence(path):
        key = path.relative_to(ROOT).as_posix()
        check(digest(path) == hashes[key], f"{key} 与候选 C 验收索引不符。")
        report["anchors"][key] = hashes[key]
        return read(path)

    base = BASE / "control-U9-candidate-C-279289296"
    expected = index["候选包SHA256"]
    group = base / "uc31-C/run-20261226-154413"
    summary = evidence(group / "summary.json")
    check(summary["before"]["zip"] == summary["after"]["zip"] == expected, "第一组候选 C 摘要错误。")
    for name in ("cedar", "maple", "mountain", "turquoise"):
        folder = group / name / "cli"
        row = summary["cases"][name]
        check(row["audit"]["pass"] and row["sha256"]["cli/manifest.json"] == digest(folder / "manifest.json"),
              f"{name} 的已验收清单不符。")
        yield name, folder, 625
    for name in ("cap", "rate", "trip", "dual"):
        root = base / "uc31-C2" / name
        row = evidence(root / "比较.json")
        folder = root / ".ddea_runs" / row["桌面记录"]
        check(row["通过"] and row["模型摘要"] == read(folder / "manifest.json")["digest"]
              and row["事件数"] == read(folder / "metrics.json")["events"], f"{name} 的验收记录不符。")
        yield name, folder, 241
    root = BASE / "uc18-continuity-ey_kv_1d"
    continuity = evidence(root / "report.json")
    check(continuity["ok"] and continuity["sha256"] == expected, "贯穿样板来源错误。")
    for control in ("PI", "PID"):
        for mode in ("m2", "feedback", "m3"):
            folder = root / control / mode
            check(continuity[control][mode]["planDigest"] == read(folder / "manifest.json")["worker"]["planDigest"],
                  f"{control} 的 {mode} 计划不符。")
            yield f"{control}-{mode}", folder, 2001
    capture = evidence(base / "capture-C/capture.json")
    check(capture["sha256"] == expected, "双入口采集来源错误。")
    for entry in ("circuit", "control"):
        row = capture["results"][entry]
        folder = base / "capture-C" / entry / ".ddea_runs" / row["runId"]
        check(row["digest"] == read(folder / "manifest.json")["digest"], f"{entry} 双入口模型不符。")
        yield entry, folder, 2001


def compare(source, target, count):
    manifest = _manifest(source)
    _same(manifest, _manifest(target), "manifest")
    worker = manifest["worker"]
    check(manifest["engine"] == "circuit-l1/1" and manifest["status"] == "completed"
          and manifest["D"] == manifest["S"] == manifest["lastSeen"] == worker["samples"] == count
          and manifest["digest"] == read(source / "snapshot/input.json")["digest"], "源记录不完整。")
    blocks = (count + 63) // 64
    paths = ["snapshot/input.json", "events.jsonl", "metrics.json", "diagnostics.jsonl"]
    for i in range(1, blocks + 1):
        paths.extend((f"waves/{i}.json", f"waves/{i}.index.json"))
    for folder in (source, target):
        files = {p.relative_to(folder).as_posix() for p in folder.rglob("*") if p.is_file()}
        check(files == {*paths, "manifest.json"}, f"{folder.name} 文件缺失或多余。")
    signature = hashlib.sha256()
    for name in paths:
        data = (source / name).read_bytes()
        _identical(name, data, (target / name).read_bytes())
        signature.update(hashlib.sha256(data).digest())

    # 上面已证明两边持久字节一致，只需一次遍历来核对帧内事件与独立事件流。
    events = Counter()
    seen, last = 0, None
    with (target / "events.jsonl").open("rb") as stream:
        for block in range(1, blocks + 1):
            for frame in read(target / f"waves/{block}.json")["frames"]:
                seen += 1
                # 逐 tick 转秒与浮点周期乘法可能相差一个末位，时刻本身已在波形字节中逐个核对。
                check(frame["s"] == seen and frame["microstep"] == 0
                      and (frame["time"] == 0 if last is None else frame["time"] > last),
                      f"第 {seen} 帧的时间或微步不符。")
                last = frame["time"]
                for i, event in enumerate(frame["events"]):
                    full = dict(event, s=seen, time=frame["time"], eventIndex=i, microstep=event.get("microstep", 0))
                    _same(full, json.loads(stream.readline()), f"第 {seen} 帧事件 {i}")
                    events[event["source"]] += 1
        check(seen == count and last == worker["endTime"] and not stream.read(1), "帧、终止时间或事件数不符。")
    _same(dict(samples=count, events=sum(events.values()), lastTime=last),
          read(target / "metrics.json"), "记录指标")
    return dict(frames=seen, events=sum(events.values()), sources=events, digest=manifest["digest"],
                channels=len(worker["channels"]), planDigest=worker["planDigest"], files=len(paths),
                contentSha256=signature.hexdigest(), eventsSha256=digest(target / "events.jsonl"))


def run(bundle, sha256, work, report):
    index = read(CATALOG)
    old = BASE / "control-U9-candidate-C-279289296/packages/DDEAsim-win-x64"
    report.update(indexSha256=digest(CATALOG), oldSha256=index["候选包SHA256"], sha256=sha256,
                  oldPrograms=programs(old, index["候选包SHA256"]), programs=programs(bundle, sha256))
    check(report["oldPrograms"] != report["programs"], "待验程序与冻结 C 相同。")
    seen = set()
    for name, original, count in references(index, report):
        print(f"正在重放 {name}", flush=True)
        case = work / name
        source, target = case / "original", case / "replay"
        shutil.copytree(original, source)
        row = report["cases"][name] = dict(source=original.relative_to(ROOT).as_posix(),
                                           originalRunId=register(seen, source))
        output = invoke(case, "run", bundle / "runtime/ddea.exe", "replay", source, "--out", target)
        row["replayRunId"] = register(seen, target, read(output), replay=True)
        row.update(compare(original, target, count))
    rows = report["cases"].values()
    check(len(rows) == 16 and programs(bundle, sha256) == report["programs"], "用例缺失或程序变化。")
    report.update(ok=True, frames=sum(v["frames"] for v in rows), events=sum(v["events"] for v in rows))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bundle", type=Path, required=True, help="待验的 DDEAsim-win-x64 目录")
    parser.add_argument("--sha256", required=True, help="待验 ZIP 的 SHA256")
    args = parser.parse_args()
    work = Path(tempfile.mkdtemp(dir=BASE, prefix="compare-C-"))
    print(f"本机跨包证据目录 {work}", flush=True)
    report = dict(ok=False, cases={}, anchors={}, excluded=EXCLUDED, scriptSha256=digest(Path(__file__)))
    try:
        run(args.bundle.resolve(), args.sha256, work, report)
        print(f"核对通过，共 {report['frames']} 帧、{report['events']} 个事件。")
    except Exception as exc:
        report["error"] = str(exc)
        raise
    finally:
        write(work / "report.json", report)


if __name__ == "__main__":
    main()

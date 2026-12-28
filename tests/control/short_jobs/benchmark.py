"""短作业三版本交错复验。使用 U0 夹具生成器与 U9 计时边界，计时结束后核对记录。"""
import argparse
import itertools
import json
import math
import platform
import shutil
import statistics
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / "tools"))
sys.path.insert(0, str(Path(__file__).resolve().parent))
from control_baseline_perf import _check, _execute, _fixtures
from control_evidence import check, digest, read, write
from equivalence import compare


CASES = ("V06", "C")
BUILDS = ("U0", "C0", "C1")
ORDERS = tuple(itertools.permutations(BUILDS))


def stats(samples):
    return {"median": statistics.median(samples), "p95": sorted(samples)[math.ceil(.95 * len(samples)) - 1]}


def binaries(cli):
    return {name: digest(cli.with_name(name)) for name in ("ddea.exe", "ddea_worker.exe")}


def stage(args, work):
    gate = read(args.anchor / "report.json")
    check(gate["localPassed"] and gate["zipSha256"] == args.sha256, "候选 C 的原验收批次或摘要错误。")
    check(digest(args.anchor / "package.json") == gate["packageSha256"], "包内程序清单有变化。")
    programs = {}
    for label, source in zip(BUILDS, (args.old, args.frozen, args.optimized)):
        dest = work / label
        dest.mkdir()
        version = binaries(source)
        # 同层级、同长度的独立目录，每次实际启动对应的同版工作进程。
        for name, value in version.items():
            if label == "C0":
                expected = read(args.anchor / "package.json")["runtime/" + name]
                check(value == expected, f"冻结 C 的 {name} 不一致。")
            elif label == "U0":
                expected = read(args.anchor / "legacy/legacy.json")["binaries"]["previous"][name]
                check(value == expected, f"U0 的 {name} 不一致。")
            shutil.copyfile(source.with_name(name), dest / name)
        check(binaries(dest / "ddea.exe") == version, "程序副本摘要错误。")
        programs[label] = version
    check(programs["C1"] != programs["C0"], "优化版与原版相同，不能据此认定优化有效。")
    # 原始工程由既有工具生成，必须连同依赖、参数和改线变体逐字节匹配存档。
    inputs = {}
    for case in CASES:
        dest = work / case
        dest.mkdir()
        _fixtures(ROOT, case, dest / "input")
        inputs[case] = {p.name: digest(p) for p in (dest / "input").iterdir()}
        original = args.anchor / "paired" / case / "input"
        check(inputs[case] == {p.name: digest(p) for p in original.iterdir()}, f"{case} 输入有变化。")
    return programs, inputs


def measure(work, count):
    rows = []
    for i in range(count + 1):
        for case in CASES if i % 2 else reversed(CASES):
            for pos, label in enumerate(ORDERS[i % len(ORDERS)], start=1):
                dest = work / case / f"{i:03}-{label}"
                dest.mkdir()
                record = dest / "record"
                result, wall, peak = _execute(ROOT, dest, "run", work / label / "ddea.exe",
                                               "run", dest.parent / "input/model.ddec", "--out", record)
                check(result["ok"] and result["D"] == result["S"] == 101, f"{dest} 帧数错误。")
                rows.append(dict(case=case, version=label, iteration=i, order=pos, warmup=i == 0,
                                 wallMs=wall * 1000, peakBytes=peak, runId=result["runId"]))
        if i and i % 6 == 0:
            print(f"三版本均完成 {i} 轮。", flush=True)
    check(len(rows) == len({v["runId"] for v in rows}), "出现重复的运行编号。")
    write(work / "samples.json", rows)
    return rows


def verify(work, anchor, rows, report):
    identities = {r["runId"] for r in rows}
    for case in CASES:
        reference = anchor / "paired" / case / "candidate-1/record"
        evidence = compare(reference, reference)
        expected = (15, 646) if case == "V06" else (6, 0)
        check((evidence["channels"], evidence["events"]) == expected, f"{case} 参考工况不符。")
        for row in (x for x in rows if x["case"] == case):
            run = work / case / f"{row['iteration']:03}-{row['version']}"
            path = run / "record"
            check(row["runId"] == read(path / "manifest.json")["runId"], "回执与记录编号不符。")
            try:
                check(compare(reference, path) == evidence, "重复核对结果不一致。")
            except ValueError as exc:
                raise ValueError(f"{run} 与冻结 C 的首差为 {exc}") from exc
        # 旧记录交给新程序重放，再复核新程序刚写出的记录。
        for label in BUILDS:
            dest = work / case / f"replay-{label}"
            dest.mkdir()
            source = work / case / f"001-{label}" / "record"
            reply, _, _ = _execute(ROOT, dest, "replay", work / "C1/ddea.exe", "replay", source,
                                   "--out", dest / "record")
            check(reply["ok"] and reply["match"] and reply["runId"] not in identities
                  and reply["runId"] == read(dest / "record/manifest.json")["runId"]
                  and compare(reference, dest / "record") == evidence,
                  f"{case} 的 {label} 记录未能完整重放。")
            identities.add(reply["runId"])
        data = {b: [x["wallMs"] for x in rows if x["case"] == case and x["version"] == b
                    and not x["warmup"]] for b in BUILDS}
        diffs = [a - b for a, b in zip(data["C1"], data["C0"], strict=True)]
        timings = {b: stats(v) for b, v in data.items()}
        report["cases"][case] = dict(evidence=evidence, timings=timings, pairedMedianMs=statistics.median(diffs),
                                      faster=sum(x < 0 for x in diffs), replays=len(BUILDS))
        print(case, timings, flush=True)


def measure_core(args, work, report):
    """在独立的计量程序内复核原始帧、算法工作量及非首帧推进耗时。"""
    meters = {"C0": args.baseline_meter, "C1": args.optimized_meter}
    before = {k: digest(p) for k, p in meters.items()}
    check(before["C0"] != before["C1"], "两份内核计量程序相同。")
    data = []
    for case in CASES:
        reference = None
        for i in range(args.rounds + 1):
            for label in list(meters)[::1 if i % 2 else -1]:
                folder = work / case / f"core-{i:03}-{label}"
                folder.mkdir()
                trace = folder / "trace.jsonl"
                core, _, _ = _execute(ROOT, folder, "core", meters[label], folder.parent / "input", trace)
                # 用同版 CLI 已实测的首份记录校核每个采样和事件。
                shutil.copytree(folder.parent / f"001-{label}/record", folder / "run")
                _check(folder, case, core, [json.loads(line) for line in trace.read_bytes().splitlines()])
                invariant = {k: v for k, v in core.items() if not k.endswith("Seconds")}
                invariant["traceSha256"] = digest(trace)
                if reference is None:
                    reference = invariant
                check(reference == invariant, f"{case} {label} 内核轨迹或求解次数不同。")
                times = {k.removesuffix("Seconds") + "Ms": v * 1000
                         for k, v in core.items() if k.endswith("Seconds")}
                data.append(dict(case=case, version=label, iteration=i, warmup=i == 0, **times))
        summary = {k: {field: stats([row[field] for row in data if row["case"] == case
                                     and row["version"] == k and not row["warmup"]])
                       for field in times} for k in meters}
        report["cases"][case]["core"] = dict(invariant=reference, timings=summary)
        print(case, "推进中位数（ms）", {k: t["advanceMs"]["median"] for k, t in summary.items()}, flush=True)
    check(before == {k: digest(p) for k, p in meters.items()}, "计量程序发生变化。")
    write(work / "core.json", data)
    report.update(meters=before, coreSha256=digest(work / "core.json"))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--old", required=True, type=Path, help="U0 的 ddea.exe")
    parser.add_argument("--frozen", required=True, type=Path, help="冻结 C 的 ddea.exe")
    parser.add_argument("--optimized", required=True, type=Path, help="新构建的 ddea.exe")
    parser.add_argument("--anchor", required=True, type=Path, help="冻结 C 的 U9 原始验收目录")
    parser.add_argument("--sha256", required=True, help="冻结 C 的 ZIP 摘要")
    parser.add_argument("--rounds", default=30, type=int, help="不含预热，至少 6 轮且为 6 的倍数")
    parser.add_argument("--baseline-meter", type=Path, help="优化前构建的 control_baseline.exe")
    parser.add_argument("--optimized-meter", type=Path, help="优化后构建的 control_baseline.exe")
    args = parser.parse_args()
    check(bool(args.baseline_meter) == bool(args.optimized_meter), "计量程序须成对提供。")
    check(args.rounds >= 6 and not args.rounds % 6, "每组须完整覆盖六种执行顺序。")
    parent = ROOT / "target/acceptance"
    parent.mkdir(parents=True, exist_ok=True)
    work = Path(tempfile.mkdtemp(dir=parent, prefix="short-jobs-"))
    print("本轮证据目录", work, flush=True)
    report = dict(ok=False, cases={}, rounds=args.rounds, os=platform.platform(),
                  anchorZip=args.sha256, anchorReport=digest(args.anchor / "report.json"))
    try:
        programs, inputs = stage(args, work)
        report.update(programs=programs, inputs=inputs)
        rows = measure(work, args.rounds)
        report["samplesSha256"] = digest(work / "samples.json")
        verify(work, args.anchor, rows, report)
        if args.baseline_meter:
            measure_core(args, work, report)
        for label in BUILDS:
            check(binaries(work / label / "ddea.exe") == programs[label], "计时后程序指纹变化。")
        for case in CASES:
            check(inputs[case] == {p.name: digest(p) for p in (work / case / "input").iterdir()},
                  f"{case} 原始输入发生变化。")
        report["equivalent"] = True
        for case, data in report["cases"].items():
            t = data["timings"]
            check(t["C1"]["median"] < t["C0"]["median"] and data["pairedMedianMs"] < 0,
                  f"{case} 本轮未确认相对候选 C 有改善。")
        report["ok"] = True
    except Exception as exc:
        report["error"] = str(exc)
        raise
    finally:
        write(work / "report.json", report)


if __name__ == "__main__":
    main()

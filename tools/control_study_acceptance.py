"""U7 冻结专项命令、P4 批次和正式记录，对照旧求解路径及独立数值检查。"""
from concurrent.futures import ThreadPoolExecutor
import json
from pathlib import Path
import re
import shutil

from control_evidence import ROOT, digest, check, read, invoke, write
import control_llc_check
import control_pfc_check

CASES = ROOT / "tests/control/unified/study"


def command(work, name, *args, expected=0):
    data = read(invoke(work, name, *args, expected=expected, timeout=600))
    check(data["ok"] == (expected == 0), f"{name} 响应与退出码不符")
    return data


def build(work, target, report):
    opts = ("--release", "--locked", "--offline", "--target-dir", target)
    tests = report["results"]["tests"] = {}
    for name, package, args, key in [
        ("llc", "cli", ["--lib", "llc"], "uc25"),
        ("g3", "cli", ["--bin", "ddea", "g3_pfc"], "warm_closed_loop"),
        ("p4", "cli", ["--test", "p4"], "invalid_schedule"),
        ("study", "record", ["--test", "study"], "uc26"),
        ("pfc", "compiler", ["--lib", "--test", "pfc", "uc26_"], "uc26"),
        ("plant", "kernel", ["--lib", "pfc_plant::driven"], "driven"),
        ("app", "app", ["--test", "g3_batch"], "study_summary"),
        ("desktop", "desktop", ["--bin", "desktop_host", "bridge::study"], "study")
    ]:
        print("验证专项运行与相关回归", name, flush=True)
        out = invoke(work, name, "cargo", "test", *opts, "-p", "ddea-" + package, *args, timeout=900)
        passed = re.findall(r"^test (\S+) \.\.\. ok$", out.read_text(encoding="utf-8"), re.M)
        check(any(key in test for test in passed), f"{name} 缺少预期通过的测试")
        tests[name] = passed
    ui = ROOT / "ui/packages/workbench"
    invoke(work, "canvas", "node", "node_modules/typescript/bin/tsc", "--project", "../canvas",
           "--emitDeclarationOnly", cwd=ui)
    invoke(work, "typecheck", "node", "node_modules/typescript/bin/tsc", "--noEmit", cwd=ui)
    invoke(work, "workbench", "node", "node_modules/vitest/vitest.mjs", "run",
           "tests/studyRecord.test.tsx", "tests/g3_batch.test.tsx", cwd=ui)
    invoke(work, "build", "cargo", "build", *opts, "-p", "ddea-cli", "--bin", "ddea",
           "--bin", "ddea_llc", timeout=900)
    bins = [target / "release" / name for name in ("ddea.exe", "ddea_llc.exe")]
    report["binaries"] = {p.name: digest(p) for p in bins}
    return bins


def verify_record(root, source):
    manifest = read(root / "manifest.json")
    check(manifest["status"] == "completed" and manifest["recordComplete"] is True and
          manifest["caseId"] == source["caseId"] and manifest["kind"] == source["kind"] and
          manifest["S"] == manifest["D"] == (10000 if source["kind"] == "pfc" else 65) and
          read(root / "snapshot.json") == source and manifest["snapshotSha256"] == digest(root / "snapshot.json")
          and manifest["framesSha256"] == digest(root / "frames.jsonl"), f"{root} 记录不全")
    return manifest


def single(work, cli, name, reference, attempt=None):
    folder = work / name
    folder.mkdir()
    input_file = CASES / f"{name}.json"
    source = read(input_file)
    run = command(folder, "single", cli, "study", input_file, "--out", folder / "record")
    current = verify_record(folder / "record", source)
    root = folder / "record"
    if attempt:
        check(attempt["status"] == "succeeded" and attempt["result"]["simulated"] is True and
              attempt["result"]["summary"] == current["summary"], f"{name} 批次状态或指标不符")
        root = Path(attempt["result"]["output"])
        check(root.samefile(Path(attempt["runDir"]) / "record"), f"{name} 记录路径错配")
        candidate = verify_record(root, source)
        check(candidate["runId"] == attempt["result"]["runId"] != current["runId"] == run["runId"] and
              all(candidate[key] == current[key] for key in ("framesSha256", "snapshotSha256", "summary")),
              f"{name} 批次和单跑内容不一致")
    replay = command(folder, "replay", cli, "replay", root, "--out", folder / "again")
    again = verify_record(folder / "again", source)
    check(replay["replay"]["identical"] and replay["replay"]["firstDifference"] is None and
          again["runId"] not in (current["runId"], replay["replay"]["leftRunId"]) and
          all(again[key] == current[key] for key in ("framesSha256", "snapshotSha256", "summary")),
          f"{name} 重放不同")
    s = current["summary"]
    with (root / "frames.jsonl").open("rb") as stream:
        rows = [json.loads(line) for line in stream]
    check(len(rows) == current["D"], f"{name} 帧数错误")
    if source["kind"] == "llc":
        check(s["fixed_table_match"] == (True if attempt else None) and s["legacy_match"] and s["passed"],
              f"{name} 对照路径或适用域不符")
        metrics = control_llc_check.audit(rows, s, reference if attempt else None)
        metrics["lastHigh"] = {k: s["fine"]["high"][k] for k in ("verdict", "clamp_ns")}
    else:
        original = None
        if attempt:
            config = {"format": "ddea.g3-pfc/1", **source["config"]}
            write(folder / "reference.json", config)
            original = command(folder, "original", cli, "g3-pfc", folder / "reference.json")
            check(original["solver"]["method"] == "segmented_rk4" and
                  s["solver"]["method"] == "segmented_gauss_legendre4", "专项求解器来源不符")
        metrics = control_pfc_check.audit(rows, s, replay["replay"], original)
    evidence = dict(case=name, frames=current["S"], single=current["runId"],
                    batch=attempt["result"]["runId"] if attempt else None, replay=again["runId"],
                    snapshot=current["snapshotSha256"], digest=current["framesSha256"],
                    metrics=metrics, firstDifference=None)
    write(folder / "audit.json", evidence)
    print("单跑、重放与独立复算通过", name, flush=True)
    return name, evidence


def negatives(work, cli):
    src = work / "llc-100-10-1430/record"
    other = work / "llc-100-10-1440/record"
    diff = command(work, "first", cli, "study-diff", src, other)
    check(not diff["sameInput"] and not diff["identical"] and diff["firstDifference"]["frame"] == 1,
          "未定位两个死区工况的首个差异")
    for name in ("frames.jsonl", "snapshot.json", "manifest.json"):
        folder = work / ("bad-" + name)
        shutil.copytree(src, folder)
        file = folder / name
        if name == "frames.jsonl":
            file.write_bytes(file.read_bytes()[:-7])
        else:
            data = read(file)
            if name == "snapshot.json":
                data["config"]["dead_ticks"] += 1
            else:
                data["summary"]["fine"]["gain"] += 1
            write(file, data)
        out = folder.parent / ("invalid-" + name)
        err = command(work, name + "-refused", cli, "replay", folder, "--out", out, expected=3)
        check(err["diagnostics"][0]["code"] == "record.invalid" and not out.exists(), "损坏后仍执行了重放")
    source = read(CASES / "llc-100-10-1430.json")
    write(work / "input.json", source)
    spec = dict(maxParallel=1, memoryMiB=64, cases=[
        dict(caseId="case-mismatch", study="input.json", seed=0, memoryMiB=64),
        dict(caseId=source["caseId"], study="input.json", seed=0, memoryMiB=64)])
    write(work / "mixed.json", spec)
    mixed = command(work, "identity", cli, "batch", work / "mixed.json", "--out", work / "mixed", expected=6)
    bad, good = mixed["cases"]
    check(bad["status"] == "failed" and "标识" in bad["reason"] and not (Path(bad["runDir"]) / "record").exists()
          and good["status"] == "succeeded" and good["result"]["framesSha256"] == digest(src / "frames.jsonl"),
          "批次未隔离错误的工况身份")
    unstable = read(CASES / "pfc-warm-144.json")
    unstable["config"].update(voltageKp=0, voltageKi=0)
    write(work / "unstable.json", unstable)
    command(work, "unstable", cli, "study", work / "unstable.json", "--out", work / "unstable", expected=6)
    m = read(work / "unstable/manifest.json")
    check(m["status"] == "failed" and "稳定" in m["error"] and m["S"] == m["D"] == 0 and
          not m["recordComplete"] and "summary" not in m, "未稳态时错误地发布了稳态结果")
    return {"firstDifference": diff, "damagedRejected": 3, "wrongCaseRefused": True, "unstable": m["error"]}


def matrix(work, cli, old, report):
    result = report["results"]
    reference = read(invoke(work, "original-llc", old, timeout=300))
    check(reference["passed"] and len(reference["points"]) == 18, "原 LLC 参考未通过")
    attempts = {}
    for kind, count in (("llc", 18), ("pfc", 9)):
        batch = command(work, kind + "-batch", cli, "batch", CASES / f"{kind}-batch.json",
                        "--out", work / (kind + "-records"))
        check(batch["format"] == "ddea.batch/1" and batch["success"] and len(batch["cases"]) == count,
              f"{kind} 批次未全部成功")
        attempts.update({row["caseId"]: row for row in batch["cases"]})
    check(len(attempts) == 27, "工况重复")
    names = [*attempts, "llc-feedback", "pfc-previous-mean", "pfc-timed", "pfc-gain"]
    with ThreadPoolExecutor(max_workers=3) as pool:
        cases = result["cases"] = dict(pool.map(lambda n: single(work, cli, n, reference, attempts.get(n)), names))
    bounds = []
    for a, b, state, other in [(1430, 1440, "Failed", "Critical"), (1451, 1452, "Critical", "Critical"),
                               (1550, 1560, "Critical", "Established")]:
        low, high = [cases[f"llc-100-10-{n}"]["metrics"]["lastHigh"] for n in (a, b)]
        check((low["verdict"], high["verdict"]) == (state, other), "ZVS 区间错误")
        if a == 1451:
            check(low["clamp_ns"] == 0 < high["clamp_ns"], "未找到首次钳位")
        bounds.append([a/10, b/10])
    check(bounds == [[x["lower_ns"], x["upper_ns"]] for x in reference["boundaries"]], "新旧边界不符")
    baseline = cases["pfc-warm-160"]["metrics"]
    check(abs(baseline["meanBusV"] - 399.9991) <= .001 and abs(baseline["thdPercent"] - 6.80465) <= .001,
          "160 Ω 母线或 THD 超出预设偏差")
    result["boundsNs"] = bounds
    result["negatives"] = negatives(work, cli)
    report["checks"] = {"UC25": "通过", "UC26": "通过"}


def run(work, target, report):
    bins = build(work, target, report)
    matrix(work, *bins, report)
    check(report["binaries"] == {p.name: digest(p) for p in bins}, "专项可执行文件在验收中改变")

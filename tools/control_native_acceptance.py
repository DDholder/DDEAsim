"""U6 使用测试临时副本编译 C 模块、检查受信启动、符号、真实门极和失败前缀。"""
from collections import Counter
import json
import os
from pathlib import Path
import re
import shutil

from control_evidence import ROOT, digest, check, read, invoke


def native_debugger():
    explicit = os.environ.get("DDEA_U6_CDB") or shutil.which("cdb.exe")
    if explicit:
        return Path(explicit)
    return Path(os.environ.get("ProgramFiles(x86)", r"C:\Program Files (x86)")) / "Windows Kits/10/Debuggers/x64/cdb.exe"


def lines(path):
    return [json.loads(s) for s in path.read_text(encoding="utf-8").splitlines()]


def audit(work):
    results = []
    status = Counter()
    mixed = 0
    for manifest in sorted(work.glob("native-*/.ddea_runs/*/manifest.json")):
        path = manifest.parent
        m = read(manifest)
        snap = read(path / "snapshot/input.json")
        rows = lines(path / "frames.jsonl")
        events = lines(path / "events.jsonl")
        calls = [e for e in events if e["source"] == "cblock.step"]
        status[m["status"], len(rows), len(calls)] += 1
        check(m["D"] == m["S"] == len(rows) and m["recordComplete"] == (m["status"] == "completed"),
              f"{path} 终态与提交记录不符")
        check(m["snapshotSha256"] == digest(path / "snapshot/input.json") and
              m["framesSha256"] == digest(path / "frames.jsonl") and m["eventsSha256"] == digest(path / "events.jsonl")
              and m["dllSha256"] == snap["dllSha256"] and m["compilerDigest"] == snap["compilerDigest"],
              f"{path} 快照或记录摘要不符")
        check([e for f in rows for e in f["events"]] == events, f"{path} 独立事件流与帧不同")
        vector = snap["nativeInput"]["vectors"]
        plans = {tuple(i["path"]): i for i in vector["instances"]}
        sides = Counter(event["side"] for event in calls)
        if set(sides) == {"left", "right"}:
            mixed += 1
            check(m["status"] == "completed" and len(rows) == len(calls) == 10
                  and m["transitions"] == ["accepted", "paused", "resumed", "paused", "resumed", "completed"]
                  and rows[1]["time"] == 1e-7 and calls[1]["tick"] == 100000,
                  "交错向量的两次暂停、恢复或第二帧实际采样时刻不正确")
            check(len(vector["rows"]) == len(rows) and
                  all(row["time"] == req["tick"] / 1e12 and row["events"] == [event] and
                      event["path"] == req["path"] and event["tick"] == req["tick"]
                      for req, row, event in zip(vector["rows"], rows, calls, strict=True)),
                  "交错输入向量的实际采样、实例路径或帧时间改变")
        last, ordinal, counters = {}, Counter(), Counter()
        error = 0.
        for call in calls:
            key = tuple(call["path"])
            inst = plans[key]
            check(call["side"] == inst["side"], f"{key} 的实际输入侧别与冻结定义不同")
            first = inst["periodTicks"] if inst["trigger"] == "periodic" else 0
            dt = call["tick"] - last[key] if key in last else first
            check(call["sequence"] == ordinal[key] and call["dtTicks"] == dt, f"{key} 触发或间隔错误")
            last[key] = call["tick"]
            ordinal[key] += 1
            if call["reset"]:
                counters[key] = 0
            counters[key] += 1
            data = call["inputs"]
            voltage, current = data["feedback"]
            e = data["reference"] - voltage - current / 2
            expected = min(.95, max(.05, .5 + (inst["params"]["gain"] + dt/1e10) * e))
            out = call["outputs"]
            error = max(error, abs(out["duty"]-expected))
            check(call["callCount"] == ordinal[key] and out["calls"] == counters[key]
                  and out["enable"] == int(not data["fault"]) and error < 1e-12, f"{key} 输出或调用数不符")
        results.append(dict(record=path.relative_to(work).as_posix(), status=m["status"], frames=len(rows),
                            calls=len(calls), inputSides=dict(sides), maxError=error, firstDifference=None))
    check(mixed == 1, "缺少左右输入交错的暂停恢复记录，或出现重复试验")
    check(status == Counter({("completed", 10, 10): 3, ("completed", 21, 20): 1,
                             ("completed", 21, 15): 1, ("failed", 1, 1): 2,
                             ("failed", 2, 2): 1, ("cancelled", 3, 3): 1}), f"缺少实际作业或终态次数不符 {status}")
    logs = list(work.glob("native-*/debugger.log"))
    check(len(logs) == 1 and re.search(rb"native\.c\(\d+\)", logs[0].read_bytes()) and
          b"!ddea_step" in logs[0].read_bytes(), "未能用调试符号定位到原生源码")
    return {"records": results, "symbolEvidence": logs[0].relative_to(work).as_posix()}


def run(work, target, report):
    opts = ("--release", "--locked", "--offline", "--target-dir", target)
    debugger = native_debugger()
    check(debugger.is_file(), "未找到 Windows SDK x64 调试器，可用 DDEA_U6_CDB 指向本机 cdb.exe")
    env = {**os.environ, "DDEA_U6_EVIDENCE": str(work), "DDEA_U6_CDB": str(debugger)}
    invoke(work, "build", "cargo", "build", *opts, "-p", "ddea-desktop", "--bin", "desktop_host",
           "--bin", "ddea_cblock_runner", timeout=900)
    bins = [target / "release" / name for name in ("desktop_host.exe", "ddea_cblock_runner.exe")]
    report["binaries"] = {p.name: digest(p) for p in bins}
    tests = report["results"]["tests"] = {}
    for name, package, args, expected in [
        ("runner", "desktop", ["--bin", "ddea_cblock_runner"], ["uc23", "uc24", "runner_verifies"]),
        ("host", "desktop", ["--bin", "desktop_host", "cblock", "--", "--test-threads=1"],
         ["uc23", "uc24", "cblock_debug_pause", "cblock_sources_trust"]),
        ("app", "app", ["--test", "native_circuit", "--test", "native_header"], ["uc23", "uc24"]),
        ("inputs", "app", ["--lib", "cblock_vectors"], ["uc23", "uc24"]),
        ("control", "control", ["--test", "v04"], ["v04"]),
        ("kernel", "kernel", ["--test", "feedback_stop", "--test", "v02", "--test", "n2"], ["uc21", "uc23"]),
        ("compiler", "compiler", ["--test", "hardware", "--test", "joint_protection", "--test", "joint_continuous",
                                  "--test", "joint_eka", "--test", "joint_instances"], ["uc20", "uc21", "uc22", "uc15", "uc18", "uc19"])
    ]:
        print("验证原生模块和受影响的回归", name, flush=True)
        out = invoke(work, name, "cargo", "test", *opts, "-p", "ddea-" + package, *args, env=env, timeout=900)
        log = out.read_text(encoding="utf-8")
        passed = re.findall(r"^test (\S+) \.\.\. ok$", log, re.M)
        check(all(any(key in test for test in passed) for key in expected),
              f"{name} 缺少预期通过的测试")
        if name == "host":
            for case in ("uc23_cblock_waveform_preserves_input_side_only",
                         "uc23_cblock_pause_and_resume_use_committed_vector_time"):
                check(any(test.endswith("::" + case) for test in passed), f"未通过侧别或实际时刻检查 {case}")
        tests[name] = passed
        if name == "host":
            report["results"].update(audit(work))
    ui = ROOT / "ui/packages/workbench"
    invoke(work, "canvas", "node", "node_modules/typescript/bin/tsc", "--project", "../canvas",
           "--emitDeclarationOnly", cwd=ui)
    invoke(work, "typecheck", "node", "node_modules/typescript/bin/tsc", "--noEmit", cwd=ui)
    invoke(work, "workbench", "node", "node_modules/vitest/vitest.mjs", "run",
           "tests/cblockVectors.test.tsx", "tests/a4_panels.test.tsx", "tests/workbench_components.test.tsx", cwd=ui)
    check(report["binaries"] == {p.name: digest(p) for p in bins}, "原生宿主或工作进程在验收中被替换")
    report["checks"] = {"UC23": "通过", "UC24": "本机开发候选通过，干净机便携包另验"}

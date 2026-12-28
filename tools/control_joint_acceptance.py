"""U4 实际电路、双入口、整定、改接、逐实例独立复算和原有回归。"""
from copy import deepcopy
from math import exp
import os
import re
import shutil

from control_baseline_plants import eka
from control_evidence import ROOT, check, digest, invoke, read, write
from control_independent_acceptance import frames


BASE = ROOT / "tests/control/unified"


def simulate(cli, work, entry, kind="run"):
    result = read(invoke(work, kind, cli, "run", entry, "--out", work / kind))
    rows = frames(work / kind)
    check(result["simulated"] and result["S"] == result["D"] == len(rows), f"{entry} 提交数或执行器错误")
    check(rows[0]["planDigest"] == result["planDigest"], f"{entry} 首帧摘要不符")
    return result, rows


def rc(cli, dest):
    errors = []
    final = []
    exact = 2/3 * (1-exp(-0.3/1.1))
    for step in (10, 5):
        work = dest / f"rc-{step}"
        shutil.copytree(BASE / "continuous", work)
        entry = work / "rc-pi.ddec"
        doc = read(entry)
        doc["experiment"]["maxStep"] = step*1e-6
        write(entry, doc)
        _, rows = simulate(cli, work, entry)
        check(len(rows) == 101, "连续 RC 记录长度错误")
        last = rows[-1]["values"]['V["v","0"]']
        final.append(last)
        errors.append(abs(last-exact))
    ratio = errors[0] / errors[1]
    check(3.9 < ratio < 4.1 and errors[1] < 2e-8, f"RC 误差或收敛阶不符 {errors}")
    return dict(reference=exact, voltages=final, errors=errors, ratio=ratio)


def operating_point(work, cli, pid):
    # 保留同一个控制模板，仅生成工作点分析输入及实例覆盖。
    entry = work / ("m2-pid.ddec" if pid else "m2.ddec")
    project = read(entry)
    instance = project["instances"][0]
    template = work / instance["relativePath"]
    original = digest(template)
    controller = next(c for c in read(template)["components"] if c["id"] == "controller")
    design = read(ROOT / "tests/control/c3/buck.json")
    parts = {part["id"]: part for part in project["components"]}
    design.update(vin_v=parts["Vin"]["value"], l_h=parts["L1"]["value"], c_f=parts["C1"]["value"],
                  load_ohm=parts["load"]["value"], duty=instance["overrides"]["bias"],
                  switching_hz=project["experiment"]["coupling"]["drivers"][0]["frequency"],
                  method="zoh", kp=controller["kp"] if pid else 0.02, ki=controller["ki"],
                  limits=[controller["min"], controller["max"]])
    del design["prewarp_rad_s"]
    if pid:
        design["derivative"] = {"kd": controller["kd"], "filter_rad_s": controller["filterRadS"]}
    else:
        del design["derivative"]
    write(work / "design.json", design)
    analysis = read(invoke(work, "design", cli, "tune", work / "design.json"))
    check(analysis["operating_point"]["voltage_v"] == 12 and analysis["operating_point"]["current_a"] == 1,
          "M2 工作点不符")
    if pid:
        check(analysis["l1_pi"] is None and controller["realization"] == "c3", "微分支路被截断")
    else:
        pi = analysis["l1_pi"]
        check(abs(pi["kp"]-0.0199) < 1e-13 and pi["ki"] == 10 and pi["bias"] == 0.5, "PI 映射错误")
        instance["overrides"].update(pi)
        write(entry, project)
    return entry, template, original, analysis


def verify_instance(cli, work, instance, rows):
    result = read(invoke(work, "standalone-"+instance, cli, "replay", work / "run", "--instance",
                         instance, "--out", work / ("standalone-"+instance)))
    events = [e for row in rows for e in row["events"] if e.get("path") == [instance]]
    samples = [e for e in events if e["source"] == "control.sample"]
    blocks = [{k: v for k, v in e.items() if k != "path"} for e in events if "clockId" in e]
    actual = [e for f in frames(work / ("standalone-"+instance)) for e in f["events"]]
    check(result["simulated"] and result["match"] and result["samples"] == len(samples)
          and result["comparedEvents"] == len(blocks) == len(actual) > 0, "独立重放计数或执行器错误")
    for i, (a, b) in enumerate(zip(blocks, actual)):
        check(a == b, f"{instance} 第 {i+1} 个块事件不符")
    check(result["sourcePlanDigest"] == rows[0]["planDigest"], "独立重放的来源与原计划不符")
    return dict(samples=len(samples), blockEvents=len(blocks), firstCommand=samples[0]["outputs"]["duty"],
                digest=result["planDigest"], firstDifference=None)


def coupled(cli, dest, mode):
    work = dest / mode
    shutil.copytree(BASE / "joint", work)
    if mode in ("m2", "pid"):
        entry, template, original, analysis = operating_point(work, cli, mode == "pid")
    else:
        entry = work / ("dual.ddec" if mode == "dual" else "buck.ddec")
        template = work / read(entry)["instances"][0]["relativePath"]
        original = digest(template)
    if mode == "feedback":
        doc = read(entry)
        doc["experiment"]["coupling"]["measurements"][1]["p"] = "node_1"
        write(entry, doc)
    plan = read(invoke(work, "compile", cli, "compile", entry, "--target", "L1", "--explain"))
    result, rows = simulate(cli, work, entry)
    check(plan["planDigest"] == result["planDigest"], "预检和工作进程联合计划不同")
    check(len(rows) == (21 if mode == "dual" else 2001), "记录窗口不完整")
    evidence = dict(planDigest=result["planDigest"], frames=len(rows), templateSha256=original)
    if mode == "m2":
        peer, second = simulate(cli, work, work / "m2-control.ddea", "peer")
        check(rows == second and result["digest"] == peer["digest"], "双入口波形或快照不一致")
        evidence["sameEntry"] = True
    if mode in ("m2", "pid"):
        evidence["operatingPoint"] = analysis["operating_point"]
        evidence["mapped"] = analysis["l1_pi"]
        if mode == "pid":
            filtered = [e["state"]["filter"] for r in rows for e in r["events"] if e["source"] == "controller.out"]
            check(len(filtered) == 2000 and any(filtered), "未保存微分滤波状态")
    check(digest(template) == original, "联合执行改写了控制模板")
    write(template, {"projectId": "临时副本已修改"})
    ids = ["ctrlA", "ctrlB"] if mode == "dual" else ["ctrl_pi"]
    evidence["instances"] = {key: verify_instance(cli, work, key, rows) for key in ids}
    if mode == "feedback":
        check(abs(evidence["instances"]["ctrl_pi"]["firstCommand"]-0.6212) < 1e-10, "改接未读取目标电压")
        for key in ("isr.write", "pwm.load"):
            n = sum(e["source"] == key for r in rows for e in r["events"])
            check(n == 2000, f"{key} 数目错误")
            evidence[key] = n
    if mode in ("m2", "dual"):
        replay = read(invoke(work, "replay", cli, "replay", work / "run", "--out", work / "replay"))
        check(replay["match"] and rows == frames(work / "replay"), "全电路冻结重放有差异")
        invalid = read(invoke(work, "unknown", cli, "replay", work / "run", "--instance", "unknown",
                              "--out", work / "invalid", expected=2))
        check(invalid["diagnostics"][0]["code"] == "control.instance" and not (work / "invalid").exists(),
              "未知实例未在作业前阻断")
    return evidence


def run(work, target, report):
    opts = ("--release", "--locked", "--offline", "--target-dir", target)
    invoke(work, "build", "cargo", "build", *opts, "-p", "ddea-cli", "--bin", "ddea",
           "--bin", "ddea_worker", timeout=900)
    cli = target / "release/ddea.exe"
    bins = [cli, cli.with_name("ddea_worker.exe")]
    report["binaries"] = {p.name: digest(p) for p in bins}
    results = report["results"]
    results["rc"] = rc(cli, work)
    for mode in ("m2", "pid", "feedback", "dual"):
        print("核对联合执行与实例回放", mode, flush=True)
        results[mode] = coupled(cli, work, mode)
    print("核对双相电路", flush=True)
    (work / "eka").mkdir()
    results["eka"] = eka(ROOT, cli, work / "eka")
    tests = results["tests"] = {}
    for package, args, keys in [
        ("compiler", ("--test", "joint_continuous", "--test", "dynamics", "--test", "joint_instances",
                      "--test", "joint_eka", "--", "--nocapture"), ["uc15", "uc16", "uc17", "uc18", "uc19", "q10", "q11"]),
        ("record", ("--test", "joint", "--test", "control"), ["uc18", "uc17", "uc09"]),
        ("app", ("--test", "joint_record"), ["uc18"]),
        ("cli", ("--test", "p3"), ["shared_control_template_is_isolated_and_replay_is_frozen"]),
        ("desktop", ("--bin", "desktop_host", "joint_"), ["joint_"])
    ]:
        output = invoke(work, package, "cargo", "test", *opts, "-p", "ddea-" + package, *args,
                        env={**os.environ, "DDEA_U4_RECORD": str(work / "dual/run")}, timeout=900)
        passed = re.findall(r"^test (\S+) \.\.\. ok$", output.read_text(encoding="utf-8"), re.M)
        check(all(any(key in name for name in passed) for key in keys), f"{package} 缺少实际通过的用例")
        tests[package] = passed
    ui = ROOT / "ui/packages/workbench"
    invoke(work, "typecheck", "node", "node_modules/typescript/bin/tsc", "--noEmit", cwd=ui)
    invoke(work, "workbench", "node", "node_modules/vitest/vitest.mjs", "run",
           "tests/jointControl.test.tsx", "tests/controlTuning.test.tsx", "tests/controlInspection.test.tsx",
           "tests/controlRun.test.tsx", cwd=ui)
    check(report["binaries"] == {p.name: digest(p) for p in bins}, "验收期间二进制文件发生变化")
    report["checks"] = {f"UC{n}": "通过" for n in range(15, 20)}

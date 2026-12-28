"""U8 按实际接受拍验证双幅 L1 注入、冻结重放、测量定义和外部报告。"""
from concurrent.futures import ThreadPoolExecutor
import math
import re

from control_evidence import ROOT, check, read, digest, invoke, write
from control_injection_check import audit

JOINT = ROOT / "tests/control/unified/joint"
EXTERNAL = ROOT / "tests/control/unified/sweep"


def build(work, target, report):
    opts = ("--release", "--locked", "--offline", "--target-dir", target)
    tests = report["results"]["tests"] = {}
    for name, package, args, key in [
        ("control", "control", ["--test", "l1_injection"], "uc27_real_pll"),
        ("reference", "control", ["--lib", "injection::tests"], "v11_"),
        ("compiler", "compiler", ["--test", "l1_injection"], "uc27_light"),
        ("app", "app", ["--test", "sweep_uc28", "--test", "g3_sweep"], "uc28"),
        ("desktop", "desktop", ["--bin", "desktop_host", "sweep"], "sweep_uc28")
    ]:
        print("验证注入与比较", name, flush=True)
        out = invoke(work, name, "cargo", "test", *opts, "-p", "ddea-" + package, *args, timeout=900)
        passed = re.findall(r"^test (\S+) \.\.\. ok$", out.read_text(encoding="utf-8"), re.M)
        check(any(key in test for test in passed), f"{name} 缺少预期通过的测试")
        tests[name] = passed
    ui = ROOT / "ui/packages/workbench"
    invoke(work, "canvas", "node", "node_modules/typescript/bin/tsc", "--project", "../canvas",
           "--emitDeclarationOnly", cwd=ui)
    invoke(work, "typecheck", "node", "node_modules/typescript/bin/tsc", "--noEmit", cwd=ui)
    invoke(work, "workbench", "node", "node_modules/vitest/vitest.mjs", "run",
           "tests/studySweep.test.tsx", "tests/g3_sweep.test.tsx", cwd=ui)
    invoke(work, "build", "cargo", "build", *opts, "-p", "ddea-cli", "--bin", "ddea", timeout=900)
    cli = target / "release/ddea.exe"
    report["binaries"] = {"ddea.exe": digest(cli)}
    return cli


def single(work, cli, name):
    path = JOINT / ("injection" + ("" if name == "basic" else "-" + name) + ".json")
    record = work / name
    reply = read(invoke(work, "case-" + name, cli, "sweep", path, "--out", record))
    result = audit(record)
    check(reply["ok"] and result["runId"] == reply["runId"] and result["frames"] == reply["frames"],
          f"{name} 运行信息不一致")
    points = result["points"]
    if name == "basic":
        check([p["reasons"] for p in points] == [[], [], ["Unsettled"]], "原窗口的有效频带与预期不符")
        check(read(record / "manifest.json")["trials"] == read(EXTERNAL / "l1-result.json")["trials"],
              "工作台导入夹具与实际测量不一致")
    elif name in ("limited", "light"):
        key = "Limited" if name == "limited" else "ModeChanged"
        check(key in points[0]["reasons"], f"{name} 未识别真实异常")
    else:
        check(all(not p["reasons"] for p in points), f"{name} 缺少有效频点")
    write(work / f"{name}-audit.json", result)
    print("逐拍与双档积分复算通过", name, flush=True)
    return name, result


def check_external():
    left, right = [read(EXTERNAL / f"external-{key}.json") for key in ("hz", "synthetic")]
    check(left["synthetic"] and right["synthetic"] and left["calibration"] == right["calibration"]
          and left["uncertainty"] == right["uncertainty"], "外部夹具元数据不符")
    previous = None
    crossings = []
    for a, b in zip(left["curve"]["points"], right["curve"]["points"], strict=True):
        hz = a["frequency"]
        check(abs(hz - b["frequency"]/math.tau) < 1e-9, "Hz 与 rad/s 换算不符")
        if a.get("gap"):
            check(a["gain"] is None and b["phase"] is None and b["gap"], "缺口未保留")
            previous = None
            continue
        phase = math.degrees(b["phase"])
        gain = 20*math.log10(b["gain"])
        check(abs(math.remainder(a["phase"]-phase, 360)) < 1e-9 and abs(gain - a["gain"]) < 1e-9,
              "外部记录的原始角度或增益不符")
        if previous:
            f, g, p = previous
            phase = p + math.remainder(phase-p, 360)
            if gain*g < 0:
                x = -g/(gain-g)
                crossings.append({"hz": f * (hz/f)**x, "phase": p + x*(phase-p)})
        previous = hz, gain, phase
    check(len(crossings) >= 3 and not any(1000 < p["hz"] < 2000 for p in crossings),
          "跨越无效频带或漏掉交越")
    return {"synthetic": True, "crossings": crossings, "hardware": "pending"}


def run(work, target, report):
    cli = build(work, target, report)
    result = report["results"]
    ref = read(invoke(work, "first-order", cli, "sweep", JOINT / "reference.json"))
    check(ref["ok"] and ref["sourceKind"] == "software_reference" and
          abs(ref["gainDb"]+3.0103) <= .01 and abs(ref["phaseDeg"]+45) <= .1, "一阶对象核验失败")
    result["firstOrder"] = ref
    names = ["basic", "extended", "plant", "closed", "limited", "light"]
    with ThreadPoolExecutor(max_workers=2) as pool:
        cases = result["cases"] = dict(pool.map(lambda n: single(work, cli, n), names))
    record = work / "basic"
    again = work / "again"
    response = read(invoke(work, "rerun", cli, "replay", record, "--out", again))
    check(response["replay"]["identical"] and response["runId"] != cases["basic"]["runId"]
          and digest(again / "frames.jsonl") == cases["basic"]["digest"], "冻结重放不一致")
    result["replay"] = response
    # 仅改本轮重放出的副本，原始工程及主记录保留。
    for i, name in enumerate(("snapshot/models/buck-model.json", "snapshot/input.json", "frames.jsonl")):
        path = again / name
        size = path.stat().st_size
        with path.open("r+b") as f:
            f.seek(size - 1)
            old = f.read(1)
            f.truncate(size-1)
        dest = work / f"invalid-{i}"
        diag = read(invoke(work, f"rejected-{i}", cli, "replay", again, "--out", dest, expected=3))
        check(not diag["ok"] and diag["diagnostics"] and not dest.exists(), "损坏记录错误地启动了重放")
        with path.open("ab") as f:
            f.write(old)
    check(audit(again)["digest"] == cases["basic"]["digest"], "复原后记录不同")
    result["external"] = check_external()
    check(report["binaries"]["ddea.exe"] == digest(cli), "扫频程序在验收中改变")
    report["checks"] = {"UC27": "通过", "UC28": "软件验证通过，样机待验"}

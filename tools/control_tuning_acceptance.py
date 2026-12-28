"""U3 的独立闭环时域、真实断环频响和参数应用检查。"""
from cmath import exp as cexp, phase
from copy import deepcopy
from math import degrees, exp, log10, pi, remainder, tan
import re

from control_evidence import ROOT, check, digest, invoke, read, write


def reference(w, h, c, sampled):
    """级联一阶对象的采样阶跃差分与独立并联 PID。"""
    s = 1j * w
    pole = c["filterRadS"]
    if not sampled:
        plant = (1 + 0.001 * s)**-2
    else:
        z = cexp(h * s)
        a = h / 0.001
        r = exp(-a)
        plant = ((1 - r*(1+a))*z + r*r - r*(1-a)) / (z-r)**2
        method = c["method"]
        if method["kind"] == "zoh":
            controller = c["kp"] + c["ki"]*h/(z-1) + c["kd"]*pole*(z-1)/(z-exp(-pole*h))
            return plant, controller
        warp = method.get("prewarpRadS")
        k = warp/tan(warp*h/2) if warp else 2/h
        s = k*(z-1)/(z+1)
    controller = c["kp"] + c["ki"]/s + c["kd"]*pole*s/(s+pole)
    return plant, controller


def sweeps(work, cli):
    def tune(name, doc, code=None):
        path = work / (name + ".json")
        write(path, doc)
        result = read(invoke(work, name, cli, "tune", path, expected=2 if code else 0))
        if code:
            check(not result["ok"] and not result.get("responses") and
                  result["diagnostics"][0]["code"] == code, f"{name} 诊断不符")
        else:
            check(result["ok"], f"{name} 的曲线生成失败")
        return result

    case = ROOT / "tests/control/unified"
    graph = read(case / "loop.json")
    model = read(case / "independent/second-order.ddea")
    blocks = {b["id"]: {"type": b["kind"], "id": b["id"], **b["params"]} for b in graph["blocks"]}
    check([blocks[b["id"]] for b in model["components"] if b["type"] != "Scope"] ==
          [b for b in model["components"] if b["type"] != "Scope"], "整定图与时域样板元件不一致")
    def pair(a, b):
        return a["componentId"], a["portId"], b["componentId"], b["portId"]
    check({pair(e["from"], e["to"]) for e in model["controlLinks"] if e["to"]["componentId"] != "scope"} ==
          {(e["from"], e["fromPort"], e["to"], e["toPort"]) for e in graph["edges"]}, "整定图与时域接线不一致")
    result = {}
    q = deepcopy(graph)
    q["blocks"][3]["params"].update(denominator=[0.001, 1], initialState=[0])
    for us in (10, 200):
        q["ts"] = us/1e6
        x = tune(f"first-{us}", q)
        point = x["responses"]["plant"]["continuous"]["points"][2]
        check(abs(point["gainDb"]+3.0103) < 0.01 and abs(point["phaseDeg"]+45) < 0.1, "一阶对象超出 V07")
        result[f"first-{us}"] = point

    errors = [0., 0.]
    for name, method in (("zoh", {"kind": "zoh"}), ("tustin", {"kind": "tustin"}),
                         ("warp", {"kind": "tustin", "prewarpRadS": 1000})):
        q = deepcopy(graph)
        c = q["blocks"][2]["params"]
        c["method"] = q["method"] = method
        h = q["ts"]
        analysis = tune(name, q)
        check(analysis["pathIds"] == ["controller", "error", "plant"], "参考源混入返回比")
        result[name] = dict(version=analysis["parameterVersion"], path=analysis["pathIds"],
                            point=analysis["responses"]["plant"]["continuous"]["points"][2])
        for domain in ["continuous", "discrete"]:
            sampled = domain == "discrete"
            for i, w in enumerate(q["omegaRadS"]):
                plant, ctl = reference(w, h, c, sampled)
                loop = plant*ctl
                for kind, target in [("plant", plant), ("returnRatio", loop), ("closedLoop", loop/(1+loop))]:
                    p = analysis["responses"][kind][domain]["points"][i]
                    if sampled and w >= pi/h:
                        check(not p["valid"] and p["reason"] == "above_nyquist", "超频点误用")
                        continue
                    check(p["valid"] and p["omegaRadS"] == w, "缺失有效频点")
                    err = [abs(20*log10(abs(target))-p["gainDb"]),
                           abs(remainder(degrees(phase(target))-p["phaseDeg"], 360))]
                    check(err[0] < 0.01 and err[1] < 0.1, f"{name} {domain} {kind} {w} 超出 V07，首差 {err}")
                    errors = [max(a, b) for a, b in zip(errors, err)]
    result["maxDb"], result["maxDeg"] = errors
    q = deepcopy(graph)
    q["blocks"].reverse()
    q["edges"].reverse()
    check(tune("reordered", q) == read(work / "zoh.out"), "分支重排改变环路")
    q["phaseS"] = 2e-6
    check(tune("phase", q)["parameterVersion"] != result["zoh"]["version"], "相位变化未刷新版本")
    q["edges"].pop(0)
    tune("missing", q, "tuning.open_loop")
    tune("no-model", {**graph, "loopSelection": {**graph["loopSelection"], "plantId": "missing"}}, "tuning.plant")
    q = deepcopy(graph)
    q["blocks"][1]["kind"] = "Saturation"
    tune("nonlinear", q, "tuning.nonlinear")
    c3 = read(ROOT / "tests/control/c3/buck.json")
    check(tune("pid", c3)["l1_pi"] is None, "不能丢弃微分支路")
    del c3["derivative"], c3["prewarp_rad_s"]
    c3.update(method="zoh", kp=0.02)
    mapped = tune("pi", c3)["l1_pi"]
    check(abs(mapped["kp"] - 0.0199) < 1e-14 and mapped["bias"] == 0.5 and
          abs(mapped["ki"] - 10) < 1e-14, "旧 PI 映射不符")
    result["mapped"] = mapped
    return result


def run(work, target, report):
    from control_model_vectors import run as vectors
    opts = ("--release", "--locked", "--offline", "--target-dir", target)
    invoke(work, "build", "cargo", "build", *opts, "-p", "ddea-cli", "--bin", "ddea",
           "--bin", "ddea_worker", timeout=900)
    cli = target / "release/ddea.exe"
    bins = [cli, cli.with_name("ddea_worker.exe")]
    report["binaries"] = {p.name: digest(p) for p in bins}
    print("核对逐拍状态与记录重放", flush=True)
    (work / "models").mkdir()
    vectors(work / "models", cli, report)
    (work / "tune").mkdir()
    print("核对对象频响、返回比、闭环与版本", flush=True)
    report["results"]["tuning"] = sweeps(work / "tune", cli)
    tests = report["results"]["tests"] = {}
    for package, args, keys in [
        ("control", ("--test", "unified_models", "--test", "loop_analysis", "--test", "c3",
                     "--test", "unified_machine"), ["uc11", "uc12", "uc13", "uc10"]),
        ("project", ("--test", "control_plan"), ["uc11", "uc12", "uc14"]),
        ("record", ("--test", "control"), ["uc11", "uc12", "uc14"]),
        ("compiler", ("--lib", "uc14_buck_output"), ["uc14"]),
        ("app", ("--test", "control_tuning"), ["uc14"]),
        ("desktop", ("--bin", "desktop_host", "control_loop_"), ["uc13", "uc14"])
    ]:
        output = invoke(work, package, "cargo", "test", *opts, "-p", "ddea-" + package, *args, timeout=900)
        passed = re.findall(r"^test (\S+) \.\.\. ok$", output.read_text(encoding="utf-8"), re.M)
        check(all(any(key in name for name in passed) for key in keys), f"{package} 缺少实际通过的用例")
        tests[package] = passed
    ui = ROOT / "ui/packages/workbench"
    invoke(work, "typecheck", "node", "node_modules/typescript/bin/tsc", "--noEmit", cwd=ui)
    invoke(work, "workbench", "node", "node_modules/vitest/vitest.mjs", "run",
           "tests/controlTuning.test.tsx", "tests/tuning_v07.test.ts", "tests/controlRun.test.tsx",
           "tests/circuitAnalysis.test.ts", "tests/workbench_components.test.tsx", cwd=ui)
    check(report["binaries"] == {p.name: digest(p) for p in bins}, "验收期间二进制文件发生变化")
    report["checks"] = {f"UC{n}": "通过" for n in range(11, 15)}

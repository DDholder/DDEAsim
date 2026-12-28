"""U5 用真实工作进程检查计数器、ADC、ISR、保护与独立回放。"""

import math
import os
import re
import shutil
from copy import deepcopy

from control_evidence import ROOT, check, digest, invoke, read, write
from control_joint_acceptance import BASE, simulate, verify_instance, operating_point
from control_independent_acceptance import frames


def trial(cli, dest, key, change=None):
    work = dest / key
    shutil.copytree(BASE / "joint", work)
    entry = work / "m3.ddec"
    model = read(entry)
    exp = model["experiment"]
    driver = exp["coupling"]["drivers"][0]
    if change:
        exp.pop("step")
        exp["endTime"] = 0.0000504
        exp["coupling"]["measurements"][0]["initial"] = 15
        change(model, driver)
        write(entry, model)
    else:
        original = read(work / "m2.ddec")
        original["experiment"]["coupling"]["drivers"][0] = deepcopy(driver)
        check(model == original, "M3 应只修改 M2 驱动")
    result, rows = simulate(cli, work, entry)
    evidence = verify_instance(cli, work, "ctrl_pi", rows)
    events = [e for row in rows for e in row["events"]]
    evidence.update(frames=len(rows), events=len(events), circuitDigest=result["planDigest"])
    grouped = {}
    for e in events:
        grouped.setdefault(e["source"], []).append(e)
    return grouped, evidence, rows


def clock(cli, work):
    log, evidence, rows = trial(cli, work, "m3")
    check(len(rows) == 2001, "M3 记录长度不完整")
    for name, delta in {"pwm.load": 0, "adc.trigger": 0, "adc.latch": 1, "adc.ready": 3,
                        "isr.start": 3, "control.sample": 3, "isr.write": 11}.items():
        expected = list(range(delta, 200000, 100))
        check([e["hardwareTick"] for e in log[name]] == expected, f"M3 {name} 实际时刻不符")
        check([e["tick"] for e in log[name]] == [k * 100000 for k in expected], f"M3 {name} 皮秒换算不符")
    compare = 50
    max_error = 0.
    for i, (load, latch, ready, irq, sample, writeback) in enumerate(zip(
            *(log[key] for key in ("pwm.load", "adc.latch", "adc.ready", "isr.start", "control.sample",
                                   "isr.write")), strict=True)):
        raw = latch["left"]
        scaled = max(0., min(raw, 24.)) * 4095 / 24
        code = math.floor(scaled + .5)
        converted = 24 * code / 4095
        check(ready["code"] == code and ready["sample"] == raw and abs(ready["right"] - converted) < 1e-12,
              f"ADC 第 {i+1} 拍量化不符")
        max_error = max(max_error, abs(converted - raw))
        check(sample["inputs"]["measurement"] == ready["right"] and sample["dtTicks"] == 100
              and sample["sourceTick"] == 100*i and irq["writeTick"] == 100*i+11
              and not irq["missedDeadline"], f"第 {i+1} 拍转换、启动或截止时刻不符")
        check(load["right"] == compare and writeback["right"] == sample["outputs"]["duty"]
              and writeback["enable"] == sample["outputs"]["enable"], f"第 {i+1} 拍影子装载不符")
        compare = math.floor(100 * writeback["right"] + .5)
        check(writeback["shadow"] == compare, f"第 {i+1} 拍比较计数量化不符")
    case = work / "m3"
    full = read(invoke(case, "replay", cli, "replay", case / "run", "--out", case / "replay"))
    check(full["match"] and rows == frames(case / "replay"), "M3 真实闭环重放不同")
    evidence.update(firstCode=log["adc.ready"][0]["code"], maxQuantizationErrorV=max_error,
                    writeTicks=[v["hardwareTick"] for v in log["isr.write"][:4]], replay=True)
    return evidence


def tuned(cli, work):
    # 重走 M2 的整定和实例覆盖，再改变外设。不把样板中的默认比例系数当作整定后系数。
    case = work / "tuned"
    shutil.copytree(BASE / "joint", case)
    m2, template, original, analysis = operating_point(case, cli, False)
    base, before = simulate(cli, case, m2, "sync")
    doc = read(m2)
    m3 = case / "m3.ddec"
    doc["experiment"]["coupling"]["drivers"] = read(m3)["experiment"]["coupling"]["drivers"]
    write(m3, doc)
    changed, after = simulate(cli, case, m3)
    check(digest(template) == original and len(before) == len(after) == 2001, "整定前后模板或记录窗口不一致")
    prior, now = [next(e for row in items for e in row["events"] if e["source"] == "control.sample")
                  for items in (before, after)]
    check(prior["tick"] == 0 and now["tick"] == 300000 and prior["inputs"]["measurement"] == 12
          and abs(now["inputs"]["measurement"] - 24 * 2048 / 4095) < 1e-12,
          "初拍的采样时延或量化来源错误")
    result = verify_instance(cli, case, "ctrl_pi", after)
    return dict(result, overrides=analysis["l1_pi"], before=base["planDigest"], after=changed["planDigest"],
                initialSynchronous=prior["outputs"]["duty"], initialHardware=now["outputs"]["duty"])


def timing(cli, work):
    results = {}
    for delay, target in [(96, 100), (97, 200), (98, 200)]:
        key = "delay-" + str(delay)
        log, info, _ = trial(cli, work, key, lambda _, d: d["isr"].update(writeDelayTicks=delay))
        first = log["isr.write"][0]
        effective = next(e for e in log["pwm.load"] if e["right"] != 50)
        check(first["hardwareTick"] == delay+3 and effective["hardwareTick"] == target
              and first["shadow"] == effective["right"] == 53, f"{key} 装载边界错误")
        results[key] = dict(info, firstWrite=delay+3, firstLoad=target)
    for policy, trace, misses in [("drop", [(3, 0, 100), (303, 300, 300)], 4),
                                  ("coalesce", [(3, 0, 100), (253, 200, 250), (503, 400, 250)], 2)]:
        def busy(model, d):
            d["isr"].update(writeDelayTicks=250, busy=policy)
            model["experiment"]["coupling"]["measurements"][0]["changes"] = [
                {"time": 23e-6, "value": 17}, {"time": 47e-6, "value": 19}]
        log, info, _ = trial(cli, work, policy, busy)
        actual = [(e["hardwareTick"], e["sourceTick"], e["dtTicks"]) for e in log["isr.start"]]
        check(actual == trace and len(log["isr."+policy]) == misses, f"{policy} 忙时调度错误")
        results[policy] = dict(info, starts=actual, missed=misses)
    return results


def monitor(cli, work):
    def fixture(model, driver):
        model["experiment"].update(endTime=20e-6, faults=[{"time": 8e-6, "drive": "duty", "active": True}])
        driver["protection"] = dict(kind="current", component="L1", sign=1, threshold=.25,
                                    direction="rising", release=.05, latched=True)
        for part in model["components"]:
            if part["id"] == "L1":
                part["initialCurrent"] = 0
            if part["id"] == "C1":
                part.clear()
                part.update(id="clamp", type="Voltage", p="out", n="0", value=12)
    log, info, _ = trial(cli, work, "trip", fixture)
    trip, = log["protection.duty"]
    on, off = log["gate.duty"]
    expected = -1e-4/.01 * math.log1p(-.25*.01/12)
    root = next(e for e in log["D1"] if e["kind"] == "root")
    check(abs(expected-trip["eventTime"]) < 1e-10 and on["right"] == 1 and off["right"] == 0
          and off["eventTime"] == trip["eventTime"] < root["eventTime"] < log["fault.duty"][0]["eventTime"],
          "保护截停、门极、续流根或故障时间错误")
    return dict(info, tripSeconds=trip["eventTime"], reference=expected, rootSeconds=root["eventTime"],
                faultSeconds=log["fault.duty"][0]["eventTime"])


def run(work, target, report):
    opts = ("--release", "--locked", "--offline", "--target-dir", target)
    invoke(work, "build", "cargo", "build", *opts, "-p", "ddea-cli", "--bin", "ddea",
           "--bin", "ddea_worker", timeout=900)
    cli = target / "release/ddea.exe"
    bins = [cli, cli.with_name("ddea_worker.exe")]
    report["binaries"] = {p.name: digest(p) for p in bins}
    results = report["results"]
    for name, test in [("m3", clock), ("tuned", tuned), ("timing", timing), ("protection", monitor)]:
        print("核对外设时序与回放", name, flush=True)
        results[name] = test(cli, work)
    tests = results["tests"] = {}
    for package, cases, keys in [
        ("control", ["unified_interrupt", "v03"], ["uc20"]),
        ("kernel", ["feedback_stop", "v02", "transient_bounds", "n2"], ["uc21"]),
        ("compiler", ["hardware", "joint_protection", "dynamics"], ["uc20", "uc21", "uc22", "uc17"]),
        ("record", ["hardware", "joint", "control"], ["uc20", "uc22", "uc18", "uc09"]),
        ("app", ["hardware_record"], ["uc21"])
    ]:
        args = [arg for name in cases for arg in ("--test", name)]
        out = invoke(work, package, "cargo", "test", *opts, "-p", "ddea-"+package, *args,
                     env={**os.environ, "DDEA_U5_RECORD": str(work / "m3/run")}, timeout=900)
        passed = re.findall(r"^test (\S+) \.\.\. ok$", out.read_text(encoding="utf-8"), re.M)
        check(all(any(key in name for name in passed) for key in keys), f"{package} 缺少实际通过的用例")
        tests[package] = passed
    chatter = invoke(work, "chatter", "cargo", "test", *opts, "-p", "ddea-compiler", "--lib",
                     "uc21_same_time_chatter", timeout=900)
    passed = re.findall(r"^test (\S+) \.\.\. ok$", chatter.read_text(encoding="utf-8"), re.M)
    check(len(passed) == 1, "未验证同刻反复切换的迭代上限")
    tests["compiler"].extend(passed)
    ui = ROOT / "ui/packages/workbench"
    invoke(work, "typecheck", "node", "node_modules/typescript/bin/tsc", "--noEmit", cwd=ui)
    invoke(work, "workbench", "node", "node_modules/vitest/vitest.mjs", "run",
           "tests/hardwareControl.test.tsx", "tests/jointControl.test.tsx", cwd=ui)
    check(report["binaries"] == {p.name: digest(p) for p in bins}, "验收期间二进制文件发生变化")
    report["checks"] = {f"UC{n}": "通过" for n in range(20, 23)}

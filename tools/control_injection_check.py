"""独立复算 L1 逐拍时钟、扰动、反馈、稳态、双档复测和分段线性插值的复基波。"""
import cmath
import json
import math

from control_evidence import check, digest, read


def phasor(x):
    # 把每个区间的线性函数与复指数直接相乘并求原函数，独立于求解器的差分公式。
    n = len(x) - 1
    z = -2j * math.pi / n
    i0 = (cmath.exp(z) - 1) / z
    i1 = (cmath.exp(z) - i0) / z
    parts = [cmath.exp(j*z) * (a*i0 + (b-a)*i1) for j, (a, b) in enumerate(zip(x, x[1:]))]
    value = complex(math.fsum(p.real for p in parts), math.fsum(p.imag for p in parts)) * (2/n)
    mean = (math.fsum(x[1:-1]) + (x[0] + x[-1]) / 2) / n
    return mean, value


def audit_row(row, spec, k, delta):
    tick = k * spec["periodPs"]
    check(row["tick"] == tick and abs(row["delta"] - delta) < 1e-12, f"{k} 拍时钟或扰动错误")
    by_source = {}
    for event in row["events"]:
        if event["source"] in ("control.sample", "pwm.load", "isr.write", "controller.out"):
            check(event["source"] not in by_source and event["tick"] == tick, f"{k} 拍出现额外事件")
            by_source[event["source"]] = event
    sampled = by_source["control.sample"]
    check(sampled["path"] == spec["instance"] and sampled["inputs"][spec["feedback"]] == row["feedback"] and
          sampled["outputs"][spec["command"]] == by_source["controller.out"]["right"] == row["command"],
          f"{k} 拍非真实反馈或控制输出")
    raw = row["command"] + row["delta"]
    check(row["raw"] == raw and row["loaded"] == max(0., min(raw, 1.)) == by_source["isr.write"]["right"] ==
          by_source["pwm.load"]["right"] and row["applied"] == (row["loaded"] if row["gate"] else 0.),
          f"{k} 拍实际命令或装载错误")
    check(not row["lostLock"], "无 PLL 的 Buck 不能产生失锁断言")
    return (row["applied"], row["command"]) if spec["quantity"] == "loop_gain" else (
        row["applied"] if spec["quantity"] == "plant" else row["delta"], row["feedback"])


def window(xs, ys, n, spec):
    def stable(a, b):
        eps = spec["settleRtol"] * max(spec["minInput"], abs(a[1]), abs(b[1]))
        return abs(a[0]-b[0]) <= eps and abs(a[1]-b[1]) <= eps
    first = None
    aligned = []
    for k in range((len(xs)-1)//n):
        pair = [phasor(v[k*n:k*n+n+1]) for v in (xs, ys)]
        if first is None or not all(stable(a, b) for a, b in zip(first, pair)):
            first = pair
            aligned.clear()
        else:
            aligned.append(pair)
            size = spec["measureCycles"]
            if len(aligned) == spec["stableCycles"] + size:
                return k+1-size, [sum(p[j][1] for p in aligned[-size:])/size for j in (0, 1)]
    return None


def value(z):
    return complex(z["re"], z["im"])


def trial(rows, item, spec, omega, amp, index):
    hz = omega / math.tau
    n = round(1e12 / (spec["periodPs"] * hz))
    w = spec["warmupTicks"]
    check(item["amplitude"] == amp, "幅度档位不符")
    xs, ys, flags = [], [], set()
    for i in range(item["cycles"] * n + 1):
        row = next(rows)
        check(not row["warmup"] and row["trial"] == index and row["cycle"] == max(i-1, 0)//n
              and row["omegaRadS"] == omega and row["amplitude"] == amp, f"档位 {index} 原始帧归属错误")
        x, y = audit_row(row, spec, w+i, amp*math.sin(math.tau*(i % n)/n))
        xs.append(x)
        ys.append(y)
        if row["limited"]:
            flags.add("Limited")
        if row["modeChanged"]:
            flags.add("ModeChanged")
    check(flags == set(item["reasons"]) & {"Limited", "ModeChanged"}, "无效原因与原始事件不同")
    measured = window(xs, ys, n, spec)
    record = item["window"]
    if measured is None:
        check(record is None and "Unsettled" in item["reasons"] and
              item["cycles"] == spec["maxSettleCycles"] + spec["measureCycles"], "错误发布未稳态响应")
        return None
    start, (x, y) = measured
    check(start == record["start_cycle"] and item["cycles"] == start + record["cycles"]
          and record["cycles"] == spec["measureCycles"], "非首个完整稳定窗口")
    ratio = (-1 if spec["quantity"] == "loop_gain" else 1)*y/x
    check(abs(x-value(record["input"])) < 1e-12 and abs(y-value(record["output"])) < 1e-12 and
          abs(ratio-value(record["response"])) <= 1e-9 * max(1., abs(ratio)), "复基波或测量方向错误")
    return x, ratio


def audit(root):
    m = read(root / "manifest.json")
    spec = m["spec"]
    check(m["recordComplete"] and m["S"] == m["D"] and m["sourceKind"] == "L1_injection" and
          digest(root / "frames.jsonl") == m["framesSha256"] and
          digest(root / "snapshot/input.json") == m["snapshotSha256"] and
          read(root / "snapshot/input.json")["spec"] == spec and m["hardware_status"] == "pending",
          "运行证据、配置或计算来源不一致")
    curve = m["injected"]["original"]
    check(curve["source_id"] == m["runId"] and curve["quantity"] == spec["quantity"], "曲线来源或定义有误")
    result = []
    count = 0
    def stream(src):
        nonlocal count
        for line in src:
            row = json.loads(line)
            count += 1
            check(row["frame"] == count, f"帧号不连续 {count}")
            yield row
    with (root / "frames.jsonl").open("rb") as src:
        rows = stream(src)
        for k in range(spec["warmupTicks"]):
            row = next(rows)
            check(row["warmup"] and len(row["frameDigest"]) == 64, "缺少原始预热证据")
            audit_row(row, spec, k, 0.)
        for i, (hz, point, test) in enumerate(zip(spec["frequenciesHz"], curve["points"], m["trials"], strict=True)):
            omega = math.tau*hz
            check(test["omega_rad_s"] == omega and point["frequency"] == hz, "频率单位不符")
            a, b = [trial(rows, test[name], spec, omega, spec["amplitude"]/(j+1), 2*i+j+1)
                    for j, name in enumerate(("full", "half"))]
            err = None
            if a and b:
                err = max(abs(x-y)/max(abs(x), abs(y)) for x, y in zip((a[0]/2, a[1]), b))
                if not test["reasons"]:
                    check(err <= spec["linearityRtol"] and
                          abs(20*math.log10(abs(a[1])) - point["gain"]) < 1e-7 and
                          abs(math.remainder(math.degrees(cmath.phase(a[1])) - point["phase"], 360.)) < 1e-7,
                          "两档一致性或幅相转换错误")
            if test["reasons"]:
                check(test["response"] is None and point["gain"] is None and point["phase"] is None
                      and point["gap"], "无效频点未被剔除")
            else:
                check(a and b and point["gap"] is None, "缺少原始双幅窗口")
            result.append({**point, "maxRetestError": err,
                           "cycles": [test[k]["cycles"] for k in ("full", "half")], "reasons": test["reasons"]})
        check(next(rows, None) is None and count == m["D"], "测量窗外出现额外触发")
    if curve["quantity"] != "loop_gain" or all(p["gap"] for p in result):
        check(m["injected"]["margins"] is None, "缺少有效返回比仍然发布裕度")
    return dict(runId=m["runId"], frames=count, digest=m["framesSha256"], snapshot=m["snapshotSha256"], points=result)

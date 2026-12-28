"""核对工作台、CLI 运行与完整重放的原始记录，并用独立物理参考逐项检查。"""
from collections import Counter
import json
from pathlib import Path
from math import isclose

from reference import (Comparison, TRIP, TIME_LIMIT, capacitor, twin, protection,
                       rate_events, rate_reference)


def read(path):
    return json.loads(path.read_bytes())


def require(condition, reason):
    if not condition:
        raise ValueError(reason)


def verify_record(directory):
    manifest = read(directory / "manifest.json")
    require(manifest["status"] == "completed" and manifest["recordComplete"]
            and manifest["simulated"] and manifest["executor"] == "worker"
            and manifest["D"] == manifest["S"] == 241, "记录未完成")
    frames = []
    files = {path.name: path.read_bytes() for path in (directory / "waves").iterdir()}
    for i in range(1, 5):
        block = files[f"{i}.json"]
        idx = json.loads(files[f"{i}.index.json"])
        require(idx["block"] == i and idx["waveBytes"] == len(block)
                and idx["first"] == len(frames) + 1, "波形块或索引缺失")
        frames.extend(json.loads(block)["frames"])
        require(idx["last"] == len(frames), "波形索引终点错误")
    require([f["s"] for f in frames] == list(range(1, 242)), "采样序号不完整")
    files["events.jsonl"] = (directory / "events.jsonl").read_bytes()
    return manifest, frames, files


def trip_adc(cycle):
    # 1 个计数后锁存，12 位量程 0 至 24 V。
    v = protection(cycle * 50e-6 + 100e-9)
    return round(v * 4095 / 24) * 24 / 4095


def expected(scene, index):
    t = index * 1e-6
    if scene == "cap":
        x, _, y = capacitor(t)
        i, j = (7 - x) / 17, (x - y) / 29
        return [x, 7, y], {"R_2": i, "R_5": j, "R_6": y / 47, "C_3": i - j,
                            "Voltage_1": -i, "feedback1": j - y / 47}, {}
    if scene == "dual":
        _, _, y = twin(t, 2.7)
        _, _, z = twin(t, -1.4)
        return [2.7, y, -1.4, z], {
            "R_3": 0.027, "R_7": -0.014, "Voltage_2": -0.027, "Voltage_6": 0.014,
            "R_4": y / 86, "R_5": y / 86, "R_8": z / 106, "R_9": z / 106,
            "feedback1": -y / 43, "feedback2": -z / 53}, {}
    if scene == "trip":
        x, src, resistance, leak = protection(t), 9, 31, 0
        duty, gate = 0.72, int(t < TRIP)
        held = 0 if not index else trip_adc((index - 1) // 50)
    else:
        x, _, _ = rate_reference(t)
        # 停止时刻只记录末段终值，不发起下一周期。
        _, held, duty = rate_reference(min(index, 239) * 1e-6)
        gate = int(index < 240 and index % 10 < 10 * duty)
        src, resistance, leak = 11, 13, x / 44
    current = (src - x) / resistance if gate else 0
    currents = {"Switch_5": current, "R_2": current, "C_3": current - leak, "Voltage_1": -current}
    if scene == "rate":
        currents["R_6"] = leak
    return [x, src, src if gate else x], currents, {
        'Y["branch_input1"]': held, 'Y["branch_output1"]': duty, 'G["gate1"]': gate}


def check_values(compare, scene, index, frame):
    t = index * 1e-6
    compare.check("记录时刻", t, frame["time"], t, 1e-14)
    volts, amps, extra = expected(scene, index)
    required = {f'V["node_{n}","0"]': value for n, value in enumerate(volts, 1)}
    required.update({f'I["{key}"]': value for key, value in amps.items()})
    required.update(extra)
    values = frame["values"]
    require(required.keys() == values.keys(), "采样通道不符")
    for key, value in required.items():
        limit = None
        if key.startswith("G"):
            limit = 0
        elif key.startswith("I"):
            limit = 1e-4 + 0.002 * abs(value)
        elif "output1" in key:
            limit = 0.002
        compare.check(key, t, values[key], value, limit)
    if scene in ("cap", "dual"):
        # 连续积分状态没有单列观测量，从实际输入输出还原。
        for n, m, integral in ([(1, 3, capacitor(t)[1])] if scene == "cap" else
                               [(1, 2, twin(t, 2.7)[1]), (3, 4, twin(t, -1.4)[1])]):
            u = values[f'V["node_{m}","0"]'] - 0.23 * values[f'V["node_{n}","0"]']
            compare.check(f"还原积分量{m}", t, u, integral)


def check_events(compare, scene, events):
    if scene not in ("rate", "trip"):
        require(not events, "连续场景出现非预期事件")
        return
    rate = scene == "rate"
    cycles = list(rate_events())[:24] if rate else [(k * 50e-6, None, trip_adc(k), 0.72) for k in range(5)]
    edges = ([(edge, value) for t, _, _, duty in cycles for edge, value in
              [(t, 1), (t + duty * 1e-5, 0)]] if rate else [(0, 1), (TRIP, 0)])
    counts = Counter()
    shifts = {"control.sample": 3, "Constant_1.out": 3, "Gain_2.out": 3, "Sum_3.out": 3,
              "pwm.load": 0, "isr.write": 11, "adc.trigger": 0, "adc.latch": 1, "adc.ready": 3,
              "isr.start": 3, "pwm.compare": 360}
    expected_counts = {key: len(cycles) for key in shifts if not rate or key in (
        "control.sample", "Constant_1.out", "Gain_2.out", "Sum_3.out", "pwm.load", "isr.write")}
    expected_counts["gate.gate1"] = len(edges)
    if rate:
        expected_counts["Gain_2.out"] = 6
    else:
        expected_counts["protection.gate1"] = 1
    require(Counter(e["source"] for e in events) == expected_counts, "事件类别或次数不符")
    for event in events:
        key = event["source"]
        index = counts[key]
        counts[key] += 1
        actual = event["eventTime"]
        if key == "gate.gate1":
            t, state = edges[index]
            compare.check("门极翻转前", t, event["left"], 1 - state, 0)
            compare.check("门极翻转后", t, event["right"], state, 0)
        elif key == "protection.gate1":
            t = TRIP
            compare.check("越阈电压", t, event["value"], 3.2)
            compare.check("闭锁", t, event["right"], 1, 0)
        else:
            slow = rate and key == "Gain_2.out"
            t, _, held, duty = cycles[index * 4 if slow else index]
            t += 0 if rate else shifts[key] * 1e-7
            if key == "control.sample":
                compare.check("采样输入", t, event["inputs"]["input1"], held)
                compare.check("占空比命令", t, event["outputs"]["output1"], duty, 0.002)
            elif key == "Gain_2.out":
                compare.check("增益输入", t, event["inputs"]["in"], held)
                compare.check("增益输出", t, event["right"], -0.04 * held if rate else 0, 0.002)
            elif key in ("Sum_3.out", "isr.write") or (rate and key == "pwm.load"):
                compare.check(key, t, event["right"], duty, 0.002)
            elif key == "Constant_1.out":
                compare.check(key, t, event["right"], 0.68 if rate else 0.72, 0.002)
            elif key in ("pwm.load", "pwm.compare"):
                compare.check(key, t, event["right"], 360, 0)
            elif key == "adc.latch":
                compare.check("锁存电压", t, event["sample"], protection(t))
            elif key == "adc.ready":
                compare.check("量化码", t, event["code"], round(held * 4095 / 24), 0)
            if "clockId" in event:
                require(event["clockId"] == ("task1" if slow else "sample"), "任务时钟不符")
                compare.check("微步", t, event["microstep"], int(rate and not slow), 0)
            if "path" in event:
                require(event["path"] == ["branch"], "事件实例归属不符")
        compare.check("时刻 " + key, t, actual, t, TIME_LIMIT)


def verify(folder, scene):
    log = read(folder / "reopen.json")
    gui = Path(log["outDir"])
    require(log["jobs"][-1]["status"] == "completed" and Path(log["loads"][-1]) == folder / "plant.ddec",
            "桌面重开或作业未完成")
    manifest, frames, files = verify_record(gui)
    for target in ("cli", "replay-full"):
        other, _, blocks = verify_record(folder / target)
        require(files == blocks and other["digest"] == manifest["digest"], "运行或完整重放不一致")
    full = read(folder / "replay-full.json")
    require(full["match"] and full["ok"], "完整重放未通过")
    instance = read(folder / "replay.json")
    if scene in ("rate", "trip"):
        require(instance["match"] and instance["sourceRunId"] == manifest["runId"]
                and instance["comparedEvents"] == (54 if scene == "rate" else 15), "离散开环重放未通过")
    else:
        require(not instance["ok"] and instance["diagnostics"][0]["code"] == "record.invalid"
                and "没有可重放的离散控制拍" in instance["diagnostics"][0]["message"], "连续实例不应产生离散拍")
    instances = read(folder / "validate.json")["plan"]["instances"][1:]
    require([(x["path"], x["source"]) for x in instances] ==
            [(name, "loop.ddea") for name in (["branch", "other"] if scene == "dual" else ["branch"])],
            "模板复用或实例归属不符")
    compare = Comparison()
    for index, frame in enumerate(frames):
        check_values(compare, scene, index, frame)
    events = [json.loads(line) for line in files["events.jsonl"].splitlines()]
    check_events(compare, scene, events)
    return {"桌面记录": manifest["runId"], "模型摘要": manifest["digest"], "波形与事件逐字节一致": True,
            "完整重放": full["match"], "开环重放（不向 L1 反馈）": instance.get("comparedEvents", "无离散拍，按预期拒绝"),
            "帧数": len(frames), "事件数": len(events), "各项检查": compare.items,
            "通过": all(not row["超限"] for row in compare.items.values())}


def verify_bad(folder):
    evidence = read(folder / "circuit.json")
    reason = evidence["saves"][-1]["error"]
    require(all(s in reason for s in ("control.input", "/ports/0/portId", "cap_pi", "branch", "input1", "缺少驱动"))
            and not evidence["jobs"] and not evidence["records"] and not (folder / "plant.ddec").exists(),
            "未精确定位并拒绝错误工程")
    return {"拒绝原因": reason, "通过": True}


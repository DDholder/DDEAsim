"""UC25 的离线数值复核。只读原始帧、旧 G2 报告和本次求解摘要。"""

import math


CLOCK = 10_000_000_000  # 一个 PFM 计数为 100 ps
SIDES = ("high", "low")
FIELDS = ("gain", "phase_deg", "vds_v", "current_a", "available_nc", "required_nc",
          "clamp_ns", "margin_ns")
LIMITS = {
    "step": (2e-5, .001, .002, 1e-4, .01, .01, .005, .005),
    "reference": (3e-5, .002, .01, 1e-4, .05, .05, .02, .02),
    "settled": (1e-7, 1e-5, 1e-4, 1e-5, .001, .001, .001, .001),
}


def _require(ok, label):
    if not ok:
        raise AssertionError(f"LLC 复核失败，{label}")


def _same(actual, expected, label):
    """递归核对所列字段。计数及状态按精确类型比对，浮点只容许末位差异。"""
    if isinstance(expected, dict):
        for k, v in expected.items():
            _same(actual[k], v, f"{label}.{k}")
    elif isinstance(expected, list):
        _require(len(actual) == len(expected), f"{label} 数量错误")
        for i, item in enumerate(expected):
            _same(actual[i], item, f"{label}[{i}]")
    elif type(expected) is float:
        _require(type(actual) in (int, float) and math.isfinite(actual)
                 and math.isclose(actual, expected, rel_tol=2e-14, abs_tol=1e-18),
                 f"{label} 为 {actual}，应为 {expected}")
    else:
        _require(type(actual) is type(expected) and actual == expected,
                 f"{label} 为 {actual}，应为 {expected}")


def _period(hz):
    hz = min(max(hz, 80_000.), 130_000.)
    period = 2 * math.floor(.5 * CLOCK / hz + .5)
    if CLOCK / period > 130_000:
        return period + 2
    if CLOCK / period < 80_000:
        return period - 2
    return period


def _qoss(v):
    # 合成卡的两段电荷曲线，单位为 V 和 nC。
    return 2 * v if v <= 20 else 40 + .5 * (v - 20)


def _probe(p, dead_ns, label):
    for key in FIELDS[2:]:
        _require(type(p[key]) in (int, float) and math.isfinite(p[key]), f"{label}.{key} 非数值")
    v, current, clamp = p["vds_v"], p["current_a"], p["clamp_ns"]
    excess = p["available_nc"] - p["required_nc"]
    _require(0 <= v <= 100 and 0 <= clamp <= dead_ns + 1e-8, f"{label} 电压或钳位时长越界")
    _require(abs(p["margin_ns"] - (clamp - 5.)) < 1e-11, f"{label} 时间裕量错误")
    if current <= 0 or v > .5 or excess < -2:
        verdict = "Failed"
    elif current <= .01 or excess <= 2 or clamp <= 10:
        verdict = "Critical"
    else:
        verdict = "Established"
    _same(p["verdict"], verdict, label)


def _cycle(m, dead, high, low, label):
    _require(math.isfinite(m["gain"]) and m["gain"] > 0 and -180 <= m["phase_deg"] <= 180,
             f"{label} 基波比值非法")
    for side, tick, rail in (("high", high, 100.), ("low", low, 0.)):
        p = m[side]
        _same(p, {"tick": tick, "side": "left"}, f"{label}.{side}")
        _probe(p, dead / 10, f"{label}.{side}")
        # 由 0.25 nF 杂散电容反推死区开始时刻的开关节点，再分别积分两管电荷。
        swing = p["q_stray_nc"] / .25
        _require(0 <= swing <= 100 + 1e-10, f"{label}.{side} 杂散电荷越界")
        start = 100 - swing if rail else swing
        qh = abs(_qoss(100 - start) - _qoss(100 - rail))
        ql = abs(_qoss(start) - _qoss(rail))
        required = qh + ql + p["q_stray_nc"]
        for key, value in (("q_high_nc", qh), ("q_low_nc", ql), ("required_nc", required)):
            _require(abs(p[key] - value) < 1e-10, f"{label}.{side}.{key} 与 Qoss 不符")


def _schedule(rows, hz, dead, feedback):
    initial = 120_000. if hz == 100_000 else 100_000.
    previous = shadow = _period(initial)
    start = version = writes = 0
    gain, k = 1., 5000. if feedback else 0.
    last_write = None
    old_command = old_correction = 0.
    for i, row in enumerate(rows):
        label = f"第 {i + 1} 周期"
        period = shadow
        version += int(period != previous)
        half = start + period // 2
        high, low = start + dead, half + dead
        _require(0 < dead < period // 2, f"{label} 死区无效")
        target = initial if i < 4 else hz
        correction = k * gain - k
        command = target + correction
        write = command if i == 4 or (feedback and i >= 5) else None
        if write is not None:
            shadow = _period(write)
        # 同拍先装载旧影子，再写下一周期。两次关断也必须保留。
        edges = [{"tick": t, "gate": gate, "version": version, "dead_time_start": off}
                 for t, gate, off in ((start, "off", None), (high, "high", start),
                                      (half, "off", None), (low, "low", half))]
        common = {"clockId": "pfm", "tick": start * 100, "sequence": i, "microstep": 0,
                  "eventTime": start / CLOCK, "state": {}}
        events = [
            dict(common, source="command.out", inputs={"in1": target, "in2": correction},
                 left=old_command, right=command),
            dict(common, source="correction.out", inputs={"in": gain},
                 left=old_correction, right=correction),
        ]
        _same(row, {"s": i + 1, "load_tick": start, "period_ticks": period, "dt_ticks": previous,
                    "time_s": start / CLOCK, "time": (start + period) / CLOCK,
                    "cycle_end_tick": start + period, "actual_hz": CLOCK / period,
                    "version": version, "active_write_tick": last_write, "shadow_hz": CLOCK / shadow,
                    "high_tick": high, "low_tick": low, "high_off_tick": half, "edges": edges,
                    "write_hz": write, "control_events": events, "feedback_gain": gain}, label)
        _cycle(row["measurement"], dead, high, low, label)
        if write is not None:
            writes += 1
            last_write = start
        start += period
        previous, gain = period, row["measurement"]["gain"]
        old_command, old_correction = command, correction
    _same(rows[0]["measurement"]["high"], {"vds_v": 100., "current_a": 0.,
          "required_nc": 185., "available_nc": 0.}, "首次上管开通左值")
    if feedback:
        _require(any(row["period_ticks"] != _period(hz) for row in rows[5:]),
                 "反馈未改变实际门极周期")
    return writes, version + 1


def _errors(rows, s):
    for kind, limits in LIMITS.items():
        _same(s[kind + "_limits"], dict(zip(FIELDS, limits)), f"{kind} 容差")
    for result in ("coarse", "fine", "reference"):
        for side in SIDES:
            _probe(s[result][side], s["dead_time_ns"], f"{result}.{side}")
    for key, left, right, kind in (
        ("step_error", s["coarse"], s["fine"], "step"),
        ("reference_error", s["fine"], s["reference"], "reference"),
        ("coarse_reference_error", s["coarse"], s["reference"], "reference"),
        ("fine_drift", s["fine"], rows[-2]["measurement"], "settled"),
        # 逐拍原始帧只记录细步。粗步的前一周期由旧点报告及稳定性界限约束。
        ("coarse_drift", s["coarse"], None, "settled"),
    ):
        for side in SIDES:
            _require(s[key][side]["verdict_match"] is True, f"{key}.{side} 判定不同")
            if right is not None:
                a, b = left[side], right[side]
                _require(a["verdict"] == b["verdict"] and (a["clamp_ns"] > 0) == (b["clamp_ns"] > 0),
                         f"{key}.{side} 判定或钳位不同")
            for field, limit in zip(FIELDS, LIMITS[kind]):
                def read(result):
                    return (result if field in FIELDS[:2] else result[side])[field]
                error = read(s[key])
                _require(0 <= error <= limit, f"{key}.{side}.{field} 超限")
                if right is not None:
                    _same(error, abs(read(left) - read(right)), f"{key}.{side}.{field}")


def _legacy(rows, s, original):
    _same(original, {"schema": "ddea.llc/1", "passed": True, "synthetic": True}, "G2")
    fields = ("requested_hz", "load_ohm", "dead_time_ns")
    matches = [p for p in original["points"] if all(s[k] == p[k] for k in fields)]
    _require(len(matches) == 1, "未唯一匹配 G2 工况")
    _same(s, matches[0], "G2 末周期")
    if any(s[k] != original["waveform_case"][k] for k in fields):
        return
    _require(len(original["loads"]) == 65, "G2 装载表长度错误")
    _same(rows, original["loads"], "G2 装载及换流值")
    # 从原始功率级的未抽稀接受点中独立提取开通左值和实际钳位时长。
    probes = {r[f"{side}_tick"]: (side, r["measurement"][side]) for r in rows[2:9] for side in SIDES}
    previous = dwell = 0.
    for point in original["waveform"]:
        t = point["time_s"]
        off = point["high_left"] == point["low_left"] == 0
        dwell = dwell + (t - previous) * 1e9 if off and point["clamp"] else 0.
        previous = t
        if off and (point["high"] or point["low"]):
            tick = round(t * CLOCK)
            side, p = probes.pop(tick)
            sign = 1 if side == "high" else -1
            _require(point[side] == 1 and abs(t * CLOCK - tick) < 1e-8, f"G2 第 {tick} 拍门极错误")
            _same(p, {"vds_v": point[f"vds_{side}_v"], "current_a": -sign * point["ir_a"]},
                  f"G2 第 {tick} 拍开通左值")
            _require(abs((dwell if point["clamp"] == sign else 0.) - p["clamp_ns"]) < 1e-8,
                     f"G2 第 {tick} 拍实际钳位不符")
    _require(not probes, "G2 左值窗口存在缺失")


def audit(rows, summary, original=None) -> dict:
    """逐拍核对 UC25 记录，返回末周期指标及装载计数。"""
    _require(len(rows) == 65, "应记录 65 个周期")
    cfg = summary["config"]
    hz, dead, feedback = float(cfg["requested_hz"]), cfg["dead_ticks"], cfg.get("feedback", False)
    _require(type(dead) is int and type(feedback) is bool and 80_000 <= hz <= 130_000
             and 5 <= cfg["load_ohm"] <= 20, "工况越界")
    _same(summary, {"algorithm": "llc-unified/1", "synthetic": True, "tick_s": 1e-10,
                    "cycles": 65, "control_calls": 65, "feedback": feedback, "requested_hz": hz,
                    "load_ohm": float(cfg["load_ohm"]), "dead_time_ns": dead / 10,
                    "legacy_match": True, "settled": True, "passed": True,
                    "actual_hz": rows[-1]["actual_hz"], "period_ticks": rows[-1]["period_ticks"],
                    "coarse_step_ns": 50., "fine_step_ns": 25., "reference_step_ns": .5,
                    "coarse_dead_subdivisions": 10, "fine_dead_subdivisions": 20}, "求解摘要")
    if "fixed_table_match" in summary:
        _same(summary["fixed_table_match"], None if feedback else True, "固定频率表")
    steps = summary["accepted_steps"]
    _require(steps["fine"] > steps["coarse"] > 0, "细步与粗步接受步数错误")
    writes, versions = _schedule(rows, hz, dead, feedback)
    fine = summary["fine"]
    _same(rows[-1]["measurement"], fine, "末周期细步")
    _errors(rows, summary)
    if not feedback:
        _require(original is not None, "固定频率表需要原始 G2 对照")
        _legacy(rows, summary, original)
    return {"gain": fine["gain"], "phase": fine["phase_deg"], "phase_deg": fine["phase_deg"],
            "high": fine["high"]["verdict"], "low": fine["low"]["verdict"],
            "high_clamp": fine["high"]["clamp_ns"] > 0, "low_clamp": fine["low"]["clamp_ns"] > 0,
            "actual_hz": summary["actual_hz"], "writes": writes, "versions": versions}

"""UC11、UC12 独立解析参考。通过正式 CLI 运行、破坏临时工程并从冻结记录重放。"""

from math import exp, expm1, isfinite, pi, tan
from pathlib import Path

from control_evidence import check, read
from control_independent_acceptance import FIXTURES, Suite, events, graph, link


TAU = 0.001
TOL = 1e-11


class Trace:
    """逐字段检查正式事件和记录帧，报告每个量的最大绝对误差。"""

    def __init__(self, suite, name, doc, samples, initial):
        self.name = name
        self.period_ps = round(doc["clocks"][0]["period"] * 1e12)
        self.previous = initial
        scopes = {c["id"] for c in doc["components"] if c["type"] == "Scope"}
        self.recorded = {
            f"{wire['from']['componentId']}.{wire['from']['portId']}"
            for wire in doc["controlLinks"] if wire["to"].get("componentId") in scopes
        } if scopes else set(initial)
        self.errors = {}
        self.rows = suite.run(name, doc)
        self.result = suite.cases[name]
        trace = events(self.rows)
        check(len(self.rows) == samples + 1 and len(trace) == samples * len(initial),
              f"{name} 帧数或事件数不符")
        check(not self.rows[-1]["events"] and self.rows[-1]["values"] == self.rows[-2]["values"],
              f"{name} 终点应只记录最后的保持值")

    def compare(self, actual, expected, n, key):
        label = f"{self.name} 第 {n} 拍 {key}"
        if isinstance(expected, dict):
            check(actual.keys() == expected.keys(), f"{label} 字段不符")
            for field, value in expected.items():
                self.compare(actual[field], value, n, f"{key}.{field}")
        elif isinstance(expected, list):
            check(len(actual) == len(expected), f"{label} 状态维数不符")
            for i, value in enumerate(expected):
                self.compare(actual[i], value, n, f"{key}[{i}]")
        elif isinstance(expected, bool):
            check(actual is expected, f"{label} 实测 {actual}，期望 {expected}")
        else:
            check(type(actual) in (int, float) and isfinite(actual), f"{label} 不是有限数值")
            error = abs(actual - expected)
            check(error < TOL, f"{label} 实测 {actual}，期望 {expected}，误差 {error}")
            self.errors[key] = max(self.errors.get(key, 0), error)

    def sample(self, n, expected):
        frame = self.rows[n]
        tick = n * self.period_ps
        check(frame["s"] == n + 1 and frame["time"] == tick / 1e12,
              f"{self.name} 第 {n} 拍记录时间不符")
        check([e["source"] for e in frame["events"]] == sorted(expected),
              f"{self.name} 第 {n} 拍事件源或顺序错误")
        for event in frame["events"]:
            key = event["source"]
            check(event["tick"] == tick and event["eventTime"] == tick / 1e12
                  and event["sequence"] == n and event["clockId"] == "sample"
                  and event["microstep"] == 0, f"{self.name} 第 {n} 拍 {key} 事件身份错误")
            right, inputs, state = expected[key]
            for field, value in (("left", self.previous[key]), ("right", right),
                                 ("inputs", inputs), ("state", state)):
                self.compare(event[field], value, n, f"{key}.{field}")
            self.previous[key] = right
        self.compare(frame["values"], {key: self.previous[key] for key in self.recorded}, n, "values")

    def finish(self, **details):
        self.result.update(maxAbsError=max(self.errors.values()), maxByField=self.errors, **details)


def first_order(suite, period_us):
    period = period_us / 1e6
    doc = graph([{"id": "one", "type": "Constant", "value": 1},
                 {"id": "plant", "type": "TransferFn", "numerator": [1], "denominator": [TAU, 1],
                  "initialState": [0], "method": {"kind": "zoh"}}],
                [link("one", "plant")], end=100 * period, record=period)
    doc["clocks"][0]["period"] = period
    trace = Trace(suite, f"first-{period_us}us", doc, 100, {"one.out": 0., "plant.out": 0.})
    for n in range(100):
        y = -expm1(-n * period / TAU)
        x_next = -TAU * expm1(-(n + 1) * period / TAU)
        trace.sample(n, {"one.out": (1., {}, {}), "plant.out": (y, {"in": 1.}, {"x": [x_next]})})
    pole = 1 - events(trace.rows, "plant.out")[1]["right"]
    reference = exp(-period / TAU)
    check(abs(pole - reference) < 1e-12, f"{trace.name} 极点误差超限")
    trace.finish(periodUs=period_us, pole=pole, poleReference=reference, poleAbsError=abs(pole - reference))


def feedback(suite, name, method, stress):
    doc = read(FIXTURES / "second-order.ddea")
    parts = {c["id"]: c for c in doc["components"]}
    pid, ref = parts["controller"], parts["ref"]
    pid["method"] = method
    period = doc["clocks"][0]["period"]
    check(parts["plant"]["method"]["kind"] == "zoh" and pid["realization"] == "c3"
          and period == doc["experiment"]["samplePeriod"] == 1e-5, "二阶样板的离散实现有变")
    initial = {"ref.out": 0., "error.out": 0., "controller.out": pid["bias"], "plant.out": 0.}
    if stress:
        # 保留原样板另跑。临时副本降低上限，阶跃后应解除冻结，再施加一拍复位。
        pid["max"] = 0.62
        doc["components"].append({"id": "reset", "clockId": "sample", "type": "PulseGenerator",
                                  "period": 0.002, "phaseDelay": 0.0015, "amplitude": 1, "pulseWidth": 0.5})
        doc["controlLinks"].append(link("reset", "controller", "reset"))
        initial["reset.out"] = 0.
        name += "-freeze-reset"
    trace = Trace(suite, name, doc, 200, initial)
    h = 0.
    if method["kind"] == "tustin":
        warp = method.get("prewarpRadS")
        h = tan(warp * period / 2) / warp if warp else period / 2
    omega = pid["filterRadS"]
    # 双线性变换下 z 为离散低通坐标，D 中含当前半步积分，冻结时要扣回。
    beta = 2 * omega * h / (1 + omega * h) if h else -expm1(-omega * period)
    increment = pid["ki"] * (2 * h if h else period)
    derivative_gain = pid["kd"] * omega / (1 + omega * h)
    r = period / TAU
    decay = exp(-r)
    v = y = integral = z = 0.
    frozen_at, resets = [], []
    for n in range(200):
        command = ref["initialValue"] if n < round(ref["stepTime"] / period) else ref["finalValue"]
        error = command - y
        reset = stress and n == 150
        if reset:
            integral = z = derivative = 0.
            frozen = False
            trial = raw = pid["bias"]
            resets.append(n)
        else:
            derivative = derivative_gain * (error - z)
            delta = increment * error
            half = pid["ki"] * h * error
            trial = pid["bias"] + pid["kp"] * error + integral + derivative + half
            frozen = (trial > pid["max"] and delta > 0) or (trial < pid["min"] and delta < 0)
            raw = trial - half if frozen else trial
            if frozen:
                frozen_at.append(n)
            else:
                integral += delta
            z += beta * (error - z)
        duty = min(max(raw, pid["min"]), pid["max"])
        # 独立级联解析解。v 与 y 分别是一、二级低通输出，伴随坐标为 [τ(v−y), τ²y]。
        v_next = duty + decay * (v - duty)
        y_next = duty + decay * (y - duty + r * (v - duty))
        state = {"error": error, "integral": integral, "filter": z, "derivative": derivative,
                 "trial": trial, "unclamped": raw, "frozen": frozen, "enabled": True, "reset": reset}
        inputs = {"in": error}
        expected = {"ref.out": (command, {}, {}),
                    "error.out": (error, {"in1": command, "in2": y}, {}),
                    "controller.out": (duty, inputs, state),
                    "plant.out": (y, {"in": duty}, {"x": [TAU * (v_next - y_next), TAU**2 * y_next]})}
        if stress:
            inputs["reset"] = float(reset)
            expected["reset.out"] = (float(reset), {}, {})
        trace.sample(n, expected)
        v, y = v_next, y_next
    if stress:
        check(frozen_at and frozen_at[0] == 0 and frozen_at[-1] < 150, f"{name} 未覆盖冻结后释放")
    trace.finish(controllerMethod=method, frozenSamples=len(frozen_at),
                 firstUnfrozenAfterLimit=frozen_at[-1] + 1 if frozen_at else None, resetSamples=resets)


def run(work: Path, cli: Path, report: dict):
    models = report["results"]["models"] = {}
    suite = Suite(work, cli, {"results": models})
    for period_us in (10, 200):
        first_order(suite, period_us)
    for name, method in [("zoh", {"kind": "zoh"}), ("tustin", {"kind": "tustin"}),
                         ("prewarp", {"kind": "tustin", "prewarpRadS": 50000})]:
        for stress in (False, True):
            feedback(suite, f"second-{name}", method, stress)
    doc = read(FIXTURES / "second-order.ddea")
    pid = next(c for c in doc["components"] if c["id"] == "controller")
    nyquist = pi / doc["clocks"][0]["period"]
    for name, omega in [("zero", 0), ("nyquist", nyquist), ("above", 2 * nyquist)]:
        pid["method"] = {"kind": "tustin", "prewarpRadS": omega}
        suite.reject(f"prewarp-{name}", doc, "control.prewarp")
    cases = list(suite.cases.values())
    check(len({c["planDigest"] for c in cases}) == len(cases), "不同模型参数未使控制计划失效")
    models.update(maxAbsError=max(c["maxAbsError"] for c in cases),
                  frames=sum(c["frames"] for c in cases), events=sum(c["events"] for c in cases))
    print(f"对象验收通过，{len(cases)} 组运行与重放，{len(suite.failed)} 组拒绝，"
          f"{models['frames']} 帧，{models['events']} 个事件，最大绝对误差 {models['maxAbsError']:.3g}。")

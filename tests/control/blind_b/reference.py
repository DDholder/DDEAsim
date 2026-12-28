"""只依赖物理参数的手算参考和逐点判据，时间单位为 s。"""
from math import exp, expm1, isfinite, log, sqrt

END = 240e-6
TIME_LIMIT = 100e-9
TRIP = -31e-6 * log(1 - 3.2 / 9)


def capacitor(t):
    """消去积分状态得到二阶常系数方程，解析解同时给出节点、积分量和 PI 端电压。"""
    a = (1 / 17 + 0.77 / 29) / 3e-6
    b = 730 / (29 * 3e-6)
    d = sqrt(a * a + 4 * b)
    p = 2 * b / (d + a)
    q = -(a + d) / 2
    scale = 7 / (17 * 3e-6) / d
    x = scale * (exp(p * t) - exp(q * t))
    u = scale * 730 * (expm1(p * t) / p - expm1(q * t) / q)
    return x, u, 0.23 * x + u


def twin(t, source):
    """两路恒压独立积分，积分初值均为零。"""
    i = 730 * t * source
    return source, i, 0.23 * source + i


def protection(t):
    """开关断开后，电容无泄放路径。"""
    return -9 * expm1(-min(t, TRIP) / 31e-6)


def charging(v, duration, conducting):
    """戴维南等效给出的单段精确递推。"""
    admittance = 1 / 44 + (1 / 13 if conducting else 0)
    target = (11 / 13 if conducting else 0) / admittance
    return v + (v - target) * expm1(-duration * admittance / 2e-6)


def rate_events():
    """按载波周期推进，电压采样始终取上一段终值。"""
    v = 0
    for tick in range(25):
        if tick % 4 == 0:
            held = v
        duty = 0.68 - 0.04 * held
        yield tick * 1e-5, v, held, duty
        peak = charging(v, duty * 1e-5, True)
        v = charging(peak, (1 - duty) * 1e-5, False)


def rate_reference(t):
    t0, x, held, duty = max(row for row in rate_events() if row[0] <= t + 1e-15)
    dt = max(0, t - t0)
    high = min(dt, duty * 1e-5)
    peak = charging(x, high, True)
    return charging(peak, dt - high, False), held, duty


class Comparison:
    """保留每个信号的最大绝对误差、超限次数和首差。"""

    def __init__(self):
        self.items = {}

    def check(self, name, t, observed, expected, limit=None):
        if not all(isfinite(v) for v in (t, observed, expected)):
            raise ValueError("采样点非有限数")
        if limit is None:
            limit = 0.001 + 0.002 * abs(expected)
        err = abs(observed - expected)
        row = self.items.setdefault(name, {"点数": 0, "超限": 0, "最大绝对误差": 0.0, "首差": None})
        row["点数"] += 1
        row["最大绝对误差"] = max(row["最大绝对误差"], err)
        if err > limit:
            row["超限"] += 1
            row["首差"] = row["首差"] or {"时刻": t, "实测": observed, "参考": expected, "容差": limit}


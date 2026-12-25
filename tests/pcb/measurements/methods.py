"""实测量与运行结果逐项对齐。只允许在相应采样区间内插值。"""
import cmath
import math
from bisect import bisect_left
from collections import defaultdict

from archive import METRICS, Missing, number, require


def series(xs, name, max_gap=None):
    require(len(xs) >= 2 and all(x < y for x, y in zip(xs, xs[1:])), f"{name} 采样不足、重时或乱序")
    if max_gap:
        require(all(y - x <= max_gap * (1 + 1e-10) for x, y in zip(xs, xs[1:])),
                f"{name} 存在超长采样间隔")


def near(x, y):
    return math.isclose(x, y, abs_tol=1e-15, rel_tol=1e-10)


def at(xs, ys, x):
    i = bisect_left(xs, x)
    if i < len(xs) and near(x, xs[i]):
        return ys[i]
    if i and near(x, xs[i - 1]):
        return ys[i - 1]
    require(0 < i < len(xs), "数据未覆盖比较区间，禁止外插")
    q = (x - xs[i - 1]) / (xs[i] - xs[i - 1])
    return ys[i - 1] + q * (ys[i] - ys[i - 1])


def vals(row, name):
    return [number(x, name) for x in row]


def grouped(rows, start=1):
    groups = defaultdict(list)
    for row in rows:
        groups[row[0] if start == 1 else tuple(row[:start])].append(row[start:])
    return groups


def dc(a, plan, tables, out):
    cfg = plan["试验设置"]
    refs = plan["归档条件"]["注流"]
    rows = grouped(tables["四线.csv"])
    require(len(refs) == len(a["结果"]["paths"]) == len({p["路径"] for p in refs}), "直流路径不唯一或归档不完整")
    require(set(rows) <= {p["路径"] for p in refs}, "包含未登记的直流路径")
    if plan["同板登记"]["V17核签"] != "通过":
        out.missing("V17 尚未核签通过，该直流路径仅供软件复算")
    for p, result in zip(refs, a["结果"]["paths"]):
        name = p["路径"]
        if not rows[name]:
            out.missing(f"{name} 缺四线实测")
            continue
        for source, sink, *data in rows[name]:
            require((source, sink) == (p["流入"], p["流出"]), f"{name} 取样端口或注流方向不一致")
            temp, ip, im, vp, vm, zero = vals(data, name)
            require(abs(temp - plan["归档条件"]["板温_℃"]) <= cfg["板温容差_K"], f"{name} 板温不一致")
            ref = p["电流_A"]
            require(ip > 0 > im and max(abs(ip - ref), abs(-im - ref)) <= cfg["电流容差_A"],
                    f"{name} 缺正反向激励或电流偏差过大")
            resistance = (vp - vm) / (ip - im)
            drop = result["levels"][-1]["solution"]["voltageDropV"]
            out.emit("压降_V", name, drop, resistance * ref, ref)
            out.emit("零点残差_V", name, zero, vm - im * resistance, ref)


def probe(r, point):
    """返回面单元序号或封装读数，边界、孔洞及部分裁切单元不做近邻猜测。"""
    level = r["levels"][-1]
    if point.startswith("坐标/"):
        loc = point.split("/")
        require(len(loc) == 4 and loc[1] in r["layers"], f"{point} 层或坐标格式错误")
        layer = r["layers"].index(loc[1])
        pos = vals(loc[2:], point)
        pitch = level["cellSizeM"]
        hits = [i for i, c in enumerate(r["cells"])
                if c["layer"] == layer and near(c["areaM2"], math.prod(pitch))
                and all(abs(u - v) < h * (0.5 - 1e-10)
                        for u, v, h in zip(pos, c["centerM"], pitch))]
        require(len(hits) == 1, f"{point} 不在唯一、未裁切的板内单元中")
        return hits[0], r["cells"][hits[0]]["temperatureC"]
    ref, _, field = point.rpartition(".")
    require(field in ("case", "board", "junction"), f"{point} 测温位置无效")
    dev = [d for d in level["devices"] if d["reference"] == ref]
    require(len(dev) == 1, f"{point} 器件未定位")
    return None, number(dev[0].get(field + "C"), point)


def power(pin, pout, label):
    require(pin >= 0 and pout >= 0, f"{label} 功率方向或单位错误")
    return {"输入功率_W": pin, "输出功率_W": pout, "功差_W": pin - pout}


def thermal(a, plan, tables, out):
    cycle = a["档案"]["用例"] == "V50"
    rows = grouped(tables["热循环.csv" if cycle else "稳态.csv"])
    require(set(rows) <= set(plan["测点"]), "存在未冻结的测点")
    if not any(p.endswith(".junction") for p in plan["测点"]):
        out.notes.append("无独立结温读数，结温待验证，板温或壳温通过不含结温。")
    for point in plan["测点"]:
        try:
            require(rows[point], f"{point} 缺测")
            index, value = probe(a["结果"], point)
            if cycle:
                thermal_cycle(a, plan, rows[point], out, point, index)
            else:
                for row in rows[point]:
                    env, temp, pin, pout = vals(row, point)
                    require(abs(env - a["设置"]["ambientC"]) <= plan["试验设置"]["环境容差_K"],
                            f"{point} 环境温度不匹配")
                    out.emit("测点温度_℃", point, value, temp, extra=power(pin, pout, point))
        except Missing as err:
            out.missing(f"{point} {err}")


def thermal_trace(a, point, idx):
    profile = a["设置"]["transient"]
    tr = a["结果"]["transient"]
    require(tr and tr["finished"], "热循环未完整运行")
    if idx is None:
        ts = [h["timeS"] for h in tr["history"]]
        temperatures = [number(h["deviceC"].get(point), point) for h in tr["history"]]
        if ts and ts[0] > 0:
            require(not profile.get("initialFieldC"), "非均匀初温缺测点首帧")
            init = profile["initialC"]
            for dev in a["设置"]["devices"]:
                if point == dev["reference"] + ".case" and dev.get("fixedCaseC") is not None:
                    init = dev["fixedCaseC"]
            ts.insert(0, 0.0)
            temperatures.insert(0, init)
    else:
        ts = [f["timeS"] for f in tr["frames"]]
        temperatures = [f["temperatureC"][idx] for f in tr["frames"]]
    series(ts, "温度仿真")
    return ts, temperatures


def tau(xs, ys, cfg):
    """用半窗等时三点的增量比测单指数时间常数，全部样点验证残差。"""
    require(len(xs) >= 5, "时间常数辨识至少需五个样点")
    require(abs(ys[-1] - ys[0]) >= cfg["最小可辨温升_K"], "温度变化低于可辨幅度")
    dt = (xs[-1] - xs[0]) / 2
    mid = at(xs, ys, xs[0] + dt)
    require(mid != ys[0], "半窗温升不可辨")
    ratio = (ys[-1] - mid) / (mid - ys[0])
    require(0 < ratio < 1, "温度曲线不能辨识单指数时间常数")
    t = -dt / math.log(ratio)
    span = (mid - ys[0]) / (1 - ratio)
    errors = [abs(ys[0] - span * math.expm1(-(x - xs[0]) / t) - y) for x, y in zip(xs, ys)]
    require(max(errors) <= cfg["拟合容差_K"], "单指数拟合残差超限")
    return t


def thermal_cycle(a, plan, rows, out, point, index):
    cfg = plan["试验设置"]
    profile = a["设置"]["transient"]
    windows = profile["windows"]
    sim_t, sim_v = thermal_trace(a, point, index)
    xs, ys, samples = [], [], []
    for row in rows:
        raw, env, temp, current, pin, pout = vals(row, point)
        t = raw + cfg["时钟校正_s"]
        matches = [w for w in windows if w["startS"] <= t <= w["endS"]
                   or near(t, w["startS"]) or near(t, w["endS"])]
        require(any(abs(current - w["loadA"]) <= cfg["电流容差_A"]
                    and abs(env - (w["ambientC"] if w.get("ambientC") is not None else a["设置"]["ambientC"]))
                    <= cfg["环境容差_K"] for w in matches), "负载边沿、环境或时钟不匹配")
        xs.append(t)
        ys.append(temp)
        samples.append(power(pin, pout, point) | {"负载_A": current})
    series(xs, point, cfg["最大间隔_s"])
    for w in windows:
        require(all(any(near(t, edge) for t in xs) for edge in (w["startS"], w["endS"])),
                "未同步采集负载边沿或未覆盖全时段")
    for t, y, diag in zip(xs, ys, samples):
        out.emit("测点温度_℃", point, at(sim_t, sim_v, t), y, t, diag)
    out.emit("峰温_℃", point, max(sim_v), max(ys))
    out.emit("到峰时间_s", point, sim_t[sim_v.index(max(sim_v))], xs[ys.index(max(ys))])
    changes = set()
    for w in windows:
        lo, hi = w["startS"], w["endS"]
        times = [t for t in xs if lo < t < hi and not near(t, lo) and not near(t, hi)]
        times = [lo] + times + [hi]
        readings = [at(xs, ys, t) for t in times]
        predicted = [at(sim_t, sim_v, t) for t in times]
        dy, ds = readings[-1] - readings[0], predicted[-1] - predicted[0]
        out.emit("温升_K", point, ds, dy, hi)
        try:
            require(ds * dy > 0, "升降温方向不一致或温度恒定")
            direction = "升温" if ds > 0 else "降温"
            st = [lo] + [t for t in sim_t if lo < t < hi] + [hi]
            out.emit(direction + "时间常数_s", point, tau(st, [at(sim_t, sim_v, t) for t in st], cfg),
                     tau(times, readings, cfg), hi)
            changes.add(direction)
        except Missing as err:
            out.missing(f"{point} {lo:g} 至 {hi:g} s {err}")
    require(len(changes) == 2, "未同时辨识升温和降温时间常数")


def energy(ts, vs, amps, window):
    lo, hi = window
    require(ts[0] <= lo < hi <= ts[-1], "积分窗未完全覆盖")
    joules = 0.0
    for i, (left, right) in enumerate(zip(ts, ts[1:])):
        a, b = max(left, lo), min(right, hi)
        if a >= b:
            continue

        def val(ys, x):
            return ys[i] + (x - left) / (right - left) * (ys[i + 1] - ys[i])

        v0, v1, i0, i1 = val(vs, a), val(vs, b), val(amps, a), val(amps, b)
        joules += (b - a) * ((2 * v0 + v1) * i0 + (2 * v1 + v0) * i1) / 6
    return joules


def ringing(ts, vs, window, peak, bus):
    threshold = bus + (max(peak - bus, 0) * 0.05 + bus * 0.001)
    peaks = []
    for i in range(1, len(ts) - 1):
        if not window[0] <= ts[i] <= window[1]:
            continue
        left, v, right = vs[i - 1:i + 2]
        if v < threshold or v < left or v <= right:
            continue
        dt = ts[i] - ts[i - 1]
        shift = 0
        if abs((ts[i + 1] - ts[i]) / dt - 1) < 1e-6:
            shift = 0.5 * dt * (left - right) / (left - 2 * v + right)
        peaks.append(ts[i] + shift)
        if len(peaks) == 4:
            break
    if len(peaks) < 2:
        return None
    periods = [b - a for a, b in zip(peaks, peaks[1:])]
    avg = sum(periods) / len(periods)
    return None if any(abs(p / avg - 1) > 0.2 for p in periods) else 1 / avg


def dpt(a, plan, tables, out):
    pulse = a["设置"]["pulse"]
    result = a["结果"]
    extracted = [c for c in result["cases"] if c["variant"] == "extracted"]
    require(len(extracted) == 1 and extracted[0]["converged"], "版图提取组未收敛")
    metrics = extracted[0]["metrics"]
    cfg = plan["试验设置"]
    delays = [cfg[k + "延迟_s"] for k in ("Vds", "Vgs", "Ids")]
    rows = tables["双脉冲.csv"]
    keys = ("vdsPeakV", "vgsDisturbanceV", "ringingHz", "eonJ", "eoffJ")
    labels = METRICS["V40"].split()
    if not rows and pulse.get("measurement"):
        shot = pulse["measurement"]
        require(shot["boardSha256"] == a["档案"]["板摘要"]
                and shot["boardSerial"] == plan["同板登记"]["板号"] and shot["setup"].strip()
                and shot["bandwidthHz"] == cfg["带宽_Hz"] and delays == shot["deskewS"]
                and all(shot[k] == pulse[k] for k in ("temperatureC", "busV", "loadH", "gateReference")),
                "归档双脉冲的实物或工况不符")
        for key, label in zip(keys, labels):
            limit, u = out.budget(label)
            require(near(number(shot["limits"].get(key), label), limit)
                    and near(number(shot["uncertainty"].get(key), label), u),
                    f"归档的 {label} 误差预算不一致")
        raw_t, raw_d, raw_g, raw_i = shot["timeS"], shot["vdsV"], shot["vgsV"], shot.get("idsA")
        out.notes.append("使用测量归档中的同步双脉冲，须单独保留采样前已批准该预算的证据。")
    else:
        require(len(rows) >= 8, "双脉冲缺同步电压时序")
        raw_t, raw_d, raw_g, current = zip(*rows)
        raw_i = vals(current, "Ids") if all(str(v).strip() for v in current) else None
        raw_t, raw_d, raw_g = vals(raw_t, "时刻"), vals(raw_d, "Vds"), vals(raw_g, "Vgs")
    band = result["requiredBandwidthHz"]
    require(cfg["带宽_Hz"] >= band > 0, "测量带宽不足")
    require(8 <= len(raw_t) <= 2_000_000 and len(raw_t) == len(raw_g) == len(raw_d)
            and (raw_i is None or len(raw_t) == len(raw_i)), "双脉冲点数无效")
    series(raw_t, "双脉冲", 0.2 / band)
    ts = [t for t in raw_t if all(raw_t[0] <= t + delay <= raw_t[-1] for delay in delays)]
    require(len(ts) >= 2, "延迟补偿后无同步区间")
    vs, gs = [[at(raw_t, y, t + delay) for t in ts] for y, delay in zip((raw_d, raw_g), delays)]
    off, on = result["turnOffWindowS"], result["turnOnWindowS"]
    require(ts[0] <= min(off[0], on[0]) and ts[-1] >= max(off[1], on[1]), "时间轴未覆盖开关窗口")
    fall = pulse["delayS"] + pulse["firstS"] + pulse["fallS"]
    peak = max((y for t, y in zip(ts, vs) if off[0] <= t <= off[1]), default=None)
    disturb = max((abs(y) for t, y in zip(ts, gs) if fall <= t <= off[1]), default=None)
    require(peak is not None and disturb is not None, "关断窗采样不足")
    measured = [peak, disturb, ringing(ts, vs, off, peak, pulse["busV"])]
    if raw_i is not None:
        current = [at(raw_t, raw_i, t + delays[2]) for t in ts]
        measured.extend(energy(ts, vs, current, w) for w in (on, off))
    else:
        measured.extend([None, None])
        out.missing("未提供完整同步 Ids，开关能量待验证")
    for key, label, val in zip(keys, labels, measured):
        out.emit(label, "版图提取组", metrics[key], val)


def impedance(a, plan, tables, out):
    r, cfg = a["结果"], plan["试验设置"]
    ports = [p["name"] for p in r["network"]["ports"]]
    groups = grouped(tables["阻抗.csv"], 2)
    ps = r["response"]["points"]
    fs = [p["frequencyHz"] for p in ps]
    series(fs, "阻抗仿真")
    logs = list(map(math.log, fs))
    if (ports[0], ports[0]) not in groups:
        out.missing("缺主负载端复数自阻抗")
    for (response, source), rows in groups.items():
        require(response in ports and source in ports, "阻抗端口不在冻结的参考面上")
        i, j = ports.index(response), ports.index(source)
        ref = [complex(*p["zOhm"][i][j]) for p in ps]
        name = response + " ← " + source
        freqs, impedances = [], []
        for row in rows:
            f, re, im = vals(row, name)
            require(f > 0, "扫频频率必须为正")
            freqs.append(f)
            impedances.append(complex(re, im))
        series(freqs, name)
        require(near(freqs[0], fs[0]) and near(freqs[-1], fs[-1]), "实测扫频与归档频带不一致")
        require(all(y / x <= cfg["最大频率比"] * (1 + 1e-10) for x, y in zip(freqs, freqs[1:])),
                "扫频缺样或过疏")
        floor = cfg["底噪_Ω"]
        for f, z in zip(freqs, impedances):
            zref = at(logs, ref, math.log(f))
            if min(abs(z), abs(zref)) <= floor:
                out.missing(f"{name} 存在低于阻抗底噪的读数")
                continue
            out.emit("复阻抗_Ω", name, str(zref), str(z), f, err=abs(zref - z))
            out.emit("阻抗幅值_Ω", name, abs(zref), abs(z), f)
            ph, ang = math.degrees(cmath.phase(zref)), math.degrees(cmath.phase(z))
            out.emit("阻抗相位_°", name, ph, ang, f, err=abs(math.remainder(ph - ang, 360)))
        if i or j:
            continue
        mags = list(map(abs, impedances))
        measured = []
        for k in range(1, len(freqs) - 1):
            left, y, right = mags[k - 1:k + 2]
            if y > floor and (left < y > right or left > y < right):
                measured.append((freqs[k], y, left > y))
        expected = r["response"]["extrema"]
        if len(measured) != len(expected):
            out.missing("主端口峰谷数目不一致或低于底噪，无法逐一对应")
            continue
        if not expected:
            out.notes.append("主端口在比较频带内均无可辨识的内部极值。")
        for e, (f, mag, low) in zip(expected, measured):
            require(e["min"] == low, "主端口峰谷次序不一致")
            point = name + (" 谷" if low else " 峰")
            out.emit("峰谷频率_Hz", point, e["frequencyHz"], f, f)
            out.emit("阻抗幅值_Ω", point, e["magnitudeOhm"], mag, f)


def step(a, plan, tables, out):
    r, cfg = a["结果"], plan["试验设置"]
    model = r["response"]["step"]
    network = r["network"]
    require(model and model["settled"] and model["recoveryS"] is not None, "归档阶跃未恢复")
    times, currents, drops = [], [], []
    for row in tables["阶跃.csv"]:
        t, current, value = vals(row, "阶跃")
        times.append(t + cfg["时钟校正_s"])
        currents.append(current)
        drops.append(network["biasV"] - value)
    series(times, "阶跃", cfg["最大间隔_s"])
    xs = model["timeS"]
    require(near(xs[0], times[0]) and near(xs[-1], times[-1]), "实测与仿真阶跃时段不一致")
    for t, i, v in zip(times, currents, drops):
        require(abs(i - at(xs, model["loadA"], t)) <= cfg["电流容差_A"], "阶跃电流曲线或时钟不匹配")
        out.emit("阶跃跌落_V", "负载", at(xs, model["dropV"], t), v, t, {"增量电流_A": i})
    out.emit("最大跌落_V", "负载", model["peakV"], max(0, max(drops)))
    band = network["step"]["recoveryBandV"]
    k = max((j + 1 for j, v in enumerate(drops) if abs(v - model["finalV"]) > band), default=0)
    if k >= len(times) - len(times) // 20 or times[k] > times[-1] * 0.95:
        out.missing("实测恢复后的稳定时段不足")
    else:
        out.emit("恢复时间_s", "负载", model["recoveryS"], times[k])


def pdn(a, plan, tables, out):
    for method in (impedance, step):
        try:
            method(a, plan, tables, out)
        except Missing as err:
            out.missing(str(err))


def emi(a, plan, tables, out):
    cfg, rx = plan["试验设置"], a["设置"]["receiver"]
    grouped_rows = grouped(tables["传导.csv"])
    require(set(grouped_rows) <= {"plus", "minus"}, "只接收正负两线独立读数，请将模式测量另附原始文件")
    out.notes.append("仅判定正负两线，未从幅值合成共模、差模。各模式待独立核验。")
    for i, channel in enumerate(("plus", "minus")):
        try:
            rows = grouped_rows[channel]
            predicted = [p for p in a["结果"]["readings"] if p["channel"] == channel]
            require(len(rows) == len(predicted) > 0, "缺少对应通道或频率栅格不完整")
            usable = [p for p in predicted if p["dbuv"] is not None and not p["belowFloor"]]
            require(usable, "仿真带内峰值低于底噪")
            peak = max(usable, key=lambda p: p["dbuv"])
            measured = []
            for row, p in zip(rows, predicted):
                f, raw, correction, corrected = vals(row, channel)
                require(near(f, p["frequencyHz"]), "接收机频点未对齐")
                require(near(correction, 0 if rx["preCorrected"] else rx["correctionDb"][i])
                        and abs(raw + correction - corrected) <= 1e-6, "修正系数不一致或重复校正")
                measured.append((f, corrected))
            freq, value = max(measured, key=lambda point: point[1])
            floor = max(rx["noiseFloorDbuv"], cfg["仪器底噪_dBµV"])
            require(min(peak["dbuv"], value) > floor, "带内峰值不高于底噪")
            out.emit("带内峰值_dBµV", channel, peak["dbuv"], value, freq)
            out.emit("峰值频率_Hz", channel, peak["frequencyHz"], freq, freq)
        except Missing as err:
            out.missing(f"{channel} {err}")


METHODS = {"V18": dc, "V28": thermal, "V40": dpt, "V50": thermal, "V62-电源": pdn, "V62-传导": emi}

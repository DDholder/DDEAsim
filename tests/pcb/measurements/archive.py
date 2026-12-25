"""只读校验 PCB 运行归档，建立与该次运行绑定的同板试验方案。"""
import csv
import hashlib
import json
import math
import re
import uuid
from pathlib import Path

PENDING = "待验证"
PASS = "通过"
FAIL = "失败"
CASES = {"dc": "V18", "thermal": "V28", "transient": "V50", "feedback": "V50",
         "dpt": "V40", "pdn": "V62-电源", "emi": "V62-传导"}

# CSV 单位固定在表头，禁止自动猜测量纲。
HEADERS = {
    "V18": {"四线.csv": "路径,流入,流出,板温_℃,正向电流_A,反向电流_A,正向电压_V,反向电压_V,零点_V"},
    "V28": {"稳态.csv": "测点,环境_℃,温度_℃,输入功率_W,输出功率_W"},
    "V50": {"热循环.csv": "测点,时刻_s,环境_℃,温度_℃,负载_A,输入功率_W,输出功率_W"},
    "V40": {"双脉冲.csv": "时刻_s,Vds_V,Vgs_V,Ids_A"},
    "V62-电源": {"阻抗.csv": "响应端,注入端,频率_Hz,实部_Ω,虚部_Ω",
                "阶跃.csv": "时刻_s,增量电流_A,输出电压_V"},
    "V62-传导": {"传导.csv": "通道,频率_Hz,原始读数_dBµV,修正_dB,校正读数_dBµV"},
}
METRICS = {
    "V18": "压降_V 零点残差_V",
    "V28": "测点温度_℃",
    "V50": "测点温度_℃ 峰温_℃ 到峰时间_s 温升_K 升温时间常数_s 降温时间常数_s",
    "V40": "Vds峰值_V Vgs扰动_V 振铃频率_Hz Eon_J Eoff_J",
    "V62-电源": "复阻抗_Ω 阻抗幅值_Ω 阻抗相位_° 峰谷频率_Hz 阶跃跌落_V 最大跌落_V 恢复时间_s",
    "V62-传导": "带内峰值_dBµV 峰值频率_Hz",
}
REQUIRED = {
    "V18": "V17核签 成品孔径与铜厚 四线取样面 并联路径",
    "V28": "风速与姿态 稳定判据 发射率与热电偶 热源分配与散热边界",
    "V50": "风速与姿态 传感器响应与时钟同步 热源分配与散热边界",
    "V40": "探头参考与极性 驱动和器件 夹具与负载",
    "V62-电源": "去嵌与校准 夹具残余阻抗及底噪 端接与控制状态 负载探头",
    "V62-传导": "线缆与接地布置 接收机校准 电源与负载 检波设置",
}
BUDGETS = {
    "V18": ["电流容差_A", "板温容差_K"],
    "V28": ["环境容差_K"],
    "V50": ["环境容差_K", "电流容差_A", "最大间隔_s", "时钟校正_s", "最小可辨温升_K", "拟合容差_K"],
    "V40": ["带宽_Hz", "Vds延迟_s", "Vgs延迟_s", "Ids延迟_s"],
    "V62-电源": ["最大频率比", "底噪_Ω", "最大间隔_s", "时钟校正_s", "电流容差_A"],
    "V62-传导": ["仪器底噪_dBµV"],
}
COMPONENTS = ("允许偏差", "仪器误差", "重复性误差", "数值误差")


class Invalid(ValueError):
    """格式错误、归档损坏或协议错误。"""


class Missing(ValueError):
    """不能支持测量结论。"""


def require(ok, message):
    if not ok:
        raise Missing(message)


def number(x, field):
    try:
        y = float(x)
    except (TypeError, ValueError, OverflowError):
        raise Missing(f"{field} 缺少有效读数") from None
    require(not isinstance(x, bool) and math.isfinite(y), f"{field} 必须是有限数")
    return y


def file_hash(path):
    if not path.is_file() or path.is_symlink():
        raise Invalid(f"{path.name} 文件缺失或为链接")
    h = hashlib.sha256()
    with path.open("rb") as f:
        for data in iter(lambda: f.read(1024 * 1024), b""):
            h.update(data)
    return h.hexdigest()


def load_json(path):
    def unique(pairs):
        data = {}
        for k, v in pairs:
            if k in data:
                raise Invalid(f"{path.name} 含重复字段")
            data[k] = v
        return data

    def finite(s):
        v = float(s)
        if not math.isfinite(v):
            raise Invalid(f"{path.name} 含非有限数值")
        return v

    if path.is_symlink() or path.stat().st_size > 512 * 1024 * 1024:
        raise Invalid(f"{path.name} 为链接或文件过大")
    try:
        data = json.loads(path.read_text(encoding="utf-8-sig"), object_pairs_hook=unique,
                          parse_constant=finite, parse_float=finite)
    except (json.JSONDecodeError, RecursionError, UnicodeError):
        raise Invalid(f"{path.name} 无法按 UTF-8 JSON 读取") from None
    if not isinstance(data, dict):
        raise Invalid(f"{path.name} 的根须为对象")
    return data


def write_json(path, data):
    with path.open("x", encoding="utf-8", newline="\n") as f:
        json.dump(data, f, ensure_ascii=False, indent=2, allow_nan=False)
        f.write("\n")


def port(pin):
    return f"{pin['reference']}.{pin['pin']} / {pin['layer']}"


def archive(folder):
    folder = Path(folder)
    file = folder / "manifest.json"
    package_hash = file_hash(file)
    stamp = folder / "manifest.sha256"
    if stamp.is_symlink() or stamp.stat().st_size != 64 or stamp.read_text(encoding="ascii") != package_hash:
        raise Invalid("运行清单摘要不一致")
    m = load_json(file)
    dc = m["format"] == "ddea.pcb.dc/1"
    if not (dc or m["format"] == "ddea.pcb.experiment/1") or m["status"] != "completed":
        raise Invalid("运行格式不支持或未完成")
    needed = {"board.bin", "study.json", "report.md"}
    if dc:
        needed |= {"checks.json", "ports.csv", "vias.csv", "losses.csv", "mesh.json"}
    else:
        needed |= {"experiment.json", "result.json"}
    if not needed.issubset(m["files"]):
        raise Invalid("清单缺少原板、设置、结果或对应明细")
    for name, sha in m["files"].items():
        if not re.fullmatch(r"[a-z][a-z0-9_.-]*\.(?:csv|json|bin|md|cir|s[0-9]+p)", name):
            raise Invalid("运行清单中的分块名称非法")
        if file_hash(folder / name) != sha:
            raise Invalid(f"运行分块 {name} 摘要不一致")
    record = m if dc else m["record"]
    extra = {
        "thermal": {"temperatures.csv"}, "transient": {"temperatures.csv", "history.csv"},
        "feedback": {"temperatures.csv", "history.csv"}, "emi": {"receiver.csv"},
        "pdn": {"impedance.csv", "step.csv"}, "dpt": {"ideal.csv", "manual.csv", "extracted.csv"},
    }
    if not dc and not extra.get(record["kind"], set()).issubset(m["files"]):
        raise Invalid("清单缺少对应分析的测量明细")
    study = load_json(folder / "study.json")
    board = record["boardSha256"]
    if (record["format"] != m["format"] or board != study["boardSha256"]
            or m["files"]["board.bin"] != board or study["boardPath"] != "board.bin" or study.get("schematicPath")
            or not re.fullmatch("[0-9a-f]{64}", record["inputDigest"])):
        raise Invalid("板文件、工况和运行信息不匹配")
    try:
        uuid.UUID(record["runId"])
    except (ValueError, AttributeError):
        raise Invalid("运行编号无效") from None
    if dc:
        r = load_json(folder / "checks.json")
        kind, settings = "dc", {}
        if (r["runId"] != record["runId"] or r["inputDigest"] != record["inputDigest"]
                or r["study"]["boardSha256"] != board or r["study"]["paths"] != study["paths"]):
            raise Invalid("直流检查结果与冻结工况不一致")
        for i, path in enumerate(r["paths"]):
            for j in range(len(path["levels"])):
                for key in ("mesh", "fields"):
                    if f"p{i}-l{j}-{key}.json" not in m["files"]:
                        raise Invalid("缺少直流网格或场量")
        converged = r["converged"] and all(len(p["levels"]) == 3 for p in r["paths"])
    else:
        r = load_json(folder / "result.json")
        exp = load_json(folder / "experiment.json")
        settings = exp["settings"]
        kind = exp["kind"]
        if kind == "thermal" and settings.get("transient") is not None:
            kind = "feedback" if settings["transient"]["feedback"] else "transient"
        if kind == "output":
            kind = "pdn"
        target = board
        if kind == "dpt":
            ext = settings["extraction"]
            if ext.get("c103OffsetM") is not None:
                target = ext["parameters"]["boardSha256"]
                if (not re.fullmatch("[0-9a-f]{64}", target) or target == board
                        or r["extraction"]["boardSha256"] != target):
                    raise Invalid("双脉冲派生板摘要不一致")
        if kind != record["kind"] or r.get("boardSha256", board) != target:
            raise Invalid("分析类别或结果板号与源板不一致")
        converged = record["converged"] is True and r.get("converged", True) is True
        if kind in ("thermal", "transient", "feedback"):
            sizes = [level["cellSizeM"] for level in r.get("levels", [])]
            converged = converged and len(sizes) >= 3 and all(
                right[0] < left[0] and right[1] < left[1] for left, right in zip(sizes, sizes[1:]))
        parent = record.get("parent")
        if parent and (kind not in ("thermal", "transient", "feedback")
                       or parent["inputDigest"] != record["studyDigest"]
                       or not re.fullmatch("[0-9a-f]{64}", parent["manifestHash"])):
            raise Invalid("冻结铜损上游与热分析源板条件不一致")
    if kind not in CASES:
        raise Invalid("该归档暂不支持同板实测判定")
    info = {"用例": CASES[kind], "分析": kind, "运行ID": record["runId"], "模型摘要": record["inputDigest"],
            "板摘要": board, "清单摘要": package_hash}
    if kind == "dpt" and target != board:
        info.update({"原板摘要": board, "板摘要": target, "C103位移_m": settings["extraction"]["c103OffsetM"]})
    if record.get("parent"):
        info["冻结铜损来源"] = record["parent"]
    notes = [x["message"] for x in record.get("diagnostics", []) if "message" in x]
    return {"档案": info, "工况": study, "设置": settings, "结果": r, "收敛": converged, "运行诊断": notes}


def nominal(a):
    case = a["档案"]["用例"]
    s, config, r = a["工况"], a["设置"], a["结果"]
    if case == "V18":
        return {"板温_℃": s["temperatureC"], "材料": s["material"],
                "注流": [{"路径": p["name"], "流入": port(p["inlet"]), "流出": port(p["outlet"]),
                         "电流_A": p["currentA"]} for p in s["paths"]]}
    if case in ("V28", "V50"):
        fields = ("ambientC", "topHWpm2k", "bottomHWpm2k", "sideHWpm2k", "contacts")
        c = {k: config[k] for k in fields}
        if case == "V50":
            tr = config["transient"]
            c.update({"初温_℃": tr["initialC"], "负载": tr["windows"], "温度反馈": tr["feedback"]})
            if tr.get("phaseDrive"):
                c["驱动"] = tr["phaseDrive"]
        else:
            c["器件功率_W"] = {d["reference"]: d["powerW"] for d in config["devices"]}
        return c
    if case == "V40":
        pulse = config["pulse"]
        return {"测量板摘要": a["档案"]["板摘要"]} | {
            k: pulse[k] for k in ("temperatureC", "busV", "gateV", "gateReference", "loadH",
                                       "loadOhm", "shuntOhm", "delayS", "firstS", "secondS", "gapS",
                                       "riseS", "fallS", "beforeS", "afterS")}
    if case == "V62-电源":
        n = r["network"]
        c = {k: n.get(k) for k in ("biasV", "temperatureC", "rail", "referencePlane", "loopState", "ports", "step")}
        c["C106在位"] = config.get("includeC106")
        return c
    return {k: config[k] for k in ("fixture", "receiver", "filter", "sampleHz")} | {
        "激励": {k: v for k, v in config["excitation"].items() if not isinstance(v, list) or len(v) < 32}}


def initial_points(a):
    if a["档案"]["用例"] not in ("V28", "V50"):
        return []
    dev = a["结果"]["levels"][-1]["devices"]
    return [f"{d['reference']}.{field}" for d in dev for field in ("board", "case")
            if d.get(field + "C") is not None]


def reference_plane(a):
    case = a["档案"]["用例"]
    if case == "V62-电源":
        return a["结果"]["network"].get("referencePlane")
    if case == "V62-传导":
        return a["设置"]["fixture"].get("calibrationPlane")
    return None


def template(a, workspace):
    case = a["档案"]["用例"]
    labels = "板号 PCB修订 工艺批次 贴装版本 返修记录 器件与固件 控制参数 工况ID 参考面 仪表编号 环境与激励 预算批准记录".split()
    labels += REQUIRED[case].split()
    plan = {"版本": 1, "档案": a["档案"], "同板登记": dict.fromkeys(labels, ""),
            "归档条件": nominal(a), "测点": initial_points(a),
            "试验设置": dict.fromkeys(BUDGETS[case]), "测点误差预算": {},
            "误差预算": {k: dict.fromkeys(COMPONENTS) for k in METRICS[case].split()}}
    if reference_plane(a):
        plan["同板登记"]["参考面"] = reference_plane(a)
    workspace.mkdir(parents=True, exist_ok=False)
    write_json(workspace / "方案.json", plan)
    actual = {"来源": "", "板号": "", "PCB修订": "", "工况ID": "", "实际条件": {},
              "参考面": "", "同板与工况核签": "", "加密与模型有效域核签": "", "采集时间": "",
              "附件": {"原始仪器记录": "", "连接照片": "", "同板与标定依据": ""}}
    write_json(workspace / "现场.json", actual)
    for name, header in HEADERS[case].items():
        with (workspace / name).open("x", encoding="utf-8-sig", newline="") as f:
            csv.writer(f).writerow(header.split(","))
    return plan


def validate_plan(a, plan):
    case = a["档案"]["用例"]
    require(plan["版本"] == 1 and plan["档案"] == a["档案"] and plan["归档条件"] == nominal(a),
            "方案绑定的运行、原板或工况已变化")
    for label in ("板号 PCB修订 工艺批次 贴装版本 返修记录 器件与固件 控制参数 工况ID 参考面 仪表编号 环境与激励 预算批准记录 "
                  + REQUIRED[case]).split():
        value = plan["同板登记"].get(label)
        require(isinstance(value, str) and value.strip(), f"缺少同板登记 {label}")
    if reference_plane(a):
        require(plan["同板登记"]["参考面"] == reference_plane(a), "参考面须与归档接收机或端口一致")
    valid = METRICS[case].split()

    def check(metric, budget):
        require(metric in valid and set(budget) == set(COMPONENTS), f"{metric} 预算缺项或名称无效")
        for key in COMPONENTS:
            raw = budget[key]
            require(isinstance(raw, (int, float)), f"{metric} 的{key} 应填写数值")
            v = number(raw, f"{metric} 的{key}")
            require(v > 0 if key == "允许偏差" else v >= 0, f"{metric} 误差预算无效")

    require(set(plan["误差预算"]) == set(valid), "比较量与冻结清单不符")
    for metric, budget in plan["误差预算"].items():
        check(metric, budget)
    points = {"V18": [p["name"] for p in a["工况"].get("paths", [])],
              "V62-传导": ["plus", "minus"], "V28": plan["测点"], "V50": plan["测点"]}
    for point, overrides in plan.get("测点误差预算", {}).items():
        require(point in points.get(case, []) and overrides, f"{point} 不支持单独覆盖预算或测点未登记")
        for metric, budget in overrides.items():
            check(metric, budget)
    for k in BUDGETS[case]:
        require(isinstance(plan["试验设置"].get(k), (int, float)), f"{k} 应填写数值")
        x = number(plan["试验设置"].get(k), k)
        if k == "最大频率比":
            require(x > 1, f"{k} 必须大于 1")
        elif "延迟" not in k and k not in ("时钟校正_s", "仪器底噪_dBµV"):
            require(x > 0, f"{k} 必须为正")
    if case in ("V28", "V50"):
        pts = plan["测点"]
        require(pts and all(isinstance(p, str) and p.strip() for p in pts) and len(set(pts)) == len(pts),
                "测点不能为空或重复")
        require(any(p.endswith(".board") or p.startswith("坐标/") for p in pts), "应预先指定板面测点")
        if any(d["caseC"] is not None for d in a["结果"]["levels"][-1]["devices"]):
            require(any(p.endswith(".case") for p in pts), "应预先指定壳温测点")


def read_rows(workspace, case, name):
    path = workspace / name
    require(path.is_file() and not path.is_symlink(), f"缺少 {name}")
    with path.open("r", encoding="utf-8-sig", newline="") as f:
        reader = csv.reader(f, strict=True)
        if next(reader, []) != HEADERS[case][name].split(","):
            raise Invalid(f"{name} 表头或单位不正确")
        rows = []
        for line, row in enumerate(reader, 2):
            if not row:
                continue
            if len(row) != len(HEADERS[case][name].split(",")):
                raise Invalid(f"{name} 第 {line} 行列数不符")
            if len(rows) >= 2_000_000:
                raise Invalid(f"{name} 超过采样预算")
            rows.append(row)
    return rows


def freeze(a, workspace):
    path = workspace / "方案.json"
    plan = load_json(path)
    validate_plan(a, plan)
    for name in HEADERS[a["档案"]["用例"]]:
        require(not read_rows(workspace, a["档案"]["用例"], name), "冻结前不应填入实测读数")
    digest = file_hash(path)
    with (workspace / "冻结.sha256").open("x", encoding="ascii") as f:
        f.write(digest + "\n")
    return digest

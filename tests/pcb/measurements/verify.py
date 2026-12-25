"""同板实测登记与预先批准误差预算的离线复算入口。"""
import csv
import json
import math
import sys
from datetime import datetime
from pathlib import Path

from archive import (
    COMPONENTS, FAIL, HEADERS, PASS, PENDING, Invalid, Missing, archive, file_hash,
    freeze, load_json, number, read_rows, require, template, validate_plan, write_json,
)
from methods import METHODS

HELP = """PCB 同板实测验收工具
  python -B -X utf8 tests/pcb/measurements/verify.py template 归档目录 新建测量目录
  python -B -X utf8 tests/pcb/measurements/verify.py freeze   归档目录 测量目录
  python -B -X utf8 tests/pcb/measurements/verify.py compare  归档目录 测量目录 [--out 新建报告目录]
退出码 0 为操作完成或同板通过，1 为实测失败，2 为待验证，3 为文件或参数错误。
"""
EVIDENCE = ("原始仪器记录", "连接照片", "同板与标定依据")
FIELDNAMES = ["用例", "运行ID", "板摘要", "模型摘要", "板号", "PCB修订", "工况ID", "参考面", "来源",
              "测点", "比较量", "横轴单位", "横轴", "仿真或基准", "测量", "误差单位", "绝对误差", "相对误差", *COMPONENTS,
              "总不确定度", "数值判定", "输入功率_W", "输出功率_W", "功差_W", "负载_A", "增量电流_A", "原始附件"]


def grade(error, limit, uncertainty):
    if error + uncertainty <= limit:
        return PASS
    if error - uncertainty > limit:
        return FAIL
    return PENDING


class Review:
    def __init__(self, a):
        self.info = a["档案"]
        self.plan = {}
        self.source = "未登记"
        self.details = []
        self.notes = a.get("运行诊断", [])[:]
        self.attachments = ""
        self.reasons = []
        self.gates = []
        self.files = {}

    def missing(self, reason):
        if reason not in self.reasons:
            self.reasons.append(reason)

    def components(self, label, point):
        point_limits = self.plan.get("测点误差预算", {}).get(point, {})
        return point_limits.get(label, self.plan["误差预算"][label])

    def budget(self, label, point=None):
        b = self.components(label, point)
        return b["允许偏差"], sum(b[k] for k in COMPONENTS[1:])

    def emit(self, metric, point, calc, measured, axis=None, extra=None, err=None):
        case = self.info["用例"]
        label = {"V18": "A", "V50": "s", "V62-电源": "Hz" if metric.startswith(("阻抗", "复阻抗", "峰谷"))
                 else "s", "V62-传导": "Hz"}.get(case)
        verdict = PENDING
        relative = None
        unit = metric.rsplit("_", 1)[-1]
        limit, uncertainty = self.budget(metric, point)
        require(math.isfinite(uncertainty), f"{metric} 总不确定度溢出")
        if calc is None or measured is None:
            self.missing(f"{point} {metric} 缺少可辨识数据")
        else:
            if err is None:
                err = abs(number(calc, metric) - number(measured, metric))
            err = number(err, metric)
            verdict = grade(err, limit, uncertainty)
            if unit not in ("℃", "K", "°", "dBµV"):
                ref = abs(complex(measured)) if metric == "复阻抗_Ω" else abs(measured)
                if ref > 0:
                    relative = number(err / ref, f"{metric} 相对误差")
        self.details.append({
            "测点": point, "比较量": metric, "横轴单位": label if axis is not None else None,
            "横轴": axis, "仿真或基准": calc, "测量": measured, "绝对误差": err,
            "误差单位": {"℃": "K", "dBµV": "dB"}.get(unit, unit), "相对误差": relative,
            **self.components(metric, point), "总不确定度": uncertainty,
            "数值判定": verdict, **(extra or {}),
        })

    def header(self):
        identity = self.plan.get("同板登记", {})
        return {k: self.info[k] for k in ("用例", "运行ID", "板摘要", "模型摘要")} | {
            k: identity.get(k) for k in ("板号", "PCB修订", "工况ID", "参考面")
        } | {"来源": self.source, "原始附件": self.attachments}

    def summary(self):
        counts = {s: sum(row["数值判定"] == s for row in self.details) for s in (PASS, FAIL, PENDING)}
        status = PENDING
        if counts[FAIL]:
            status = FAIL
        elif counts[PASS] and not counts[PENDING] and not self.reasons:
            status = PASS
        if counts[PENDING] and not self.reasons:
            self.missing("误差与不确定度区间跨越允许偏差边界")
        if not self.details and not self.reasons:
            self.missing("尚无可比数据")
        return {"档案": self.info, "同板登记": self.plan.get("同板登记", {}), "来源": self.source,
                "采集证据摘要": self.files, "分项计数": counts, "数值判定": status,
                "同板实测": PENDING if self.gates or self.source != "同板实测" else status,
                "核签缺项": self.gates, "比较缺项": self.reasons, "说明": self.notes}


def validate_actual(workspace, actual, out):
    plan = out.plan
    out.source = actual.get("来源", "")
    require(out.source in ("同板实测", "合成自测"), "尚未登记测量来源")
    if out.source == "合成自测":
        out.gates.append("合成自测只检验软件，不能签收同板精度")
    require(all(actual.get(k) == plan["同板登记"][k] for k in ("板号", "PCB修订", "工况ID", "参考面")),
            "板号、修订、工况或参考面不一致")
    require(actual.get("实际条件") == plan["归档条件"], "实际条件与冻结的归档条件不一致")
    if out.source == "合成自测":
        return
    require(actual.get("同板与工况核签") == "通过", "缺少同板与工况核签")
    require(actual.get("加密与模型有效域核签") == "通过", "缺少三档独立加密与模型有效域核签")
    try:
        dt = datetime.fromisoformat(actual.get("采集时间", ""))
    except (TypeError, ValueError):
        raise Missing("采集时间无效，应使用带时区的 ISO 8601 时间") from None
    require(dt.tzinfo is not None, "采集时间必须注明时区")
    used = set(out.files.values())
    for key in EVIDENCE:
        name = actual["附件"].get(key)
        require(isinstance(name, str) and name and name not in (".", "..")
                and not any(c in name for c in "/\\:") and Path(name).name == name,
                f"缺少 {key} 或文件名不安全")
        path = workspace / name
        require(name.casefold() not in {x.casefold() for x in out.files}
                and path.is_file() and not path.is_symlink() and path.stat().st_size > 0,
                f"缺少独立原件 {key}")
        digest = file_hash(path)
        require(digest not in used, "不能重复使用同一附件")
        out.files[name] = digest
        used.add(digest)
    out.attachments = "、".join(actual["附件"][k] for k in EVIDENCE)


def compare(a, workspace):
    out = Review(a)
    if not a["收敛"]:
        out.gates.append("归档未收敛或缺少末档复算")
    file = workspace / "方案.json"
    stamp = workspace / "冻结.sha256"
    actual = workspace / "现场.json"
    if not file.is_file():
        out.gates.append("缺少测量方案")
        return out
    out.plan = load_json(file)
    out.files[file.name] = file_hash(file)
    if not stamp.is_file() or stamp.is_symlink():
        out.gates.append("方案尚未冻结")
    elif stamp.stat().st_size > 66 or stamp.read_text(encoding="ascii").strip() != out.files[file.name]:
        out.gates.append("冻结后方案发生变化")
        return out
    else:
        out.files[stamp.name] = file_hash(stamp)
    try:
        validate_plan(a, out.plan)
    except Missing as err:
        out.gates.append(str(err))
        return out
    case = out.info["用例"]
    if case == "V18" and out.plan["同板登记"]["V17核签"] != "通过":
        out.gates.append("V17 未核签通过，不能判定 V18")
    rows = {}
    for name in HEADERS[case]:
        try:
            rows[name] = read_rows(workspace, case, name)
            out.files[name] = file_hash(workspace / name)
        except Missing as err:
            out.missing(str(err))
            rows[name] = []
    try:
        require(actual.is_file(), "缺少现场登记")
        out.files[actual.name] = file_hash(actual)
        validate_actual(workspace, load_json(actual), out)
    except Missing as err:
        out.gates.append(str(err))
        return out
    try:
        METHODS[case](a, out.plan, rows, out)
    except Missing as err:
        out.missing(str(err))
    return out


def spreadsheet(value):
    if isinstance(value, str) and value.lstrip().startswith(("=", "+", "-", "@")):
        return "'" + value
    return value


def save(out, folder):
    folder.mkdir(parents=True, exist_ok=False)
    with (folder / "明细.csv").open("x", encoding="utf-8-sig", newline="") as f:
        writer = csv.writer(f)
        writer.writerow(FIELDNAMES)
        head = out.header()
        for item in out.details:
            row = head | item
            writer.writerow(spreadsheet(row.get(k)) for k in FIELDNAMES)
    write_json(folder / "判定.json", out.summary() | {"明细摘要": file_hash(folder / "明细.csv")})


def main(args):
    if args in (["--help"], ["-h"]):
        print(HELP)
        return 0
    if len(args) not in (3, 5) or args[0] not in ("template", "freeze", "compare") or (
            len(args) == 5 and (args[0] != "compare" or args[3] != "--out")):
        print(HELP, file=sys.stderr)
        return 3
    try:
        cmd, folder, workspace = args[0], Path(args[1]), Path(args[2])
        a = archive(folder)
        if cmd == "template":
            template(a, workspace)
            print(f"已创建 {a['档案']['用例']} 空白方案与测量表。请先填写并冻结。")
            return 0
        if cmd == "freeze":
            digest = freeze(a, workspace)
            print(f"方案已冻结，请将此摘要与采样前批准记录独立存档。{digest}")
            return 0
        out = compare(a, workspace)
        report = out.summary()
        if len(args) == 5:
            save(out, Path(args[4]))
        print(json.dumps(report, ensure_ascii=False, allow_nan=False, indent=2))
        return {PASS: 0, FAIL: 1, PENDING: 2}[report["同板实测"]]
    except Missing as err:
        print(f"待验证，{err}", file=sys.stderr)
        return 2
    except Invalid as err:
        print(f"无效，{err}", file=sys.stderr)
    except FileExistsError:
        print("目标已存在，请保留原件并选择新目录。", file=sys.stderr)
    except OSError as err:
        print(f"读取或写入失败，请核对路径和权限（系统错误 {err.errno}）。", file=sys.stderr)
    except (ValueError, KeyError, IndexError, TypeError, AttributeError, ArithmeticError, csv.Error):
        print("数据格式、单位、归档字段、编码或数值范围无效。", file=sys.stderr)
    return 3


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))

"""在发行包或仓库中离线重放 EKA 五版模型，保留独立运行和复算证据。"""
import csv
import hashlib
import json
import math
from pathlib import Path
import shutil
import subprocess
import sys
from tempfile import TemporaryDirectory
from xml.etree import ElementTree
from zipfile import ZipFile, BadZipFile

ROOT = Path(__file__).resolve().parent
BASE = ROOT.parent.parent
PACKAGED = ROOT.parent.name == "fixtures"
CLI = BASE / ("runtime/ddea.exe" if PACKAGED else "target/release/ddea.exe")
PROJECT = "EKA-Buck-ab8d1e7"
REVISION = "ab8d1e7eaecc3c129894ebfddc4d5dfca6c89705"
ORIGIN = "https://github.com/Blaze-Pascal/EKA-PiF-MCU_PSU"
LICENSE = PROJECT + "/LICENSE"
DESIGN = ROOT / PROJECT / "KiCad/MCU_PSU"
CATALOG_DIGEST = "6d772ff9fdbf8b7aa0ad6ecd8662064de9446004a97e55c2b67cc4ccd5195eee"
DC = tuple(f"t04-{part}-{state}" for part in ("gnd", "l101", "l201") for state in ("a", "b"))
STAGES = {
    "V1.0": ("buck", "closed-loop", "load", *DC),
    "V1.5": ("thermal",),
    "V2.0": ("parasitics-quick", "relocated-quick", "dpt-quick", "dpt-relocated-quick"),
    "V2.5": ("transient", "feedback"),
    "V3.0": ("pdn-quick", "pdn-removed-quick", "emi", "emi-filtered"),
}
CASES = [name for names in STAGES.values() for name in names]
PAIRS = (("t04-gnd-a", "t04-gnd-b"), ("t04-l101-a", "t04-l101-b"), ("t04-l201-a", "t04-l201-b"),
         ("parasitics-quick", "relocated-quick"), ("dpt-quick", "dpt-relocated-quick"),
         ("transient", "feedback"), ("pdn-quick", "pdn-removed-quick"), ("emi", "emi-filtered"))
USAGE = """EKA 离线演示
  --check                     核对源工程、摘要及负载数据
  --out 新目录                执行五版、重开、对比并在另一目录复算
  --open 历史目录             核对已有五版记录
  --open 历史目录 --out 新目录  从历史输入复算并导出对比
运行目录和报告均不覆盖已有文件。
"""


class Error(Exception):
    """可操作的中文诊断。"""


def expect(value, message):
    if not value:
        raise Error(message)


def sha(path):
    expect(path.is_file() and not path.is_symlink(), f"缺少原件或文件是链接 {path.name}")
    h = hashlib.sha256()
    with path.open("rb") as f:
        for block in iter(lambda: f.read(1 << 20), b""):
            h.update(block)
    return h.hexdigest()


def read(path):
    return json.loads(path.read_text(encoding="utf-8-sig"))


def write(path, obj):
    with path.open("x", encoding="utf-8", newline="\n") as f:
        json.dump(obj, f, ensure_ascii=False, allow_nan=False, indent=2)
        f.write("\n")


def selected(root):
    lines = (root / "SHA256SUMS").read_text(encoding="utf-8").splitlines()
    catalog = [s for s in lines if ("  " + PROJECT + "/" in s and not s.endswith(".pdf"))
               or s.endswith("  Buck负载实测.csv")]
    data = "".join(s + "\n" for s in catalog).encode("utf-8")
    expect(len(catalog) == 17 and hashlib.sha256(data).hexdigest() == CATALOG_DIGEST,
           "EKA 工程、原许可或负载表的冻结清单发生变化")
    return {s[66:]: s[:64] for s in catalog}


def check_sources():
    catalog = selected(ROOT)
    for name, expected in catalog.items():
        expect(sha(ROOT / name) == expected, f"随附工程原件摘要不符 {name}")
    expect("GNU GENERAL PUBLIC LICENSE" in (ROOT / LICENSE).read_text(encoding="utf-8"),
           "EKA 原许可文本缺失")
    if PACKAGED:
        meta = read(BASE / "licenses.json")
        entry = next((x for x in meta.get("designs", []) if x["name"] == "EKA-PiF-MCU_PSU"), None)
        expect(entry and entry["version"] == REVISION and entry["repository"] == ORIGIN
               and entry["licensePath"] == "fixtures/pcb/" + LICENSE and entry["license"] == "GPL-3.0"
               and entry["licenseSha256"] == catalog[LICENSE], "随包设计许可与源工程不符")
        inventory = read(ROOT / "资源摘要.json")
        expect(inventory["schemaVersion"] == 1 and inventory["source"]["数据清单摘要"] == CATALOG_DIGEST
               and set(catalog).issubset(inventory["files"]), "随包资源登记不完整")
        for name, expected in inventory["files"].items():
            p = ROOT / name
            expect(p.resolve().is_relative_to(ROOT) and sha(p) == expected, f"随附演示资源摘要不符 {name}")
    # 对比原表的带缓存效率和 A 至 D 列，同时核对 CSV 的整机损耗。
    with ZipFile(ROOT / PROJECT / "plots/Sprawnosc.xlsx") as book:
        sheet = ElementTree.fromstring(book.read("xl/worksheets/sheet1.xml"))
    cells = {c.attrib["r"]: c.findtext("{*}v") for c in sheet.iterfind(".//{*}c")}
    with (ROOT / "Buck负载实测.csv").open(encoding="utf-8-sig", newline="") as f:
        rows = list(csv.DictReader(f))
    expect(len(rows) == 21, "负载 CSV 应包含完整 21 点")
    for j, row in enumerate(rows, 3):
        vin, iin, vout, iout, efficiency = (float(cells[f"{col}{j}"]) for col in "ABCDE")
        pin, pout = vin * iin, vout * iout
        ref = (vin, iin, vout, iout, efficiency, 100 * pout / pin, pin, pout, pin - pout)
        keys = "输入电压_V 输入电流_A 输出电压_V 输出电流_A 原表效率_百分比 复算效率_百分比 输入功率_W 输出功率_W 整机损耗_W".split()
        expect(int(row["工作表行号"]) == j and abs(efficiency - ref[5]) <= 1e-8
               and all(abs(float(row[k]) - y) <= 1e-8 for k, y in zip(keys, ref)), f"负载表第 {j} 行不符")
    board = sha(DESIGN / "MCU_PSU.kicad_pcb")
    sch = sha(DESIGN / "MCU_PSU.kicad_sch")
    for case in DC:
        config = ROOT / "studies" / (case + ".json")
        spec = read(config)
        expect(spec["boardSha256"] == board == sha(config.parent / spec["boardPath"])
               and sch == sha(config.parent / spec["schematicPath"]), f"{case} 未绑定同一主图和板")
    print("已核对 EKA 主图、子图、原板、GPL 第 3 版许可、21 个负载点与六组路径。", flush=True)
    return {"提交": REVISION, "工程": ORIGIN, "主图摘要": sch, "板摘要": board,
            "原许可摘要": catalog[LICENSE], "数据清单摘要": CATALOG_DIGEST}


def cli(*args):
    result = subprocess.run([CLI, "pcb", *args], capture_output=True, cwd=CLI.parent, timeout=1800)
    if result.returncode:
        detail = (result.stderr or result.stdout).decode("utf-8", "replace")[-1200:]
        raise Error(f"PCB 命令失败 {args[0]}，{detail}")
    data = json.loads(result.stdout)
    expect(data.get("ok"), f"PCB 命令未成功 {args[0]}")
    return data


def metrics(record):
    if "metrics" in record:
        items = {m["key"]: [m["value"], m["unit"]] for m in record["metrics"]}
        expect(len(items) == len(record["metrics"]) > 0, "缺少指标或出现重名")
        return items
    items = {}
    for k, path in enumerate(record["paths"]):
        for j, level in enumerate(path["levels"]):
            solution = level["solution"]
            for key, unit in (("voltageDropV", "V"), ("resistanceOhm", "Ω"), ("copperLossW", "W")):
                items[f"{k}.{j}.{key}"] = [solution[key], unit]
    return items


def reopen(run, label, board):
    record = cli("verify", run)["record"]
    manifest = read(run / "manifest.json")
    meta = manifest.get("record", manifest)
    expect(meta["runId"] == record["runId"] and meta["inputDigest"] == record["inputDigest"],
           f"{label} 运行标识不匹配")
    expect(meta["boardSha256"] == board and record["converged"], f"{label} 源板不一致或未收敛")
    report = (run / "report.md").read_text(encoding="utf-8")
    expect(record["runId"] in report, f"{label} 报告缺运行标识")
    if label not in DC:
        expect("未经同板实测校准" in report, f"{label} 未明确标出校准状态")
        if label.endswith("-quick"):
            params = read(run / "experiment.json")["settings"]
            expect(params.get("extraction", params).get("frozenModel"), f"{label} 缺冻结模型来源")
    return {"运行ID": record["runId"], "运行摘要": record["inputDigest"], "板摘要": board,
            "清单摘要": sha(run / "manifest.json"), "指标": metrics(record),
            "耗时_ms": record["elapsedMs"], "峰值工作集_B": record.get("peakWorkingSetBytes"),
            "上游": record.get("parent"), "同板实测": "待验证"}


def matching(before, after):
    expect(before["运行摘要"] == after["运行摘要"], "复算输入摘要发生变化")
    expect(before["运行ID"] != after["运行ID"], "复算缺少独立运行标识")
    expect(before["指标"].keys() == after["指标"].keys(), "复算指标集发生变化")
    for key, (v, unit) in before["指标"].items():
        x, u = after["指标"][key]
        expect(u == unit and math.isclose(v, x, rel_tol=1e-6, abs_tol=1e-15), f"{key} 复算数值超出容差")


def compute(dest, case, history=None):
    run = dest / case
    spec = ROOT / "studies" / (case + ".json") if case in DC else "eka"
    settings = ["--preset", case]
    if history:
        # 独立目录只复制冻结输入。不引用已有结果分块来代替求解。
        inputs = dest / "输入" / case
        inputs.mkdir(parents=True)
        for name in ["study.json", "board.bin"] + ([] if case in DC else ["experiment.json"]):
            shutil.copyfile(history / case / name, inputs / name)
        spec = inputs / "study.json"
        settings = ["--settings", inputs / "experiment.json"]
    if case in DC:
        return cli("run", spec, "--out", run)["record"]
    copper = []
    if case in ("thermal", "transient", "feedback"):
        # 父记录 ID 与摘要属于输入的一部分。复算固定同一上游并另行检查其数值复算。
        copper = ["--copper", (history or dest) / "t04-gnd-a"]
    return cli("analyze", spec, *settings, *copper, "--out", run)["record"]


def batch(dest, source, history=None, prior=None):
    dest.mkdir(parents=True)
    rows = {}
    for i, case in enumerate(CASES, 1):
        print(f"[{i}/{len(CASES)}] {dest.name}  {case}", flush=True)
        result = compute(dest, case, history)
        item = reopen(dest / case, case, source["板摘要"])
        expect(result["runId"] == item["运行ID"] and metrics(result) == item["指标"], f"{case} 重开结果不同")
        if case in ("thermal", "transient", "feedback"):
            parent = (prior or rows)["t04-gnd-a"]
            expect(item["上游"] == {"runId": parent["运行ID"], "inputDigest": parent["运行摘要"],
                                    "manifestHash": parent["清单摘要"]}, f"{case} 冻结铜损来源不符")
        if history:
            matching(prior[case], item)
        rows[case] = item
    write(dest / "运行索引.json", {"源工程": source, "工况": rows})
    return rows


def review(folder, source):
    index = read(folder / "运行索引.json")
    expect(index["源工程"] == source and set(index["工况"]) == set(CASES), "历史版本或工况集合不一致")
    for case in CASES:
        expect(index["工况"][case] == reopen(folder / case, case, source["板摘要"]), f"{case} 历史索引不一致")
    print(f"已重开 {len(CASES)} 个独立运行。", flush=True)
    return index["工况"]


def compare(dest):
    output = dest / "比较"
    output.mkdir()
    for a, b in PAIRS:
        path = output / (a + ".md")
        data = cli("compare", dest / a, dest / b, "--out", path)["comparison"]
        expect(path.stat().st_size > 0 and data["comparable"], f"{a} 与 {b} 不可直接比较")
        if a == "emi":
            expect(data["bands"], "传导频带比较结果为空")
        write(output / (a + ".json"), data)
    # 合法更换探测配置，独立重算后要求禁用排序。
    for field in ("detector", "rbwHz", "calibrationPlane"):
        exp = read(dest / "emi" / "experiment.json")
        rx = exp["settings"]["receiver"]
        if field == "calibrationPlane":
            exp["settings"]["fixture"][field] = "移至夹具电缆输入端，仅用于比较门禁检查"
        elif field == "detector":
            rx[field] = "average" if rx[field] == "peak" else "peak"
        else:
            rx[field] *= 2
        spec = output / (field + ".json")
        write(spec, exp)
        other = output / field
        cli("analyze", "eka", "--settings", spec, "--out", other)
        data = cli("compare", dest / "emi", other, "--out", output / (field + ".md"))["comparison"]
        expect(not data["comparable"] and data["reasons"] and not data["bands"], f"{field} 改变仍可排序")
    print("已导出八组比较，已验证参考面、检波器与 RBW 变化时禁止排序。", flush=True)


def summary(dest, source, rows):
    lines = ["# EKA 五版离线演示记录", "", "已重开归档，并从冻结输入独立复算。", "",
             "同板实测待验证。四线、热、双脉冲、电源及传导精度均需按实板工况另行核签。",
             "快速工况复用原版或派生版的冻结寄生提取结果。传导读数仅供模型比较。", "",
             f"原板摘要为 `{source['板摘要']}`。原始工程提交为 `{REVISION}`。", ""]
    for stage, names in STAGES.items():
        lines.extend(["## " + stage, "", "| 工况 | 复算报告 | 数值项 | 耗时 (ms) |", "|---|---|---:|---:|"])
        for name in names:
            entry = rows[name]
            lines.append(f"| {name} | [报告](复算/{name}/report.md) | {len(entry['指标'])} | {entry['耗时_ms']} |")
        lines.append("")
    lines.extend(["## 比较", ""])
    for a, b in PAIRS:
        lines.append(f"- [{a} 与 {b}](复算/比较/{a}.md)")
    (dest / "演示报告.md").write_text("\n".join(lines) + "\n", encoding="utf-8")


def main(args):
    if not args or args == ["--help"]:
        print(USAGE)
        return 0
    source = check_sources()
    if args == ["--check"]:
        return 0
    expect(CLI.is_file(), f"找不到命令行程序 {CLI}")
    history = prior = None
    if len(args) >= 2 and args[0] == "--open":
        history = Path(args[1]).resolve()
        prior = review(history, source)
        args = args[2:]
        if not args:
            return 0
    expect(len(args) == 2 and args[0] == "--out", USAGE)
    root = Path(args[1]).resolve()
    expect(not root.is_relative_to(ROOT), "运行目录须位于原件目录之外")
    expect(history is None or not root.is_relative_to(history), "复算须使用历史归档外的独立新目录")
    root.mkdir(parents=True)
    if history is None:
        history = root / "首次"
        prior = batch(history, source)
        compare(history)
    dest = root / "复算"
    rows = batch(dest, source, history, prior)
    compare(dest)
    summary(root, source, rows)
    print(f"已完成 EKA 五版离线演示。请查看 {root / '演示报告.md'}")
    return 0


def dispatch(args):
    # Windows 上正在运行的 exe 会阻止并行编译覆盖。仓库模式固定使用同一份临时副本。
    global CLI
    if PACKAGED or not args or args[0] not in ("--out", "--open") or not CLI.is_file():
        return main(args)
    parent = BASE / "target/pcb"
    parent.mkdir(parents=True, exist_ok=True)
    original = CLI
    with TemporaryDirectory(prefix="离线命令行-", dir=parent) as tmp:
        copy = Path(tmp) / "ddea.exe"
        shutil.copyfile(original, copy)
        CLI = copy
        try:
            return main(args)
        finally:
            CLI = original


if __name__ == "__main__":
    try:
        sys.exit(dispatch(sys.argv[1:]))
    except Error as err:
        print(f"演示未完成。{err}", file=sys.stderr)
    except FileExistsError:
        print("目标已存在，请指定新目录。", file=sys.stderr)
    except subprocess.TimeoutExpired:
        print("单次 PCB 命令超过 30 分钟，保留已有记录。", file=sys.stderr)
    except (ValueError, TypeError, KeyError, OSError, BadZipFile, ElementTree.ParseError) as err:
        print(f"原件、归档或模型字段无法读取。请核对 {getattr(err, 'filename', None) or '输入文件'}。", file=sys.stderr)
    sys.exit(1)

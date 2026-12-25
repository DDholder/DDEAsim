"""离线核对 PCB 参考资料，不加载 EDA 工程或调用仿真器。"""

import csv
import hashlib
import json
import math
import sys
import xml.etree.ElementTree as ET
from pathlib import Path
from zipfile import BadZipFile, ZipFile


ROOT = Path(__file__).resolve().parent
EKA = ROOT / "EKA-Buck-ab8d1e7"
TI = "ti-pmp31365/"


def check_files(with_ti):
    entries = (ROOT / "SHA256SUMS").read_text(encoding="utf-8").splitlines()
    checked = set()
    for line in entries:
        digest, name = line.split("  ", 1)
        if name.startswith(TI) and not with_ti:
            continue
        path = ROOT / name
        if name in checked or not path.is_file():
            raise ValueError(f"文件重复或缺失，请按来源说明复核 {name}")
        if hashlib.sha256(path.read_bytes()).hexdigest() != digest:
            raise ValueError(f"文件摘要不符，请检查版本或换行转换 {name}")
        if path.suffix == ".zip":
            with ZipFile(path) as archive:
                if archive.testzip() is not None:
                    raise ValueError(f"压缩包内容损坏 {name}")
        checked.add(name)
    if len(checked) != (29 if with_ti else 23):
        raise ValueError("文件清单与冻结资料数量不符")
    return len(checked)


def check_strip():
    data = json.loads((ROOT / "analytical/strip_50mm.json").read_text(encoding="utf-8"))
    area = data["widthM"] * data["thicknessM"]
    resistance = data["resistivityOhmM"] * data["lengthM"] / area
    current = data["currentA"]
    expected = {
        "resistanceOhm": resistance,
        "voltageDropV": current * resistance,
        "copperLossW": current ** 2 * resistance,
        "meanCurrentDensityApm2": current / area,
    }
    for key, value in expected.items():
        if not math.isclose(data["reference"][key], value, rel_tol=1e-12):
            raise ValueError(f"铜条解析参考值不符 {key}")


def check_loads():
    # 原工作簿第 3～23 行的 A～D 列是测量值，E 列是效率公式的缓存值。
    with ZipFile(EKA / "plots/Sprawnosc.xlsx") as book:
        sheet = ET.fromstring(book.read("xl/worksheets/sheet1.xml"))
    cells = {c.attrib["r"]: c.findtext("{*}v") for c in sheet.iterfind(".//{*}c")}
    with (ROOT / "Buck负载实测.csv").open(encoding="utf-8-sig", newline="") as f:
        rows = list(csv.DictReader(f))
    if [int(r["工作表行号"]) for r in rows] != list(range(3, 24)):
        raise ValueError("实测 CSV 的工作表行号必须依次覆盖 3～23")
    for n, row in enumerate(rows, start=3):
        vin, iin, vout, iout, efficiency = (float(cells[f"{col}{n}"]) for col in "ABCDE")
        pin, pout = vin * iin, vout * iout
        calculated = 100 * pout / pin
        if not math.isclose(calculated, efficiency, rel_tol=0, abs_tol=1e-8):
            raise ValueError(f"工作表第 {n} 行的效率与输入输出功率不符")
        values = {
            "输入电压_V": vin, "输入电流_A": iin, "输出电压_V": vout, "输出电流_A": iout,
            "原表效率_百分比": efficiency, "复算效率_百分比": calculated,
            "输入功率_W": pin, "输出功率_W": pout, "整机损耗_W": pin - pout,
        }
        for key, value in values.items():
            if not math.isclose(float(row[key]), value, rel_tol=0, abs_tol=1e-8):
                raise ValueError(f"工作表第 {n} 行与 CSV 不符，字段为 {key}")


if __name__ == "__main__":
    if sys.argv[1:] not in ([], ["--with-ti"]):
        sys.exit("用法为 python -B tests/pcb/verify.py [--with-ti]")
    with_ti = "--with-ti" in sys.argv
    try:
        count = check_files(with_ti)
        check_strip()
        check_loads()
    except (OSError, ValueError, KeyError, BadZipFile, ET.ParseError, ZeroDivisionError) as exc:
        sys.exit(f"PCB 参考资料校验失败，详情为 {exc}")
    scope = "含 TI 原件" if with_ti else "未核对本机 TI 原件"
    print(f"已核对 {count} 个文件（{scope}）、铜条解析值和 21 行实测数据。未执行仿真。")

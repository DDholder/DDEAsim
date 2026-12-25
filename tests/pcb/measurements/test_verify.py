"""仅用临时合成读数校验算法与门禁，不随仓库发布任何同板测量值。"""
import csv
import json
import math
import tempfile
import unittest
from pathlib import Path

from archive import (
    CASES, FAIL, HEADERS, PASS, PENDING, Invalid, Missing, archive, file_hash, freeze,
    load_json, template, write_json,
)
from methods import energy, tau
from verify import compare, grade, save


def synthetic(kind, result, settings=None, study=None):
    return {"档案": {"用例": CASES[kind], "分析": kind, "运行ID": "合成自测", "板摘要": "合成",
                    "清单摘要": "合成", "模型摘要": "合成"},
            "收敛": True, "工况": study or {}, "设置": settings or {}, "结果": result}


def thermal_archive(cycle=False):
    cell = {"layer": 0, "centerM": [0.1, 0.2], "areaM2": 0.0001, "temperatureC": 30}
    device = {"reference": "X", "boardC": 30, "caseC": 33, "junctionC": None}
    cfg = {"ambientC": 25, "topHWpm2k": 10, "bottomHWpm2k": 9, "sideHWpm2k": 8,
           "contacts": [], "devices": [{"reference": "X", "powerW": 0.2}]}
    result = {"levels": [{"devices": [device], "cellSizeM": [0.01, 0.01]}],
              "layers": ["F.Cu"], "cells": [cell]}
    if not cycle:
        return synthetic("thermal", result, cfg)
    cfg["transient"] = {"initialC": 25, "feedback": True, "windows": [
        {"startS": 0, "endS": 4, "loadA": 5, "ambientC": None},
        {"startS": 4, "endS": 8, "loadA": 1, "ambientC": 25}]}
    history = []
    for t in range(1, 9):
        offset = 4 * (1 - math.exp(-min(t, 4) / 2)) * math.exp(-max(0, t - 4) / 2)
        history.append({"timeS": t, "deviceC": {"X.board": 25 + offset, "X.case": 25 + 2 * offset}})
    result["transient"] = {"finished": True, "history": history}
    return synthetic("feedback", result, cfg)


def dc_archive():
    p = {"name": "验证路径", "inlet": {"reference": "P", "pin": "1", "layer": "F.Cu"},
         "outlet": {"reference": "P", "pin": "2", "layer": "F.Cu"}, "currentA": 2}
    r = {"paths": [{"levels": [{"solution": {"voltageDropV": 0.04}}] * 3}]}
    return synthetic("dc", r, study={"paths": [p], "material": {}, "temperatureC": 25})


def pulse_archive():
    pulse = dict.fromkeys(("temperatureC", "gateV", "gateReference", "loadH", "loadOhm", "shuntOhm",
                           "delayS", "firstS", "secondS", "gapS", "riseS", "fallS", "beforeS", "afterS"), 1)
    pulse.update({"busV": 10, "gateReference": "localSource"})
    metrics = {"vdsPeakV": 12, "vgsDisturbanceV": 0.5, "ringingHz": 0.5, "eonJ": 24, "eoffJ": 80}
    result = {"requiredBandwidthHz": 0.2, "turnOffWindowS": [2, 10], "turnOnWindowS": [11, 14],
              "cases": [{"variant": "extracted", "metrics": metrics, "converged": True}]}
    return synthetic("dpt", result, {"pulse": pulse})


def pulse_rows():
    return [[t, 12 if 2 < t < 10 and t % 2 else 8, 0.5, 1] for t in range(16)]


def pdn_archive():
    ps = [{"frequencyHz": 2 ** i, "zOhm": [[[z, 0]]]} for i, z in enumerate((2, 1, 2))]
    step = {"peakV": 2, "finalV": 1, "recoveryS": 2, "timeS": [0, 1, 2, 3, 4],
            "loadA": [0, 2, 2, 2, 2], "dropV": [0, 2, 1, 1, 1], "settled": True}
    return synthetic("pdn", {
        "network": {"ports": [{"name": "负载"}], "step": {"recoveryBandV": 0.1}, "biasV": 12},
        "response": {"points": ps, "step": step,
                     "extrema": [{"frequencyHz": 2, "min": True, "magnitudeOhm": 1}]}})


def emi_archive():
    readings = [{"channel": ch, "frequencyHz": f, "dbuv": v, "belowFloor": False}
                for ch in ("plus", "minus") for f, v in ((1000, 9), (1500, 20), (2000, 10))]
    settings = {"receiver": {"correctionDb": [1, 1], "noiseFloorDbuv": 0, "preCorrected": False},
                "fixture": {}, "filter": {}, "excitation": {}, "sampleHz": 10000}
    return synthetic("emi", {"readings": readings}, settings)


def put(path, data):
    path.write_text(json.dumps(data, ensure_ascii=False), encoding="utf-8")


class Check(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.folder = self.root / "测量"

    def prepare(self, a, points=None, settings=None, registration=None, lock=True, overrides=None):
        self.a = a
        plan = template(a, self.folder)
        plan["同板登记"] = dict.fromkeys(plan["同板登记"], "合成自测")
        if registration:
            plan["同板登记"].update(registration)
        if points:
            plan["测点"] = points
        config = plan["试验设置"]
        for k in config:
            config[k] = 0 if ("延迟" in k or "时钟" in k) else 1
        config.update(settings or {})
        for b in plan["误差预算"].values():
            b.update({"允许偏差": 0.01, "仪器误差": 0.001, "重复性误差": 0.001, "数值误差": 0.001})
        if overrides:
            plan["测点误差预算"] = overrides
        put(self.folder / "方案.json", plan)
        if lock:
            freeze(a, self.folder)
        # 本测试从不生成实物附件或实板核签。
        self.actual = {"来源": "合成自测", "板号": "合成自测", "PCB修订": "合成自测",
                       "工况ID": "合成自测", "参考面": "合成自测", "实际条件": plan["归档条件"]}
        put(self.folder / "现场.json", self.actual)
        return plan

    def table(self, name, rows):
        with (self.folder / name).open("w", encoding="utf-8", newline="") as f:
            writer = csv.writer(f)
            writer.writerow(HEADERS[self.a["档案"]["用例"]][name].split(","))
            writer.writerows(rows)

    def check(self, expected):
        out = compare(self.a, self.folder)
        self.assertEqual(out.summary()["数值判定"], expected, out.summary())
        self.assertEqual(out.summary()["同板实测"], PENDING)
        return out

    def test_bounds(self):
        self.assertEqual(grade(0.75, 1, 0.25), PASS)
        self.assertEqual(grade(1.25, 1, 0.25), PENDING)
        self.assertEqual(grade(1.251, 1, 0.25), FAIL)

    def test_empty_and_tamper(self):
        a = thermal_archive()
        template(a, self.folder)
        out = compare(a, self.folder)
        self.assertEqual(out.summary()["同板实测"], PENDING)
        with self.assertRaises(Missing):
            freeze(a, self.folder)
        with self.assertRaises(FileExistsError):
            template(a, self.folder)

    def test_freeze_order(self):
        self.prepare(thermal_archive(), lock=False)
        self.table("稳态.csv", [["X.board", 25, 30, 10, 8]])
        with self.assertRaises(Missing):
            freeze(self.a, self.folder)

    def test_frozen_plan(self):
        plan = self.prepare(thermal_archive())
        plan["误差预算"]["测点温度_℃"]["允许偏差"] = 20
        put(self.folder / "方案.json", plan)
        out = self.check(PENDING)
        self.assertIn("冻结后方案发生变化", out.gates)

    def test_dc(self):
        self.prepare(dc_archive())
        row = ["验证路径", "P.1 / F.Cu", "P.2 / F.Cu", 25, 2, -2, 0.05, -0.03, 0.01]
        self.table("四线.csv", [row])
        out = self.check(PENDING)
        self.assertEqual(out.summary()["分项计数"][PASS], 2)
        self.assertTrue(any("V17" in x for x in out.gates))
        row[1], row[2] = row[2], row[1]
        self.table("四线.csv", [row])
        self.assertFalse(self.check(PENDING).details)

    def test_steady(self):
        at = "坐标/F.Cu/0.1/0.2"
        self.prepare(thermal_archive(), points=["X.case", at])
        rows = [["X.case", 25, 33, 20, 19], [at, 25, 30, 20, 19]]
        self.table("稳态.csv", rows)
        out = self.check(PASS)
        save(out, self.root / "报告")
        self.assertEqual(load_json(self.root / "报告/判定.json")["同板实测"], PENDING)
        self.assertEqual(out.details[0]["功差_W"], 1)
        rows[1][2] = 60
        self.table("稳态.csv", rows)
        self.check(FAIL)
        rows[1][2] = "nan"
        self.table("稳态.csv", rows)
        self.check(PENDING)
        self.actual["工况ID"] = "其他"
        put(self.folder / "现场.json", self.actual)
        self.assertFalse(self.check(PENDING).details)

    def test_probe_budget(self):
        limits = {"允许偏差": 0.001, "仪器误差": 0.0001, "重复性误差": 0.0001, "数值误差": 0.0001}
        self.prepare(thermal_archive(), overrides={"X.case": {"测点温度_℃": limits}})
        self.table("稳态.csv", [["X.case", 25, 33.005, 20, 19], ["X.board", 25, 30.005, 20, 19]])
        out = self.check(FAIL)
        self.assertEqual(out.summary()["分项计数"][PASS], 1)
        self.assertEqual(out.summary()["分项计数"][FAIL], 1)

    def test_thermal_cycle(self):
        a = thermal_archive(True)
        self.prepare(a, settings={"拟合容差_K": 1e-6})
        rows = []
        for point in ("X.board", "X.case"):
            rows.append([point, 0, 25, 25, 5, 60, 50])
            for h in a["结果"]["transient"]["history"]:
                t = h["timeS"]
                rows.append([point, t, 25, h["deviceC"][point], 5 if t < 4 else 1, 60, 50])
        self.table("热循环.csv", rows)
        out = self.check(PASS)
        taus = [x["测量"] for x in out.details if "时间常数" in x["比较量"]]
        self.assertEqual(len(taus), 4)
        for t in taus:
            self.assertAlmostEqual(t, 2)
        self.table("热循环.csv", rows[:2] + rows[3:])
        self.check(PENDING)
        with self.assertRaises(Missing):
            tau([0, 1, 2, 3, 4], [8, 8, 8, 8, 8], {"最小可辨温升_K": 0.1})

    def test_dpt(self):
        self.prepare(pulse_archive())
        rows = pulse_rows()
        self.table("双脉冲.csv", rows)
        self.assertEqual(len(self.check(PASS).details), 5)
        rows[1][-1] = ""
        self.table("双脉冲.csv", rows)
        out = self.check(PENDING)
        self.assertEqual(out.summary()["分项计数"][PASS], 3)
        self.assertAlmostEqual(energy([0, 1], [0, 1], [0, 1], [0.25, 0.75]), (0.75**3 - 0.25**3)/3)

    def test_embedded_shot(self):
        a = pulse_archive()
        p = a["设置"]["pulse"]
        ts, vs, gs, amps = zip(*pulse_rows())
        keys = a["结果"]["cases"][0]["metrics"].keys()
        p["measurement"] = {"timeS": ts, "vdsV": vs, "vgsV": gs, "idsA": amps, "deskewS": [0, 0, 0],
                            "bandwidthHz": 1, "boardSha256": "合成", "boardSerial": "合成自测",
                            "temperatureC": 1, "busV": 10, "loadH": 1, "gateReference": p["gateReference"],
                            "limits": dict.fromkeys(keys, 0.01), "uncertainty": dict.fromkeys(keys, 0.003),
                            "setup": "合成自测"}
        self.prepare(a)
        self.check(PASS)

    def test_pdn(self):
        self.prepare(pdn_archive(), settings={"最大频率比": 2, "底噪_Ω": 0.01})
        z = [["负载", "负载", f, m, 0] for f, m in ((1, 2), (2, 1), (4, 2))]
        self.table("阻抗.csv", z)
        self.check(PENDING)
        self.table("阶跃.csv", [[t, 0 if t == 0 else 2, v] for t, v in enumerate((12, 10, 11, 11, 11))])
        self.check(PASS)
        z[0][-2] = -2
        self.table("阻抗.csv", z)
        out = self.check(FAIL)
        self.assertEqual(out.summary()["分项计数"][FAIL], 2)
        z[0][-2] = 0.001
        self.table("阻抗.csv", z)
        self.check(PENDING)

    def test_emi(self):
        self.prepare(emi_archive())
        data = [[p["channel"], p["frequencyHz"], p["dbuv"] - 1, 1, p["dbuv"]]
                for p in self.a["结果"]["readings"]]
        self.table("传导.csv", data)
        self.check(PASS)
        self.table("传导.csv", data[:3])
        self.check(PENDING)
        data[-1][3] = 2
        self.table("传导.csv", data)
        self.check(PENDING)

    def test_reference_plane_and_identity(self):
        a = pdn_archive()
        a["结果"]["network"]["referencePlane"] = "正对负"
        with self.assertRaises(Missing):
            self.prepare(a, settings={"最大频率比": 2}, registration={"参考面": "正对地"})

    def test_malformed_table(self):
        self.prepare(thermal_archive())
        (self.folder / "稳态.csv").write_text("测点,温度_K\n", encoding="utf-8")
        with self.assertRaises(Invalid):
            compare(self.a, self.folder)

    def test_missing_proof(self):
        self.prepare(thermal_archive())
        self.actual["来源"] = "同板实测"
        put(self.folder / "现场.json", self.actual)
        out = self.check(PENDING)
        self.assertIn("缺少同板与工况核签", out.gates)

    def test_original_files(self):
        root = self.root
        (root / "board.bin").write_bytes(b"test")
        digest = file_hash(root / "board.bin")
        write_json(root / "study.json", {"boardPath": "board.bin", "boardSha256": digest})
        write_json(root / "experiment.json", {"kind": "thermal", "settings": {}})
        write_json(root / "result.json", {"boardSha256": digest})
        (root / "temperatures.csv").write_text("合成自测", encoding="utf-8")
        (root / "report.md").write_text("合成自测", encoding="utf-8")
        fmt = "ddea.pcb.experiment/1"
        record = {"format": fmt, "runId": "12345678-1234-1234-1234-123456789012", "kind": "thermal",
                  "inputDigest": digest, "boardSha256": digest, "converged": True}
        write_json(root / "manifest.json", {"format": fmt, "record": record, "status": "completed",
                                           "files": {p.name: file_hash(p) for p in root.iterdir()}})
        (root / "manifest.sha256").write_text(file_hash(root / "manifest.json"), encoding="ascii")
        self.assertEqual(archive(root)["档案"]["用例"], "V28")
        (root / "board.bin").write_bytes(b"altered")
        with self.assertRaises(Invalid):
            archive(root)


if __name__ == "__main__":
    unittest.main()

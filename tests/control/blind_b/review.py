"""只读首次试验目录，校验记录并输出无个人路径的汇总。"""
from bench import OUT, EXPECTED, digest, HERE, check, save
from verify import read, require, verify, verify_bad

CASES = [
    ("cap", "c01", "c03"),
    ("rate", "r02", "r03"),
    ("trip", "p04", "p05"),
    ("dual", "c01", "d01"),
    ("bad", "c01", "b02"),
]


def review():
    report = {"候选": EXPECTED, "原始规格": digest(HERE / "规格.md"),
              "补充判据": digest(HERE / "补充判据.md"), "独立参考": digest(HERE / "reference.py"),
              "执行方": "独立 AI 代理", "人工验收": "未执行", "工况": {}}
    for scene, template, run in CASES:
        folder = OUT / run
        for source in (OUT / template, folder):
            for stage in ("测前", "测后"):
                evidence = read(source / (stage + ".json"))
                require(evidence["文件数"] == 227 and evidence["规格"] == report["原始规格"] and
                        all(evidence[k] == v for k, v in EXPECTED.items()), "测前或测后摘要不一致")
        require(digest(folder / "loop.ddea") == digest(OUT / template / "loop.ddea"), "导出后模板发生变化")
        result = verify_bad(folder) if scene == "bad" else verify(folder, scene)
        require(result == read(folder / "比较.json"), "复核与首次比对不符")
        item = {"模板目录": template, "试验目录": run, "模板文件摘要": digest(folder / "loop.ddea"),
                "动作摘要": digest(folder / "circuit.js"), **result}
        if scene != "bad":
            item["电路文件摘要"] = digest(folder / "plant.ddec")
            full = read(folder / "replay-full.json")
            item["完整重放记录"] = full["runId"]
        report["工况"][scene] = item
    report["通过"] = all(result["通过"] for result in report["工况"].values())
    return report


if __name__ == "__main__":
    check(OUT, "复核前")
    try:
        summary = review()
        save(OUT / "代理复核.json", summary)
        print("代理复核", "通过" if summary["通过"] else "有超限")
        require(summary["通过"], "检查到数值超限")
    finally:
        check(OUT, "复核后")


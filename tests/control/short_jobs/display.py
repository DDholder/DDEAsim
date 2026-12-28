"""同机交错复测两个完整便携包，沿用 UC29 的工作台脚本、五次一组和 U7 对照。"""
import argparse
import os
from pathlib import Path
import shutil
import sys

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / "tools"))
from control_evidence import check, digest, invoke, read, write
from control_performance import summarize


def files(folder):
    return {p.relative_to(folder).as_posix(): digest(p) for p in folder.rglob("*") if p.is_file()}


def compare(old, new, reference, out):
    out.mkdir()
    versions = {}
    rows = []
    for key, src in (("C", old), ("D", new)):
        proof = read(src.parent / "freeze.json")
        check(digest(src.with_suffix(".zip")) == proof["sha256"], f"{key} 的 ZIP 摘要不符。")
        shutil.copytree(src, out / key)
        check(files(out / key) == proof["files"], f"{key} 的本机副本与清单不同。")
        versions[key] = proof
    check(versions["C"]["sha256"] != versions["D"]["sha256"], "必须指定两份不同的候选包。")
    for block, order in enumerate(("CD", "DC", "CD", "DC"), 1):
        for position, key in enumerate(order, 1):
            app = out / key
            dest = out / f"{block}-{key}"
            dest.mkdir()
            env = dict(os.environ, DDEA_DESKTOP_HOST=str(app / "DDEAsim.exe"), DDEA_U9_EVIDENCE=str(dest),
                       DDEA_TOPOLOGY_UI=str(app / "ui"), DDEA_U9_CLI=str(app / "runtime/ddea.exe"),
                       DDEA_U7_EVIDENCE=str(reference), DDEA_U9_REPEAT="5")
            invoke(dest, "display", sys.executable, "-B", "-X", "utf8", ROOT / "crates/desktop/tests/webview2_performance.py",
                   "WebView2Performance.test_uc29_display", env=env, timeout=600)
            data = read(dest / "ui-samples/performance.json")
            check(data["cliSha256"] == versions[key]["files"]["runtime/ddea.exe"] and
                  all(data["groups"][f"ui-{state}"]["samples"] == 5 for state in ("cold", "warm")),
                  f"{key} 未实测本轮程序或样本不足。")
            for row in data["rows"]:
                rows.append(dict(version=key, block=block, position=position,
                                 **{k: row[k] for k in ("start", "runId", "framesSha256", "cliMs", "windowMs",
                                                        "totalMs", "displayMs", "drawnTracks", "displayedFrames",
                                                        "hostPeakWorkingSetBytes")}))
            print(f"第 {block} 组候选 {key} 冷暖态各五次通过。", flush=True)
    check(len(rows) == len({r["runId"] for r in rows}) == 80, "运行次数或记录身份错误。")
    result = {}
    for state in ("cold", "warm"):
        samples = [r for r in rows if r["start"] == state]
        check(len({r["framesSha256"] for r in samples}) == 1, "两版原始帧摘要不同。")
        result[state] = {k: summarize([r for r in samples if r["version"] == k]) for k in versions}
    for key, proof in versions.items():
        check(files(out / key) == proof["files"], "工作台执行期间副本变化。")
    write(out / "report.json", dict(ok=True, results=result, rows=rows,
                                    archives={k: v["sha256"] for k, v in versions.items()}))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for name, help_text in (("old", "冻结 C 包目录"), ("new", "候选 D 包目录"),
                            ("reference", "U7 参考批次"), ("out", "新的复测目录")):
        parser.add_argument("--" + name, required=True, type=Path, help=help_text)
    args = parser.parse_args()
    compare(args.old.resolve(), args.new.resolve(), args.reference.resolve(), args.out.resolve())

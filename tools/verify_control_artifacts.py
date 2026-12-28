"""在已冻结且未经重链接的发布目录上复测 G2 程序。完整 G2 报告另行核对。"""
import argparse
import json
import os
from pathlib import Path
import sys
import traceback

from control_evidence import check, digest, write


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--target-dir", type=Path, required=True, help="冻结副本所在目录，其中 release 为完整发布程序")
    parser.add_argument("--rust-log", type=Path, required=True, help="同轮 G2 实际运行 Rust 测试的标准输出")
    parser.add_argument("--out", type=Path, required=True, help="新的输出目录")
    args = parser.parse_args()
    os.environ["CARGO_TARGET_DIR"] = str(args.target_dir.resolve(strict=True))
    import verify_g2
    work = args.out.resolve()
    work.mkdir()
    gate = verify_g2.Gate(work)
    gate.report.update(scope="仅冻结程序复验，单独核对完整 G2 与 Rust 用例", rustLogSha256=digest(args.rust_log))
    try:
        text = args.rust_log.read_text(encoding="utf8")
        cases = [json.loads(row[4:]) for row in text.splitlines() if row.startswith("V07 {")]
        check("test result: FAILED" not in text and
              {"first_order", "algebraic", "buck_pid", "tr_bdf2_rc_pi"} <= {r["case"] for r in cases}
              and {r["method"] for r in cases if r["case"] == "buck_pi"} == {"zoh", "tustin"},
              "工作区测试失败或缺少 V07 的实际测量值")
        paths, _ = gate.run_artifacts(cases)
        for path in paths:
            check(digest(path) == gate.report["binaries"][path.name], f"程序在复测期间发生变化 {path.name}")
        gate.report["ok"] = True
        print("冻结程序复验通过", work)
    except Exception as exc:
        gate.report["failure"] = str(exc)
        (work / "error.log").write_text(traceback.format_exc(), encoding="utf8")
        print("冻结程序复验失败", exc, file=sys.stderr)
    finally:
        write(work / "report.json", gate.report)
    return 0 if gate.report["ok"] else 1


if __name__ == "__main__":
    sys.exit(main())

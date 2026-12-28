"""U9 本机候选核验。只记录本机证据，无权据此切换默认入口。"""
import argparse
import hashlib
import os
from pathlib import Path
import re
import sys
import tempfile
import traceback
import zipfile

import control_legacy_check
import control_performance as perf
from control_evidence import ROOT, check, digest, invoke, read, write
from verify_control_integration import inventory

NAME = "DDEAsim-win-x64"
TESTS = ROOT / "crates/desktop/tests"


def freeze(package, archive, gate):
    """逐文件核对待运行目录、待分发压缩包和 G2 发布物。"""
    check(package.name == NAME and gate["ok"], "须提供 Windows x64 统一便携包和已通过的 G2 报告")
    items = {f.relative_to(package).as_posix(): digest(f)
             for f in sorted(package.rglob("*")) if f.is_file()}
    seen = set()
    with zipfile.ZipFile(archive) as z:
        for entry in z.infolist():
            if entry.is_dir():
                continue
            path = entry.filename.replace("\\", "/")
            file = path.removeprefix(NAME + "/")
            check(path != file and file in items and file.casefold() not in seen, f"归档路径错误或重复 {path}")
            seen.add(file.casefold())
            with z.open(entry) as src:
                check(hashlib.file_digest(src, "sha256").hexdigest() == items[file], f"归档内容不一致 {path}")
    check(len(seen) == len(items), "候选目录包含未归档内容")
    for file in ("DDEAsim.exe", "runtime/ddea.exe", "runtime/ddea_worker.exe", "runtime/ddea_g1_firmware.dll",
                 "runtime/ddea_spice.exe", "runtime/ddea_diff.exe", "runtime/ddea_llc.exe",
                 "runtime/ddea_cblock_runner.exe"):
        name = "desktop_host.exe" if file == "DDEAsim.exe" else Path(file).name
        check(items[file] == gate["binaries"][name], f"{name} 与 G2 实测程序不同")
    dist = ROOT / "ui/packages/workbench/dist"
    for file, sha in items.items():
        if file.startswith("ui/"):
            check(sha == digest(dist / file[3:]), f"界面文件与构建产物不同 {file}")
    check("ui/index.html" in items, "没有工作台入口")
    return items


def cache(work, target):
    env = dict(os.environ, DDEA_U9_CONTROL=str(work / "control.json"),
               DDEA_U9_CIRCUIT=str(work / "circuit.json"))
    out = invoke(work, "cache", "cargo", "test", "--locked", "--offline", "--release",
                 "--target-dir", target, "-p", "ddea-control", "-p", "ddea-compiler", "--test", "uc29_cache",
                 "--", "--nocapture", env=env, timeout=900)
    tests = re.findall(r"^test (uc29_\w+) \.\.\. ok$", out.read_text(encoding="utf8"), re.M)
    c, e = read(work / "control.json"), read(work / "circuit.json")
    check(len(tests) == 2 and c["ok"] and set(c["cases"]) == {"small", "dual", "linear", "chain128"}
          and all(len(t["variants"]) == 5 for t in c["cases"].values()), "控制缓存对照缺项")
    check(len(e["cases"]) == 8 and all(row["equivalent"] and len(row["profiles"]) == 4 for row in e["cases"]),
          "开关电路缓存对照缺项")
    return {"tests": tests, "control": digest(work / "control.json"), "circuit": digest(work / "circuit.json")}


def ui_test(work, env, test, script, *args, expected=1):
    invoke(work, test, sys.executable, "-B", "-X", "utf8", script, *args, env=env, timeout=900)
    log = (work / (test + ".err")).read_text(encoding="utf8")
    count = re.search(r"Ran (\d+) tests? in", log)
    check(count and int(count[1]) == expected and log.strip().endswith("OK"), f"{test} 缺少通过证据或有跳过项")
    return int(count[1])


def run(a, work, report):
    g2 = read(a.g2 / "report.json")
    check(g2["ok"] and g2["rust"]["passed"] > 0, "工作区 G2 未通过")
    gate = g2
    proofs = [a.u0 / "report.json", a.u7 / "report.json", a.g2 / "report.json"]
    if a.artifacts:
        gate = read(a.artifacts / "report.json")
        tests, = [c for c in g2["commands"] if "cargo test" in c["command"] and "--workspace" in c["command"]]
        log = a.g2 / tests["stdout"]
        check(gate["ok"] and gate["rustLogSha256"] == digest(log) and gate["V07"]["cases"] == g2["V07"]["cases"]
              and gate["webview2_g2"] == g2["webview2_g2"] and gate["webview2_a3"] == g2["webview2_a3"]
              and read(Path(gate["G1"]))["ok"], "冻结程序复测不完整，或实际 Rust 数值记录与工作区不同")
        report["relinked"] = [n for n, sha in g2["binaries"].items() if gate["binaries"][n] != sha]
        proofs.extend([log, a.artifacts / "report.json", Path(gate["G1"])])
    baseline = read(a.u0 / "report.json")
    old = a.old_cli
    check(baseline["stage"] == "U0" and baseline["ok"] and read(a.u7 / "report.json")["ok"] and
          read(a.u7 / "report.json")["stage"] == "U7", "须提供通过的 U0 与 U7 报告")
    for name in ("ddea.exe", "ddea_worker.exe"):
        check(digest(old.with_name(name)) == baseline["binaries"][name], "旧程序与 U0 身份不同")
    package, archive = a.bundle, a.bundle.with_suffix(".zip")
    cli = package / "runtime/ddea.exe"
    identity = freeze(package, archive, gate)
    sources = inventory("U9")
    write(work / "sources.json", sources)
    write(work / "package.json", identity)
    inputs = {str(f): digest(f) for f in (*proofs, old, old.with_name("ddea_worker.exe"), archive)}
    report.update(sourcesSha256=digest(work / "sources.json"), packageSha256=digest(work / "package.json"),
                  inputs=inputs, zipSha256=inputs[str(archive)], cliSha256=digest(cli))
    write(work / "candidate.json", report)
    print(f"候选 ZIP 已核验 {report['zipSha256']}", flush=True)
    env = dict(os.environ, DDEA_DESKTOP_HOST=str(package / "DDEAsim.exe"), DDEA_TOPOLOGY_UI=str(package / "ui"),
               DDEA_UPGRADE_OLD_CLI=str(old), DDEA_UPGRADE_OLD_REPORT=str(a.u0 / "report.json"),
               DDEA_TOPOLOGY_EVIDENCE=str(work / "upgrade"), DDEA_U9_EVIDENCE=str(work),
               DDEA_U9_CLI=str(cli), DDEA_U7_EVIDENCE=str(a.u7), DDEA_U9_REPEAT="20")
    print("核验控制与电路的缓存失效、逐帧对照及预算", flush=True)
    report["cache"] = cache(work, a.target_dir)
    print("核验旧版回退和双入口副本", flush=True)
    legacy = work / "legacy"
    legacy.mkdir()
    rows = control_legacy_check.audit(legacy, cli, old)
    report["legacyFrames"] = sum(c["frames"] for c in rows["cases"].values())
    ui_test(work, env, "upgrade", TESTS / "webview2_upgrade.py", "WebView2Upgrade.test_uc30_upgrade")
    copies = sorted((work / "upgrade").glob("upgrade-uc30-*.json"))
    check(len(copies) == 2 and all(read(p)["current"] == digest(cli) for p in copies), "未在候选上完成两入口往返")
    report["upgrade"] = {p.name: digest(p) for p in copies}
    report["checks"]["UC30"] = "通过已列明的旧项目与同目录单 PI 副本范围"
    native = invoke(work, "template", "node", "node_modules/vitest/vitest.mjs", "run", "--config",
                    "vite.config.ts", "tests/controlTemplateNative.test.mjs", cwd=ROOT / "ui/packages/workbench",
                    env={**os.environ, "DDEA_CONTROL_TEMPLATE_CLI": str(cli), "NO_COLOR": "1"})
    check(re.search(r"\b3 passed\b", native.read_text(encoding="utf8")), "模板原生编译与联合运行未全部通过")
    report["blankRegression"] = ui_test(work, env, "blank", TESTS / "webview2_joint_create.py",
                                       "WebView2JointCreate.test_joint_create")
    print("核验统一便携包的启动、切换、示例与调试", flush=True)
    names = ("layout", "default", "control", "switch", "unified", "cblock", "examples", "pwm_example")
    report["packageTests"] = ui_test(work, os.environ.copy(), "portable", ROOT / "packaging/verify_bundles.py",
                                    "--output-dir", package.parent, *("VerifyBundle.test_" + n for n in names),
                                    expected=len(names))
    print("核验 PFC 取消、冷启动和暖态测量", flush=True)
    report["legacyPerformance"] = perf.paired(old, cli, work / "paired")
    stopped = perf.cancellation(cli, work / "cancel")
    report["cancel"] = {k: stopped[k] for k in ("D", "S", "status", "recordComplete")}
    report["performance"] = perf.nonvisual(cli, work / "samples", 20, a.u7)
    print("核验实际工作台显示的 40 次独立记录", flush=True)
    ui_test(work, env, "display", TESTS / "webview2_performance.py", "WebView2Performance.test_uc29_display")
    screen = read(work / "ui-samples/performance.json")
    check(screen["cliSha256"] == digest(cli) and screen["acceptedCount"], "桌面样本来源或次数不正确")
    report["performance"].update(screen["groups"])
    check(len(report["performance"]) == 6 and all(g["samples"] == 20 for g in report["performance"].values()),
          "PFC 六组工况必须各有 20 份原始样本")
    report["performanceCsvSha256"] = perf.export_csv(work)
    check(sources == inventory("U9") and identity == freeze(package, archive, gate)
          and all(digest(Path(k)) == v for k, v in inputs.items()), "验收期间源码、候选或对照程序发生改变")
    report["checks"]["UC29"] = "本机缓存和六档性能对照通过，非指定参考机"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for key, help_text in (("bundle", "已打包目录，旁边须有同名 ZIP"), ("g2", "G2 证据目录"),
                           ("old-cli", "与 U0 报告对应的旧版 ddea.exe"), ("u0", "U0 证据目录"),
                           ("u7", "U7 的冷暖态参考目录")):
        parser.add_argument("--" + key, type=Path, required=True, help=help_text)
    parser.add_argument("--target-dir", type=Path, default=Path("target/control-unified"), help="Rust 构建目录")
    parser.add_argument("--artifacts", type=Path, help="G2 重链接时对冻结程序执行的全套程序级检验证据")
    args = parser.parse_args()
    for key, p in vars(args).items():
        if p is not None:
            setattr(args, key, p.resolve(strict=True))
    base = ROOT / "target/acceptance"
    base.mkdir(exist_ok=True, parents=True)
    work = Path(tempfile.mkdtemp(prefix="control-U9-", dir=base))
    print(f"U9 本机证据目录 {work}", flush=True)
    report = dict(stage="U9", localPassed=False, releaseApproved=False, defaultChanged=False,
                  checks={"UC31": "待独立人员盲测", "UC32": "待干净 Windows x64 验收"},
                  scope="开发机软件专项，不包含人工盲测、干净机、外部库、固件或硬件放行")
    try:
        run(args, work, report)
        report["localPassed"] = True
    except Exception as exc:
        report["error"] = str(exc)
        (work / "error.log").write_text(traceback.format_exc(), encoding="utf-8")
        print(f"本机候选核验失败，{exc}", file=sys.stderr)
    finally:
        write(work / "report.json", report)
    if report["localPassed"]:
        print(f"本机专项通过，M4 待独立人员及干净机验证。详见 {work / 'report.json'}")
    return 0 if report["localPassed"] else 1


if __name__ == "__main__":
    sys.exit(main())

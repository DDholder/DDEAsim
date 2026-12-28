"""显式构建短作业优化候选。独立复验冻结程序，不覆盖普通工作区或历史发布包。"""
import argparse
from datetime import datetime, timezone
import os
from pathlib import Path
import shutil
import sys

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))
from control_evidence import check, digest, invoke, read, write
from verify_control_candidate import NAME, freeze
from verify_control_integration import inventory

PAIR = ("ddea.exe", "ddea_worker.exe")
CONFIG = ROOT / "packaging/short-jobs.toml"
BUNDLER = ROOT / "packaging/build_bundles.ps1"


def sources():
    files = inventory("U9")
    for p in (CONFIG, BUNDLER, Path(__file__).resolve(), ROOT / "crates/compiler/examples/control_baseline.rs",
              ROOT / "crates/compiler/examples/topology_scale.rs"):
        files[p.relative_to(ROOT).as_posix()] = digest(p)
    return files


def build(g2, target, work):
    gate = read(g2 / "report.json")
    check(gate["ok"] and gate["rust"]["passed"] > 0, "需要同轮工作区 G2 通过记录。")
    base = target / "release"
    binaries = gate["binaries"]
    check(set(binaries) == {*PAIR, "desktop_host.exe", "ddea_llc.exe", "ddea_diff.exe", "ddea_spice.exe",
                            "ddea_g1_firmware.dll", "ddea_cblock_runner.exe", "g1_variants.exe",
                            "app_snapshot_seed.exe"}, "G2 发布程序清单不完整。")
    check(all(digest(base / n) == sha for n, sha in binaries.items()), "发布程序与工作区 G2 记录不一致。")
    frozen = work / "frozen"
    dest = frozen / "release"
    opt = work / "optimized"
    packages = work / "packages"
    artifacts = work / "artifacts"
    check(not any(p.exists() for p in (frozen, packages, artifacts, work / "build.json")), "请为新候选使用独立目录。")
    check(opt.resolve() != target and not opt.is_symlink(), "优化构建不能覆盖工作区。")
    dest.mkdir(parents=True)
    original = sources()
    print("构建优化命令行程序、工作进程和独立计量程序。", flush=True)
    invoke(work, "optimized", "cargo", "build", "--release", "--locked", "--offline", "--target-dir", opt,
           "--config", CONFIG, "-p", "ddea-cli", "--bin", "ddea", "--bin", "ddea_worker",
           "-p", "ddea-compiler", "--example", "control_baseline", "--example", "topology_scale", timeout=1800)
    expected = dict(binaries)
    for n in PAIR:
        expected[n] = digest(opt / "release" / n)
    check(all(expected[n] != binaries[n] for n in PAIR), "优化程序与普通构建完全相同，请检查配置。")
    for n in binaries:
        shutil.copyfile((opt / "release" if n in PAIR else base) / n, dest / n)
    if (base / "WebView2Loader.dll").is_file():
        shutil.copyfile(base / "WebView2Loader.dll", dest / "WebView2Loader.dll")

    print("对冻结程序复跑 G2，核对同轮工作区数值用例和工作台测试数量。", flush=True)
    test, = [item for item in gate["commands"]
             if "cargo test" in item["command"] and "--workspace" in item["command"]]
    log = g2 / test["stdout"]
    invoke(work, "recheck", sys.executable, "-B", "-X", "utf8", ROOT / "tools/verify_control_artifacts.py",
           "--target-dir", frozen, "--rust-log", log, "--out", artifacts, timeout=1800)
    actual = read(artifacts / "report.json")
    check(actual["ok"] and actual["rustLogSha256"] == digest(log) and actual["binaries"] == expected
          and actual["V07"]["cases"] == gate["V07"]["cases"] and read(Path(actual["G1"]))["ok"]
          and all(actual[k] == gate[k] for k in ("webview2_a3", "webview2_g2")), "冻结程序复验不一致。")
    print("从冻结副本生成便携包，逐项比对程序、界面和压缩包。", flush=True)
    env = dict(os.environ, CARGO_TARGET_DIR=str(frozen),
               PATH=str(Path(sys.executable).parent) + os.pathsep + os.environ["PATH"])
    invoke(work, "bundle", "pwsh", "-NoProfile", "-File", BUNDLER, "-SkipBuild", "-OutDir", packages,
           env=env, timeout=900)
    archive = packages / (NAME + ".zip")
    check(original == sources() and all(digest(base / n) == sha for n, sha in binaries.items())
          and all(digest(dest / n) == sha for n, sha in expected.items()), "构建期间源码或程序发生改变。")
    items = freeze(packages / NAME, archive, actual)
    check(read(packages / NAME / "bundle.json") == dict(name="DDEAsim", mode="circuit", standalone=False,
                                                        peerUnavailable=False), "默认入口发生变化。")
    write(packages / "freeze.json", dict(created=datetime.now(timezone.utc).isoformat(),
                                         sha256=digest(archive), files=items))
    write(work / "build.json", dict(g2Sha256=digest(g2 / "report.json"), sources=original, binaries=expected,
                                    artifactReportSha256=digest(artifacts / "report.json"),
                                    zipSha256=digest(archive), freezeSha256=digest(packages / "freeze.json"),
                                    defaultChanged=False, releaseApproved=False))
    print(f"冻结程序复验通过，共 {len(items)} 个交付文件。压缩包 SHA256 {digest(archive)}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--g2", type=Path, required=True, help="同轮完整 G2 报告目录")
    parser.add_argument("--target-dir", type=Path, required=True, help="工作区 G2 使用的 Cargo 构建目录")
    parser.add_argument("--out", type=Path, required=True, help="新候选目录，允许预先存在 optimized 编译缓存")
    args = parser.parse_args()
    build(args.g2.resolve(strict=True), args.target_dir.resolve(strict=True), args.out.resolve())

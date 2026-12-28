"""在独立临时目录中使用冻结的桌面程序、界面资源与命令行。"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
from datetime import datetime, timezone

from verify import verify, verify_bad, verify_record

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
BASE = ROOT / "target/acceptance/control-U9-candidate-267031631/packages"
OUT = ROOT / "target/acceptance/control-b-independent"
BUNDLE = BASE / "DDEAsim-win-x64"
EXPECTED = {
    "DDEAsim-win-x64.zip": "84f2a06f6deb2f53463fce0d123bc7e4dbbb44f62c0b75a5c530ea53a4e0eb1b",
    "freeze.json": "ef2e6a3e659d0a6669c53cd6e3de08d3d90006c1243e997f7d447a4d1f8ca645",
}


def save(path, obj):
    path.write_text(json.dumps(obj, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def check(directory, stage):
    package = {file: digest(BASE / file) for file in EXPECTED}
    if package != EXPECTED:
        raise RuntimeError("冻结包摘要异常")
    files = {f.relative_to(BUNDLE).as_posix(): digest(f) for f in BUNDLE.rglob("*") if f.is_file()}
    manifest = json.loads((BASE / "freeze.json").read_bytes())
    if files != manifest["files"] or package["DDEAsim-win-x64.zip"] != manifest["sha256"]:
        raise RuntimeError("解压目录文件有变化")
    evidence = {"时间": datetime.now(timezone.utc).isoformat(), **package, "文件数": len(files),
                "规格": digest(HERE / "规格.md")}
    save(directory / (stage + ".json"), evidence)
    print(stage, len(files), flush=True)


def exercise(folder, entry, step, scene):
    import webview2_g2 as host

    template = ROOT / "tests/topology/blind/driver.js"
    driver = template.read_text(encoding="utf-8")
    # 只向界面文件选择框提供同一工程目录内刚导出的模板原文。
    file = folder / "loop.ddea"
    data = file.read_text(encoding="utf-8-sig") if file.is_file() else ""
    spec = f"const scene={json.dumps(scene)}, step={json.dumps(step)}, raw={json.dumps(data)};\n"
    code = (HERE / "actions.js").read_text(encoding="utf-8")
    marker = "/* 执行盲测动作 */"
    if marker not in driver:
        raise RuntimeError("冒烟驱动缺少动作插入点")
    driver = driver.replace(marker, spec + code)
    driver = driver.replace("log.screen = document.body.innerText.slice(0, 3000);",
                            "log.screen = document.body.innerText.slice(0, 6000);"
                            "log.available=[...document.querySelectorAll('[data-testid]')].map(e=>e.dataset.testid);")
    path = folder / f"{step}.js"
    path.write_text(driver, encoding="utf-8")
    try:
        result, _ = host.exercise(folder / entry, ui_dir=BUNDLE / "ui", driver=path)
    finally:
        smoke = folder / "smoke.json"
        if smoke.exists():
            shutil.copyfile(smoke, folder / f"{step}.smoke.json")
    save(folder / f"{step}.json", result)
    print(scene, step, result.get("failure", "完成"), result.get("reason", ""), flush=True)
    if result.get("failure") and not (step == "circuit" and scene == "bad"):
        raise RuntimeError(result["failure"])
    return result


def cli(folder, label, args):
    p = subprocess.run([BUNDLE / "runtime/ddea.exe", *args], capture_output=True, timeout=75)
    (folder / f"{label}.json").write_bytes(p.stdout)
    (folder / f"{label}.err").write_bytes(p.stderr)
    print(label, "退出码", p.returncode)
    return p


def main():
    global BASE, OUT, BUNDLE, EXPECTED
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("name", help="本批次的新目录名")
    parser.add_argument("scene", choices=["cap", "dual", "bad", "rate", "trip"])
    parser.add_argument("--reuse", help="复用本次测试中已导出的模板目录名")
    parser.add_argument("--only-template", action="store_true", help="只导出模板")
    parser.add_argument("--package", type=Path, help="复验的冻结目录，含 ZIP、解压目录和清单")
    parser.add_argument("--sha256", help="复验包的 ZIP 摘要")
    parser.add_argument("--manifest-sha256", help="复验包的 freeze.json 摘要")
    parser.add_argument("--out", type=Path, help="另建的复验证据目录，须在 target/acceptance 下")
    args = parser.parse_args()
    options = [args.package, args.sha256, args.manifest_sha256, args.out]
    if any(options):
        if not all(options):
            parser.error("更换候选时请同时传入包目录、ZIP 摘要、清单摘要和新证据目录。")
        BASE = args.package.resolve(strict=True)
        BUNDLE = BASE / "DDEAsim-win-x64"
        EXPECTED = {"DDEAsim-win-x64.zip": args.sha256.lower(), "freeze.json": args.manifest_sha256.lower()}
        new_out = args.out.resolve()
        if ((ROOT / "target/acceptance").resolve() not in new_out.parents or
                new_out == OUT or new_out.is_relative_to(BASE)):
            parser.error("请将新试验保存至独立的验收子目录。")
        OUT = new_out
    if args.reuse:
        prior = (OUT / args.reuse).resolve(strict=True)
        if prior.parent != OUT or any(json.loads((prior / "测后.json").read_bytes())[k] != v
                                      for k, v in EXPECTED.items()):
            parser.error("复用的模板必须来自本批次的同一版本。")
    folder = (OUT / args.name).resolve()
    if folder.parent != OUT:
        raise ValueError("目录名只能使用单层名称")
    folder.mkdir(parents=True)
    check(folder, "测前")
    try:
        os.environ.update(TMP=str(OUT), TEMP=str(OUT), DDEA_DESKTOP_HOST=str(BUNDLE / "DDEAsim.exe"),
                          DDEA_SMOKE_SAVE_CONTROL="loop.ddea", DDEA_SMOKE_SAVE_CIRCUIT="plant.ddec")
        sys.path.insert(0, str(ROOT / "crates/desktop/tests"))
        os.chdir(folder)
        seed = {"schemaVersion": "1.0", "interfaceVersion": "1.0", "kind": "circuit",
                "projectId": "seed", "ports": [], "components": [], "connections": [], "instances": []}
        save(folder / "seed.ddec", seed)
        if args.reuse:
            origin = (OUT / args.reuse).resolve()
            if origin.parent != OUT:
                raise ValueError("只能复用本次盲测工程")
            shutil.copyfile(origin / "loop.ddea", folder / "loop.ddea")
        else:
            exercise(folder, "seed.ddec", "controller", args.scene)
        if not (folder / "loop.ddea").is_file():
            raise RuntimeError("模板保存失败")
        if args.only_template:
            return
        exercise(folder, "seed.ddec", "circuit", args.scene)
        if args.scene == "bad":
            comparison = verify_bad(folder)
        else:
            result = exercise(folder, "plant.ddec", "reopen", args.scene)
            gui = Path(result["outDir"])
            verify_record(gui)
            cli(folder, "validate", ["validate", "plant.ddec"]).check_returncode()
            cli(folder, "run", ["run", "plant.ddec", "--out", folder / "cli"]).check_returncode()
            cli(folder, "replay-full", ["replay", gui, "--out", folder / "replay-full"]).check_returncode()
            cli(folder, "replay", ["replay", gui, "--instance", "branch", "--out", folder / "replay"])
            comparison = verify(folder, args.scene)
        save(folder / "比较.json", comparison)
        if not comparison["通过"]:
            raise RuntimeError("数值超限，首差详见比较记录")
    finally:
        check(folder, "测后")


if __name__ == "__main__":
    main()

